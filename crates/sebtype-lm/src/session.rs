//! Parent-indexed KV-tree `Session` with demand-paged `LazyArena<T>`, compact free-bitset
//! allocator (`trailing_zeros()`), `trim()`, hoisted eval chain buffers, and batched
//! multi-threaded forward execution. Apache-2.0, SebType.

use std::sync::Arc;

use crate::format::{ActQ8, QUANT_GROUP};
use crate::kernels::{detect_kernels, KernelOps};
use crate::model::Model;
use crate::sys::LazyArena;
use crate::threadpool::{ScopedBatch, ThreadPool};

const NGRAM_P1: u64 = 1_000_003;
const NGRAM_P2: u64 = 1_000_033;
const NGRAM_P3: u64 = 1_000_037;
const NGRAM_P4: u64 = 1_000_039;

/// Return value from [`Session::eval_batch_with_cancel`] when the pass was cancelled early.
/// Callers must free/roll back every cell passed in `items` because their KV/Canon entries are
/// only partially populated; previously evaluated ancestor cells remain untouched and valid.
pub const EVAL_CANCELLED: i32 = -2;

#[inline(always)]
unsafe fn add_f32_inplace(dst: *mut f32, src: *const f32, n: usize) {
    let dst_s = std::slice::from_raw_parts_mut(dst, n);
    let src_s = std::slice::from_raw_parts(src, n);
    for (a, &b) in dst_s.iter_mut().zip(src_s) {
        *a += b;
    }
}

/// Thin `Send + Sync` pointer wrapper for provably disjoint parallel writes in
/// `ThreadPool::parallel_for`.
#[derive(Clone, Copy)]
struct SyncPtr<T>(*mut T);
// SAFETY: Callers only dereference disjoint index subranges across worker threads and join before dropping.
unsafe impl<T> Send for SyncPtr<T> {}
// SAFETY: Shared references only copy the raw pointer; callers partition writes into disjoint slices.
unsafe impl<T> Sync for SyncPtr<T> {}
impl<T> SyncPtr<T> {
    #[inline(always)]
    fn get(self) -> *mut T {
        self.0
    }
}

#[derive(Clone, Copy)]
struct SyncConstPtr<T>(*const T);
// SAFETY: Pointee is immutable for the lifetime of the scoped `parallel_for` call.
unsafe impl<T> Send for SyncConstPtr<T> {}
// SAFETY: Shared read-only access across worker threads is data-race free.
unsafe impl<T> Sync for SyncConstPtr<T> {}
impl<T> SyncConstPtr<T> {
    #[inline(always)]
    fn get(self) -> *const T {
        self.0
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Cell {
    pub token: i32,
    pub parent: i32,
    pub pos: i32,
    pub alive: bool,
    pub gen: u64,
    pub parent_gen: u64,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            token: -1,
            parent: -1,
            pos: 0,
            alive: false,
            gen: 0,
            parent_gen: 0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct BatchItem {
    pub cell: i32,
    pub need_logits: bool,
}

pub struct Session {
    model: Arc<Model>,
    kernels: &'static KernelOps,
    pool: ThreadPool,
    max_cells: usize,
    used_cells: usize,
    next_gen: u64,

    cells: Vec<Cell>,
    free_bits: Vec<u64>,

    // Demand-paged arenas: [n_layers][max_cells][dim]
    k_cache: LazyArena<u16>,
    v_cache: LazyArena<u16>,
    canon_cache: LazyArena<u16>,
    canon_scale: LazyArena<f32>,

    // Reusable per-batch scratch buffers (grow lazily, zero per-call churn)
    seen_bits: Vec<u64>,
    logit_items: Vec<usize>,
    chain_buf: Vec<i32>,
    chain_off: Vec<usize>,
    chain_len: Vec<usize>,
    x: Vec<f32>,
    norm_buf: Vec<f32>,
    act_q8: Vec<ActQ8>,
    q: Vec<f32>,
    k: Vec<f32>,
    v: Vec<f32>,
    attn_out: Vec<f32>,
    attn_scores: Vec<f32>,
    gate: Vec<f32>,
    up: Vec<f32>,
    tmp: Vec<f32>,
    ngram_cat: Vec<f32>,
    ngram_proj_buf: Vec<f32>,
    ngram_norm_buf: Vec<f32>,
}

impl Session {
    pub fn try_new(
        model: Arc<Model>,
        threads: usize,
        polling: bool,
        max_cells: usize,
        kernels: Option<&'static KernelOps>,
    ) -> Result<Self, String> {
        if !model.is_valid() {
            return Err("Session requires a valid loaded Model".to_string());
        }
        let max_cells = max_cells.max(1);
        let h = model.header();
        let n_layers = h.n_layers as usize;
        let d_model = h.d_model as usize;
        let kv_dim = (h.n_kv_heads as usize)
            .checked_mul(h.head_dim as usize)
            .ok_or_else(|| "Session kv_dim overflow".to_string())?;

        let kv_elems = n_layers
            .checked_mul(max_cells)
            .and_then(|v| v.checked_mul(kv_dim))
            .ok_or_else(|| "Session KV arena size overflow".to_string())?;

        let cells = vec![Cell::default(); max_cells];
        let n_words = max_cells.div_ceil(64);
        let mut free_bits = vec![!0u64; n_words];
        let rem = max_cells & 63;
        if rem != 0 {
            if let Some(last) = free_bits.last_mut() {
                *last = (1u64 << rem) - 1;
            }
        }

        let mut k_cache = LazyArena::new();
        let mut v_cache = LazyArena::new();
        if !k_cache.allocate(kv_elems) || !v_cache.allocate(kv_elems) {
            return Err("Session failed to allocate KV cache arena".to_string());
        }

        let mut canon_cache = LazyArena::new();
        let mut canon_scale = LazyArena::new();
        if model.has_canon_conv() {
            let canon_scale_elems = n_layers
                .checked_mul(max_cells)
                .ok_or_else(|| "Session Canon scale size overflow".to_string())?;
            let canon_elems = canon_scale_elems
                .checked_mul(d_model)
                .ok_or_else(|| "Session Canon arena size overflow".to_string())?;
            if !canon_cache.allocate(canon_elems) || !canon_scale.allocate(canon_scale_elems) {
                return Err("Session failed to allocate Canon cache arena".to_string());
            }
        }

        let (ngram_cat, ngram_proj_buf, ngram_norm_buf) = (Vec::new(), Vec::new(), Vec::new());

        Ok(Self {
            model,
            kernels: kernels.unwrap_or_else(detect_kernels),
            pool: ThreadPool::new(threads, polling),
            max_cells,
            used_cells: 0,
            next_gen: 1,
            cells,
            free_bits,
            k_cache,
            v_cache,
            canon_cache,
            canon_scale,
            seen_bits: vec![0u64; n_words],
            logit_items: Vec::new(),
            chain_buf: Vec::new(),
            chain_off: Vec::new(),
            chain_len: Vec::new(),
            x: Vec::new(),
            norm_buf: Vec::new(),
            act_q8: Vec::new(),
            q: Vec::new(),
            k: Vec::new(),
            v: Vec::new(),
            attn_out: Vec::new(),
            attn_scores: Vec::new(),
            gate: Vec::new(),
            up: Vec::new(),
            tmp: Vec::new(),
            ngram_cat,
            ngram_proj_buf,
            ngram_norm_buf,
        })
    }

    pub fn new(
        model: Arc<Model>,
        threads: usize,
        polling: bool,
        max_cells: usize,
        kernels: Option<&'static KernelOps>,
    ) -> Self {
        Self::try_new(model, threads, polling, max_cells, kernels)
            .expect("Session initialization failed")
    }

    #[inline]
    pub fn model(&self) -> &Model {
        &self.model
    }
    #[inline]
    pub fn model_arc(&self) -> &Arc<Model> {
        &self.model
    }
    #[inline]
    pub fn kernels(&self) -> &'static KernelOps {
        self.kernels
    }
    #[inline]
    pub fn max_cells(&self) -> usize {
        self.max_cells
    }
    #[inline]
    pub fn used_cells(&self) -> usize {
        self.used_cells
    }
    #[inline]
    pub fn cell(&self, id: i32) -> &Cell {
        &self.cells[id as usize]
    }

    /// Allocate a cell as a child of `parent` (`-1` for root at `pos = 0`).
    /// Returns `-1` if the arena is full or `pos >= max_ctx`.
    pub fn alloc_cell(&mut self, token: i32, parent: i32) -> i32 {
        if self.used_cells >= self.max_cells {
            return -1;
        }
        let (pos, parent_gen) = if parent >= 0 {
            let p = parent as usize;
            if p >= self.max_cells || !self.cells[p].alive {
                return -1;
            }
            (self.cells[p].pos + 1, self.cells[p].gen)
        } else {
            (0, 0)
        };
        if pos >= self.model.header().max_ctx as i32 {
            return -1;
        }

        // Always allocate the lowest free cell index so active cells stay tightly packed in low
        // indices and high-index arena pages remain untouched (zero RSS/PSS).
        for (w, word) in self.free_bits.iter_mut().enumerate() {
            if *word != 0 {
                let bit = word.trailing_zeros() as usize;
                let idx = w * 64 + bit;
                if idx >= self.max_cells {
                    return -1;
                }
                *word &= !(1u64 << bit);
                let gen = self.next_gen;
                self.next_gen += 1;
                self.cells[idx] = Cell {
                    token,
                    parent,
                    pos,
                    alive: true,
                    gen,
                    parent_gen,
                };
                self.used_cells += 1;
                return idx as i32;
            }
        }
        -1
    }

    pub fn free_cell(&mut self, cell: i32) {
        if cell >= 0 {
            let idx = cell as usize;
            if idx < self.max_cells && self.cells[idx].alive {
                self.cells[idx].alive = false;
                self.free_bits[idx >> 6] |= 1u64 << (idx & 63);
                self.used_cells -= 1;
            }
        }
    }

    pub fn free_cells(&mut self, cells: &[i32]) {
        for &c in cells {
            self.free_cell(c);
        }
    }

    pub fn reset(&mut self) {
        self.cells.fill(Cell::default());
        self.free_bits.fill(!0u64);
        let rem = self.max_cells & 63;
        if rem != 0 {
            if let Some(last) = self.free_bits.last_mut() {
                *last = (1u64 << rem) - 1;
            }
        }
        self.used_cells = 0;
        self.k_cache.reset_pages();
        self.v_cache.reset_pages();
        self.canon_cache.reset_pages();
        self.canon_scale.reset_pages();
    }

    /// Advises the OS to reclaim unused tail pages of the KV/Canon arenas and shrinks large scratch buffers.
    pub fn trim(&mut self) {
        if self.used_cells == 0 {
            self.k_cache.reset_pages();
            self.v_cache.reset_pages();
            self.canon_cache.reset_pages();
            self.canon_scale.reset_pages();
        } else {
            let highest_alive = self
                .cells
                .iter()
                .rposition(|c| c.alive)
                .map(|i| i as i32)
                .unwrap_or(-1);
            let tail_start = (highest_alive + 1) as usize;
            if tail_start < self.max_cells {
                let h = self.model.header();
                let n_layers = h.n_layers as usize;
                let d_model = h.d_model as usize;
                let kv_dim = (h.n_kv_heads as usize) * (h.head_dim as usize);
                let kv_stride_bytes = self.max_cells * kv_dim * std::mem::size_of::<u16>();
                let kv_used_bytes = tail_start * kv_dim * std::mem::size_of::<u16>();
                let kv_tail_bytes = kv_stride_bytes - kv_used_bytes;
                let canon_stride_bytes = self.max_cells * d_model * std::mem::size_of::<u16>();
                let canon_used_bytes = tail_start * d_model * std::mem::size_of::<u16>();
                let canon_tail_bytes = canon_stride_bytes - canon_used_bytes;
                let has_canon = self.model.has_canon_conv();
                for l in 0..n_layers {
                    self.k_cache
                        .discard_range(l * kv_stride_bytes + kv_used_bytes, kv_tail_bytes);
                    self.v_cache
                        .discard_range(l * kv_stride_bytes + kv_used_bytes, kv_tail_bytes);
                    if has_canon {
                        self.canon_cache.discard_range(
                            l * canon_stride_bytes + canon_used_bytes,
                            canon_tail_bytes,
                        );
                    }
                }
            }
        }

        fn release_buf<T>(v: &mut Vec<T>) {
            v.clear();
            v.shrink_to_fit();
        }
        release_buf(&mut self.logit_items);
        release_buf(&mut self.chain_buf);
        release_buf(&mut self.chain_off);
        release_buf(&mut self.chain_len);
        release_buf(&mut self.x);
        release_buf(&mut self.norm_buf);
        release_buf(&mut self.act_q8);
        release_buf(&mut self.q);
        release_buf(&mut self.k);
        release_buf(&mut self.v);
        release_buf(&mut self.attn_out);
        release_buf(&mut self.attn_scores);
        release_buf(&mut self.gate);
        release_buf(&mut self.up);
        release_buf(&mut self.tmp);
        release_buf(&mut self.ngram_cat);
        release_buf(&mut self.ngram_proj_buf);
        release_buf(&mut self.ngram_norm_buf);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn compute_ngram_for_cell(
        model: &Model,
        kernels: &'static KernelOps,
        cells: &[Cell],
        cell_id: i32,
        dst: *mut f32,
        cat_ptr: *mut f32,
        proj_ptr: *mut f32,
        norm_ptr: *mut f32,
    ) {
        let h = *model.header();
        let bos = h.bos_id;
        let mask = (h.ngram_buckets as u64) - 1;
        let nd = h.ngram_dim as usize;
        let nb = nd / QUANT_GROUP;
        let d = h.d_model as usize;

        let c0 = cells[cell_id as usize];
        let x0 = c0.token;
        let p1 = c0.parent;
        let x1 = if p1 >= 0 {
            cells[p1 as usize].token
        } else {
            bos
        };
        let p2 = if p1 >= 0 {
            cells[p1 as usize].parent
        } else {
            -1
        };
        let x2 = if p2 >= 0 {
            cells[p2 as usize].token
        } else {
            bos
        };
        let p3 = if p2 >= 0 {
            cells[p2 as usize].parent
        } else {
            -1
        };
        let x3 = if p3 >= 0 {
            cells[p3 as usize].token
        } else {
            bos
        };

        let m2 = (x0 != bos) && (x1 != bos);
        let m3 = m2 && (x2 != bos);
        let m4 = m3 && (x3 != bos);

        let u0 = x0 as u64;
        let u1 = x1 as u64;
        let u2 = x2 as u64;
        let u3 = x3 as u64;

        let h2 = (u1.wrapping_mul(NGRAM_P1) ^ u0.wrapping_mul(NGRAM_P2) ^ 0x11111) & mask;
        let h3 = (u2.wrapping_mul(NGRAM_P1)
            ^ u1.wrapping_mul(NGRAM_P2)
            ^ u0.wrapping_mul(NGRAM_P3)
            ^ 0x22222)
            & mask;
        let h4 = (u3.wrapping_mul(NGRAM_P1)
            ^ u2.wrapping_mul(NGRAM_P2)
            ^ u1.wrapping_mul(NGRAM_P3)
            ^ u0.wrapping_mul(NGRAM_P4)
            ^ 0x33333)
            & mask;

        let is_q4 = model.ngram_is_q4();

        let lookup_row = |active: bool, bucket: u64, out: *mut f32| {
            if !active {
                std::ptr::write_bytes(out, 0, nd);
                return;
            }
            if is_q4 {
                (kernels.dequant_q4_0_row)(
                    model.ngram_table_q4_ptr().add((bucket as usize) * nb),
                    out,
                    nb,
                );
            } else {
                (kernels.dequant_q8_0_row)(
                    model.ngram_table_q8_ptr().add((bucket as usize) * nb),
                    out,
                    nb,
                );
            }
        };

        lookup_row(m2, h2, cat_ptr);
        lookup_row(m3, h3, cat_ptr.add(nd));
        lookup_row(m4, h4, cat_ptr.add(2 * nd));

        (kernels.matvec_f32)(model.ngram_proj_ptr(), cat_ptr, proj_ptr, d, 3 * nd);
        (kernels.rms_norm)(
            proj_ptr,
            model.ngram_norm_ptr(),
            norm_ptr,
            d,
            h.rms_norm_eps,
        );
        let gate = model.ngram_gate();
        let dst_s = std::slice::from_raw_parts_mut(dst, d);
        let norm_s = std::slice::from_raw_parts(norm_ptr, d);
        for (o, &v) in dst_s.iter_mut().zip(norm_s) {
            *o += gate * v;
        }
    }

    #[inline]
    fn apply_rope(model: &Model, vec: *mut f32, n_heads: usize, head_dim: usize, pos: usize) {
        let cos_row = model.rope_cos(pos);
        let sin_row = model.rope_sin(pos);
        let half = head_dim / 2;
        // SAFETY: `vec` points to `n_heads * head_dim` valid `f32`s (`head_dim` is even), and
        // `cos_row`/`sin_row` each have length `head_dim / 2`.
        unsafe {
            for h in 0..n_heads {
                let vh = vec.add(h * head_dim);
                for i in 0..half {
                    let x0 = *vh.add(2 * i);
                    let x1 = *vh.add(2 * i + 1);
                    let c = *cos_row.get_unchecked(i);
                    let s = *sin_row.get_unchecked(i);
                    *vh.add(2 * i) = x0 * c - x1 * s;
                    *vh.add(2 * i + 1) = x0 * s + x1 * c;
                }
            }
        }
    }

    /// Evaluates `items` in a single batched forward pass.
    /// Every item's parent must either have been evaluated in an earlier call or appear earlier in `items`.
    /// Writes one contiguous `f32[vocab_size]` row per item with `need_logits == true` into `logits_out`.
    /// Returns the number of logit rows written, or `-1` on error.
    pub fn eval_batch(&mut self, items: &[BatchItem], logits_out: &mut Vec<f32>) -> i32 {
        self.eval_batch_with_cancel(items, logits_out, || false)
    }

    /// Evaluates `items` in a single batched forward pass, polling `cancel()` before embeddings,
    /// between every transformer layer, and before final norm + LM head.
    ///
    /// Returns:
    /// - `>= 0`: number of logit rows written into `logits_out`.
    /// - `-1`: invalid cell/batch input.
    /// - [`EVAL_CANCELLED`] (`-2`): cancelled early (`logits_out` is cleared). Callers MUST
    ///   free/roll back every cell passed in `items`; all previously evaluated ancestor cells
    ///   remain untouched and valid.
    pub fn eval_batch_with_cancel<F>(
        &mut self,
        items: &[BatchItem],
        logits_out: &mut Vec<f32>,
        mut cancel: F,
    ) -> i32
    where
        F: FnMut() -> bool,
    {
        let count = items.len();
        if count == 0 {
            logits_out.clear();
            return 0;
        }
        if cancel() {
            logits_out.clear();
            return EVAL_CANCELLED;
        }
        let h = *self.model.header();
        let d = h.d_model as usize;
        let f = h.ffn_dim as usize;
        let n_h = h.n_heads as usize;
        let n_kv = h.n_kv_heads as usize;
        let h_dim = h.head_dim as usize;
        let kv_dim = n_kv * h_dim;
        let kv_group = n_h / n_kv;
        let v = h.vocab_size as usize;
        let nb_d = d / QUANT_GROUP;
        let nb_f = f / QUANT_GROUP;
        let eps = h.rms_norm_eps;
        let inv_sqrt_hd = 1.0 / (h_dim as f32).sqrt();

        // Validate cells (including uniqueness within this batch so parallel per-cell writes into
        // `canon_cache`/`k_cache`/`v_cache` are provably disjoint) and collect ancestor chains.
        self.seen_bits.fill(0);
        self.chain_buf.clear();
        self.chain_off.resize(count, 0);
        self.chain_len.resize(count, 0);
        let mut max_chain_len = 0usize;
        for (m, item) in items.iter().enumerate() {
            let c = item.cell;
            if c < 0 || (c as usize) >= self.max_cells || !self.cells[c as usize].alive {
                return -1;
            }
            let cu = c as usize;
            let bit = 1u64 << (cu & 63);
            if (self.seen_bits[cu >> 6] & bit) != 0 {
                return -1;
            }
            self.seen_bits[cu >> 6] |= bit;

            let tok = self.cells[cu].token;
            if tok < 0 || (tok as usize) >= v {
                return -1;
            }
            let mut cur = c;
            let mut expected_pos = self.cells[cu].pos;
            let mut expected_gen = self.cells[cu].gen;
            if expected_pos < 0 || expected_pos >= h.max_ctx as i32 {
                return -1;
            }
            let start_off = self.chain_buf.len();
            self.chain_off[m] = start_off;
            while cur >= 0 {
                if (cur as usize) >= self.max_cells {
                    return -1;
                }
                let cc = self.cells[cur as usize];
                if !cc.alive || cc.pos != expected_pos || cc.gen != expected_gen {
                    return -1;
                }
                self.chain_buf.push(cur);
                expected_gen = cc.parent_gen;
                cur = cc.parent;
                expected_pos -= 1;
            }
            if expected_pos != -1 {
                return -1;
            }
            let len = self.chain_buf.len() - start_off;
            self.chain_len[m] = len;
            if len > max_chain_len {
                max_chain_len = len;
            }
        }

        // Ensure scratch buffers fit `count` tokens.
        let max_nb = nb_d.max(nb_f);
        if self.x.len() < count * d {
            self.x.resize(count * d, 0.0);
        }
        if self.norm_buf.len() < count * d.max(f) {
            self.norm_buf.resize(count * d.max(f), 0.0);
        }
        if self.act_q8.len() < count * max_nb {
            self.act_q8.resize(count * max_nb, ActQ8::default());
        }
        if self.q.len() < count * d {
            self.q.resize(count * d, 0.0);
        }
        if self.k.len() < count * kv_dim {
            self.k.resize(count * kv_dim, 0.0);
        }
        if self.v.len() < count * kv_dim {
            self.v.resize(count * kv_dim, 0.0);
        }
        if self.attn_out.len() < count * d {
            self.attn_out.resize(count * d, 0.0);
        }
        let total_heads = count * n_h;
        if self.attn_scores.len() < total_heads * max_chain_len {
            self.attn_scores.resize(total_heads * max_chain_len, 0.0);
        }
        if self.gate.len() < count * f {
            self.gate.resize(count * f, 0.0);
        }
        if self.up.len() < count * f {
            self.up.resize(count * f, 0.0);
        }
        if self.tmp.len() < count * d {
            self.tmp.resize(count * d, 0.0);
        }

        let has_ngram = self.model.has_ngram();
        let ng_cat_stride = 3 * (h.ngram_dim as usize);
        if has_ngram {
            if self.ngram_cat.len() < count * ng_cat_stride {
                self.ngram_cat.resize(count * ng_cat_stride, 0.0);
            }
            if self.ngram_proj_buf.len() < count * d {
                self.ngram_proj_buf.resize(count * d, 0.0);
            }
            if self.ngram_norm_buf.len() < count * d {
                self.ngram_norm_buf.resize(count * d, 0.0);
            }
        }

        let kernels = self.kernels;
        let model = &*self.model;
        let cells = &self.cells[..];
        let tok_emb_ptr = model.tok_emb_ptr();

        // Keep worker threads in lock-free spin mode for the duration of this forward pass.
        let mut batch_guard = ScopedBatch::new(&mut self.pool);

        // 1. Token embeddings (Q8_0) + optional N-gram hash memory (parallel over `m`).
        {
            let tok_emb = SyncConstPtr(tok_emb_ptr);
            let x_ptr = SyncPtr(self.x.as_mut_ptr());
            let ng_cat = SyncPtr(self.ngram_cat.as_mut_ptr());
            let ng_proj = SyncPtr(self.ngram_proj_buf.as_mut_ptr());
            let ng_norm = SyncPtr(self.ngram_norm_buf.as_mut_ptr());
            // SAFETY: Disjoint token indices `m in m0..m1` own disjoint rows of `x`, `ngram_cat`,
            // `ngram_proj_buf`, and `ngram_norm_buf`; `tok < vocab_size` was validated above.
            let embed_grain = if has_ngram { 1 } else { 4 };
            batch_guard.parallel_for(count, embed_grain, move |m0, m1| unsafe {
                for (m, item) in items[m0..m1].iter().enumerate() {
                    let m = m0 + m;
                    let c = item.cell;
                    let tok = cells[c as usize].token as usize;
                    let xm = x_ptr.get().add(m * d);
                    (kernels.dequant_q8_0_row)(tok_emb.get().add(tok * nb_d), xm, nb_d);
                    if has_ngram {
                        Self::compute_ngram_for_cell(
                            model,
                            kernels,
                            cells,
                            c,
                            xm,
                            ng_cat.get().add(m * ng_cat_stride),
                            ng_proj.get().add(m * d),
                            ng_norm.get().add(m * d),
                        );
                    }
                }
            });
        }

        let use_conv = model.has_canon_conv();
        let use_qk_norm = model.has_qk_norm();
        let kv_layer_stride = self.max_cells * kv_dim;
        let canon_layer_stride = self.max_cells * d;
        let n_layers = h.n_layers as usize;

        for l in 0..n_layers {
            if l > 0 && cancel() {
                logits_out.clear();
                return EVAL_CANCELLED;
            }
            let lw = *model.layer(l);
            let has_prev_res = l > 0;
            let norm1_ptr = SyncConstPtr(model.f32_ptr(lw.norm1));

            // 2a + 2b. Optional fused residual from previous layer, optional Canon depthwise
            // causal Conv1d(k=4), and pre-attention RMSNorm + Q8 activation quantization.
            if use_conv {
                let canon_w = model.f32_ptr(lw.canon.unwrap());
                // SAFETY: `canon_cache` has `n_layers * max_cells * d` elements and `canon_scale`
                // has `n_layers * max_cells` elements.
                let layer_canon_raw =
                    unsafe { self.canon_cache.as_mut_ptr().add(l * canon_layer_stride) };
                // SAFETY: `l < n_layers` and `canon_scale` has `n_layers * max_cells` elements.
                let layer_scale_raw =
                    unsafe { self.canon_scale.as_mut_ptr().add(l * self.max_cells) };

                // Phase 1: apply previous layer residual (if any) and populate `layer_canon` /
                // `layer_scale` in parallel before Phase 2 reads parent cells (which may be in
                // the same batch).
                {
                    let x_ptr = SyncPtr(self.x.as_mut_ptr());
                    let tmp_ptr = SyncConstPtr(self.tmp.as_ptr());
                    let lc_ptr = SyncPtr(layer_canon_raw);
                    let ls_ptr = SyncPtr(layer_scale_raw);
                    // SAFETY: Every `item.cell` was verified unique and `< max_cells`, so writes
                    // to `x[m]`, `layer_canon[cell_idx]`, and `layer_scale[cell_idx]` are disjoint.
                    batch_guard.parallel_for(count, 4, move |m0, m1| unsafe {
                        for (off, item) in items[m0..m1].iter().enumerate() {
                            let m = m0 + off;
                            let xm = x_ptr.get().add(m * d);
                            if has_prev_res {
                                add_f32_inplace(xm, tmp_ptr.get().add(m * d), d);
                            }
                            let cell_idx = item.cell as usize;
                            let dst = lc_ptr.get().add(cell_idx * d);
                            *ls_ptr.get().add(cell_idx) = (kernels.f32_to_scaled_fp16)(xm, dst, d);
                        }
                    });
                }

                // Phase 2: Canon conv + pre-attention RMSNorm + Q8 quantization in parallel.
                {
                    let x_ptr = SyncPtr(self.x.as_mut_ptr());
                    let norm_ptr = SyncPtr(self.norm_buf.as_mut_ptr());
                    let act_ptr = SyncPtr(self.act_q8.as_mut_ptr());
                    let lc_ro = SyncConstPtr(layer_canon_raw as *const u16);
                    let ls_ro = SyncConstPtr(layer_scale_raw as *const f32);
                    let w0 = SyncConstPtr(canon_w);
                    // SAFETY: `canon_w` has `4 * d` floats.
                    let w1 = SyncConstPtr(unsafe { canon_w.add(d) });
                    // SAFETY: `canon_w` has `4 * d` floats.
                    let w2 = SyncConstPtr(unsafe { canon_w.add(2 * d) });
                    // SAFETY: `canon_w` has `4 * d` floats.
                    let w3 = SyncConstPtr(unsafe { canon_w.add(3 * d) });
                    // SAFETY: Phase 1 completed before this barrier, so `lc_ro`/`ls_ro` are
                    // read-only; each `m` writes disjoint `x[m]`, `norm_buf[m]`, and `act_q8[m]`.
                    batch_guard.parallel_for(count, 2, move |m0, m1| unsafe {
                        for (off, item) in items[m0..m1].iter().enumerate() {
                            let m = m0 + off;
                            let c = item.cell as usize;
                            let p1 = cells[c].parent;
                            let p2 = if p1 >= 0 {
                                cells[p1 as usize].parent
                            } else {
                                -1
                            };
                            let p3 = if p2 >= 0 {
                                cells[p2 as usize].parent
                            } else {
                                -1
                            };
                            let xm = x_ptr.get().add(m * d);
                            let (x1, s1) = if p1 >= 0 {
                                (
                                    lc_ro.get().add(p1 as usize * d),
                                    *ls_ro.get().add(p1 as usize),
                                )
                            } else {
                                (std::ptr::null(), 1.0)
                            };
                            let (x2, s2) = if p2 >= 0 {
                                (
                                    lc_ro.get().add(p2 as usize * d),
                                    *ls_ro.get().add(p2 as usize),
                                )
                            } else {
                                (std::ptr::null(), 1.0)
                            };
                            let (x3, s3) = if p3 >= 0 {
                                (
                                    lc_ro.get().add(p3 as usize * d),
                                    *ls_ro.get().add(p3 as usize),
                                )
                            } else {
                                (std::ptr::null(), 1.0)
                            };
                            (kernels.canon_conv_add)(
                                xm,
                                x1,
                                s1,
                                x2,
                                s2,
                                x3,
                                s3,
                                w0.get(),
                                w1.get(),
                                w2.get(),
                                w3.get(),
                                d,
                            );
                            let nm = norm_ptr.get().add(m * d);
                            (kernels.rms_norm)(xm, norm1_ptr.get(), nm, d, eps);
                            (kernels.quantize_row_q8)(nm, act_ptr.get().add(m * nb_d), d);
                        }
                    });
                }
            } else {
                let x_ptr = SyncPtr(self.x.as_mut_ptr());
                let tmp_ptr = SyncConstPtr(self.tmp.as_ptr());
                let norm_ptr = SyncPtr(self.norm_buf.as_mut_ptr());
                let act_ptr = SyncPtr(self.act_q8.as_mut_ptr());
                // SAFETY: Each `m` writes disjoint slices of `x`, `norm_buf`, and `act_q8`.
                batch_guard.parallel_for(count, 2, move |m0, m1| unsafe {
                    for m in m0..m1 {
                        let xm = x_ptr.get().add(m * d);
                        if has_prev_res {
                            add_f32_inplace(xm, tmp_ptr.get().add(m * d), d);
                        }
                        let nm = norm_ptr.get().add(m * d);
                        (kernels.rms_norm)(xm, norm1_ptr.get(), nm, d, eps);
                        (kernels.quantize_row_q8)(nm, act_ptr.get().add(m * nb_d), d);
                    }
                });
            }

            // Fused single-barrier dispatch across Q, K, and V projections
            {
                let g_q = d / 4;
                let g_k = kv_dim / 4;
                let total_g = g_q + 2 * g_k;
                let wq = SyncConstPtr(model.q4_4x8_ptr(lw.wq));
                let wk = SyncConstPtr(model.q4_4x8_ptr(lw.wk));
                let wv = SyncConstPtr(model.q4_4x8_ptr(lw.wv));
                let act = SyncConstPtr(self.act_q8.as_ptr());
                let q_ptr = SyncPtr(self.q.as_mut_ptr());
                let k_ptr = SyncPtr(self.k.as_mut_ptr());
                let v_ptr = SyncPtr(self.v.as_mut_ptr());
                // SAFETY: Worker partitions `[b0, b1)` are disjoint across output row groups of Q/K/V,
                // so writes into `q_ptr`, `k_ptr`, and `v_ptr` never alias; weight/act pointers are read-only.
                batch_guard.parallel_for(total_g, 4, move |b0, b1| unsafe {
                    if b0 < g_q {
                        (kernels.gemm_q4_0_4x8)(
                            wq.get(),
                            act.get(),
                            q_ptr.get(),
                            b0,
                            b1.min(g_q),
                            d,
                            nb_d,
                            count,
                        );
                    }
                    if b1 > g_q && b0 < g_q + g_k {
                        (kernels.gemm_q4_0_4x8)(
                            wk.get(),
                            act.get(),
                            k_ptr.get(),
                            b0.max(g_q) - g_q,
                            b1.min(g_q + g_k) - g_q,
                            kv_dim,
                            nb_d,
                            count,
                        );
                    }
                    if b1 > g_q + g_k {
                        (kernels.gemm_q4_0_4x8)(
                            wv.get(),
                            act.get(),
                            v_ptr.get(),
                            b0.max(g_q + g_k) - (g_q + g_k),
                            b1 - (g_q + g_k),
                            kv_dim,
                            nb_d,
                            count,
                        );
                    }
                });
            }

            // 2c. QK-Norm + Interleaved RoPE + store K/V into FP16 arena (parallel over `m`).
            // SAFETY: `k_cache` and `v_cache` hold `n_layers * max_cells * kv_dim` elements and `l < n_layers`.
            let layer_k = unsafe { self.k_cache.as_mut_ptr().add(l * kv_layer_stride) };
            // SAFETY: Same bounds as `layer_k` for `v_cache`.
            let layer_v = unsafe { self.v_cache.as_mut_ptr().add(l * kv_layer_stride) };
            {
                let q_ptr = SyncPtr(self.q.as_mut_ptr());
                let k_ptr = SyncPtr(self.k.as_mut_ptr());
                let v_ptr = SyncConstPtr(self.v.as_ptr());
                let lk_ptr = SyncPtr(layer_k);
                let lv_ptr = SyncPtr(layer_v);
                let q_norm_ptr = lw.q_norm.map(|o| SyncConstPtr(model.f32_ptr(o)));
                let k_norm_ptr = lw.k_norm.map(|o| SyncConstPtr(model.f32_ptr(o)));
                // SAFETY: Every `item.cell` was validated unique and `< max_cells`, so parallel
                // writes to `q[m]`, `k[m]`, `layer_k[c]`, and `layer_v[c]` are strictly disjoint.
                batch_guard.parallel_for(count, 2, move |m0, m1| unsafe {
                    for (off, item) in items[m0..m1].iter().enumerate() {
                        let m = m0 + off;
                        let c = item.cell as usize;
                        let pos = cells[c].pos as usize;
                        let qm = q_ptr.get().add(m * d);
                        let km = k_ptr.get().add(m * kv_dim);
                        let vm = v_ptr.get().add(m * kv_dim);

                        if use_qk_norm {
                            let qn = q_norm_ptr.unwrap().get();
                            let kn = k_norm_ptr.unwrap().get();
                            for hi in 0..n_h {
                                let qh = qm.add(hi * h_dim);
                                (kernels.rms_norm)(qh, qn, qh, h_dim, eps);
                            }
                            for hi in 0..n_kv {
                                let kh = km.add(hi * h_dim);
                                (kernels.rms_norm)(kh, kn, kh, h_dim, eps);
                            }
                        }
                        Self::apply_rope(model, qm, n_h, h_dim, pos);
                        Self::apply_rope(model, km, n_kv, h_dim, pos);

                        (kernels.f32_to_fp16)(km, lk_ptr.get().add(c * kv_dim), kv_dim);
                        (kernels.f32_to_fp16)(vm, lv_ptr.get().add(c * kv_dim), kv_dim);
                    }
                });
            }

            // 2d. Exact ancestor-chain causal GQA attention + `attn_out` Q8 quantization.
            {
                let chain_buf = SyncConstPtr(self.chain_buf.as_ptr());
                let chain_off = SyncConstPtr(self.chain_off.as_ptr());
                let chain_len = SyncConstPtr(self.chain_len.as_ptr());
                let q_ptr = SyncConstPtr(self.q.as_ptr());
                let lk_ptr = SyncConstPtr(layer_k as *const u16);
                let lv_ptr = SyncConstPtr(layer_v as *const u16);
                let scores_ptr = SyncPtr(self.attn_scores.as_mut_ptr());
                let out_ptr = SyncPtr(self.attn_out.as_mut_ptr());
                let act_ptr = SyncPtr(self.act_q8.as_mut_ptr());
                let nt = batch_guard.num_threads();

                if count >= nt * 2 && count.is_multiple_of(nt) {
                    // Token-parallel fused attention + Q8 quantization: each thread owns complete
                    // tokens so `attn_out[m]` stays hot in L1 and we eliminate a barrier.
                    // SAFETY: Disjoint `m in m0..m1` own disjoint `attn_scores`, `attn_out`, and `act_q8`.
                    batch_guard.parallel_for(count, 1, move |m0, m1| unsafe {
                        for m in m0..m1 {
                            let ch = chain_buf.get().add(*chain_off.get().add(m));
                            let len = *chain_len.get().add(m);
                            for hi in 0..n_h {
                                let idx = m * n_h + hi;
                                let kvh = hi / kv_group;
                                let scores = scores_ptr.get().add(idx * max_chain_len);
                                let qh = q_ptr.get().add(m * d + hi * h_dim);

                                let mut max_score = f32::NEG_INFINITY;
                                for t in 0..len {
                                    let cell_idx = *ch.add(t) as usize;
                                    let kh = lk_ptr.get().add(cell_idx * kv_dim + kvh * h_dim);
                                    let sc = (kernels.dot_f32_f16)(qh, kh, h_dim) * inv_sqrt_hd;
                                    *scores.add(t) = sc;
                                    if sc > max_score {
                                        max_score = sc;
                                    }
                                }
                                (kernels.softmax_inplace)(scores, len, max_score);
                                let oh = out_ptr.get().add(m * d + hi * h_dim);
                                std::ptr::write_bytes(oh, 0, h_dim);
                                for t in 0..len {
                                    let prob = *scores.add(t);
                                    let cell_idx = *ch.add(t) as usize;
                                    let vh = lv_ptr.get().add(cell_idx * kv_dim + kvh * h_dim);
                                    (kernels.axpy_f32_f16)(oh, vh, prob, h_dim);
                                }
                            }
                            (kernels.quantize_row_q8)(
                                out_ptr.get().add(m * d),
                                act_ptr.get().add(m * nb_d),
                                d,
                            );
                        }
                    });
                } else {
                    // Head-parallel attention (splits `M=1..6` across all threads), followed by
                    // parallel Q8 quantization of `attn_out`.
                    // SAFETY: Each `idx` in `[idx0, idx1)` owns a unique `(m, hi)` slice.
                    batch_guard.parallel_for(total_heads, 2, move |idx0, idx1| unsafe {
                        for idx in idx0..idx1 {
                            let m = idx / n_h;
                            let hi = idx % n_h;
                            let kvh = hi / kv_group;
                            let ch = chain_buf.get().add(*chain_off.get().add(m));
                            let len = *chain_len.get().add(m);
                            let scores = scores_ptr.get().add(idx * max_chain_len);
                            let qh = q_ptr.get().add(m * d + hi * h_dim);

                            let mut max_score = f32::NEG_INFINITY;
                            for t in 0..len {
                                let cell_idx = *ch.add(t) as usize;
                                let kh = lk_ptr.get().add(cell_idx * kv_dim + kvh * h_dim);
                                let sc = (kernels.dot_f32_f16)(qh, kh, h_dim) * inv_sqrt_hd;
                                *scores.add(t) = sc;
                                if sc > max_score {
                                    max_score = sc;
                                }
                            }
                            (kernels.softmax_inplace)(scores, len, max_score);
                            let oh = out_ptr.get().add(m * d + hi * h_dim);
                            std::ptr::write_bytes(oh, 0, h_dim);
                            for t in 0..len {
                                let prob = *scores.add(t);
                                let cell_idx = *ch.add(t) as usize;
                                let vh = lv_ptr.get().add(cell_idx * kv_dim + kvh * h_dim);
                                (kernels.axpy_f32_f16)(oh, vh, prob, h_dim);
                            }
                        }
                    });
                    let out_ro = SyncConstPtr(self.attn_out.as_ptr());
                    // SAFETY: Disjoint `m` write disjoint `act_q8[m * nb_d..]`.
                    batch_guard.parallel_for(count, 4, move |m0, m1| unsafe {
                        for m in m0..m1 {
                            (kernels.quantize_row_q8)(
                                out_ro.get().add(m * d),
                                act_ptr.get().add(m * nb_d),
                                d,
                            );
                        }
                    });
                }
            }

            // 2e. Output projection
            {
                let wo = SyncConstPtr(model.q4_4x8_ptr(lw.wo));
                let act = SyncConstPtr(self.act_q8.as_ptr());
                let tmp_ptr = SyncPtr(self.tmp.as_mut_ptr());
                // SAFETY: Disjoint 4-row groups `[g0, g1)` write disjoint rows into `self.tmp`.
                batch_guard.parallel_for(d / 4, 8, move |g0, g1| unsafe {
                    (kernels.gemm_q4_0_4x8)(
                        wo.get(),
                        act.get(),
                        tmp_ptr.get(),
                        g0,
                        g1,
                        d,
                        nb_d,
                        count,
                    );
                });
            }

            // 2f. Fused attention residual (`x += tmp`) + pre-FFN RMSNorm + Q8 quantization.
            {
                let norm2_ptr = SyncConstPtr(model.f32_ptr(lw.norm2));
                let x_ptr = SyncPtr(self.x.as_mut_ptr());
                let tmp_ptr = SyncConstPtr(self.tmp.as_ptr());
                let norm_ptr = SyncPtr(self.norm_buf.as_mut_ptr());
                let act_ptr = SyncPtr(self.act_q8.as_mut_ptr());
                // SAFETY: Disjoint `m` write disjoint slices of `x`, `norm_buf`, and `act_q8`.
                batch_guard.parallel_for(count, 2, move |m0, m1| unsafe {
                    for m in m0..m1 {
                        let xm = x_ptr.get().add(m * d);
                        add_f32_inplace(xm, tmp_ptr.get().add(m * d), d);
                        let nm = norm_ptr.get().add(m * d);
                        (kernels.rms_norm)(xm, norm2_ptr.get(), nm, d, eps);
                        (kernels.quantize_row_q8)(nm, act_ptr.get().add(m * nb_d), d);
                    }
                });
            }

            // Fused single-barrier dispatch across gate_proj and up_proj
            {
                let g_f = f / 4;
                let w_gate = SyncConstPtr(model.q4_4x8_ptr(lw.w_gate));
                let w_up = SyncConstPtr(model.q4_4x8_ptr(lw.w_up));
                let act = SyncConstPtr(self.act_q8.as_ptr());
                let gate_ptr = SyncPtr(self.gate.as_mut_ptr());
                let up_ptr = SyncPtr(self.up.as_mut_ptr());
                // SAFETY: Disjoint partitions `[b0, b1)` write disjoint rows of `gate` and `up`.
                batch_guard.parallel_for(2 * g_f, 8, move |b0, b1| unsafe {
                    if b0 < g_f {
                        (kernels.gemm_q4_0_4x8)(
                            w_gate.get(),
                            act.get(),
                            gate_ptr.get(),
                            b0,
                            b1.min(g_f),
                            f,
                            nb_d,
                            count,
                        );
                    }
                    if b1 > g_f {
                        (kernels.gemm_q4_0_4x8)(
                            w_up.get(),
                            act.get(),
                            up_ptr.get(),
                            b0.max(g_f) - g_f,
                            b1 - g_f,
                            f,
                            nb_d,
                            count,
                        );
                    }
                });
            }

            // Parallel SIMD SwiGLU (`silu(gate) * up`) + Q8 quantization.
            {
                let gate_ptr = SyncConstPtr(self.gate.as_ptr());
                let up_ptr = SyncConstPtr(self.up.as_ptr());
                let norm_ptr = SyncPtr(self.norm_buf.as_mut_ptr());
                let act_ptr = SyncPtr(self.act_q8.as_mut_ptr());
                // SAFETY: Disjoint `m` write disjoint rows of `norm_buf` and `act_q8`.
                batch_guard.parallel_for(count, 1, move |m0, m1| unsafe {
                    for m in m0..m1 {
                        let gm = gate_ptr.get().add(m * f);
                        let um = up_ptr.get().add(m * f);
                        let act = norm_ptr.get().add(m * f);
                        (kernels.swiglu_f32)(gm, um, act, f);
                        (kernels.quantize_row_q8)(act, act_ptr.get().add(m * nb_f), f);
                    }
                });
            }

            {
                let w_down = SyncConstPtr(model.q4_4x8_ptr(lw.w_down));
                let act = SyncConstPtr(self.act_q8.as_ptr());
                let tmp_ptr = SyncPtr(self.tmp.as_mut_ptr());
                // SAFETY: Disjoint 4-row groups `[g0, g1)` write disjoint rows into `self.tmp`.
                batch_guard.parallel_for(d / 4, 8, move |g0, g1| unsafe {
                    (kernels.gemm_q4_0_4x8)(
                        w_down.get(),
                        act.get(),
                        tmp_ptr.get(),
                        g0,
                        g1,
                        d,
                        nb_f,
                        count,
                    );
                });
            }
        }

        // Check cancellation right before final norm + tied LM head (`V` rows of Q8_0 GEMM).
        if cancel() {
            logits_out.clear();
            return EVAL_CANCELLED;
        }

        // 3. Final residual + RMSNorm + tied LM head (ONLY for items requesting logits!)
        self.logit_items.clear();
        for (m, item) in items.iter().enumerate() {
            if item.need_logits {
                self.logit_items.push(m);
            }
        }
        let n_logits = self.logit_items.len();
        logits_out.resize(n_logits * v, 0.0);
        if n_logits > 0 {
            let has_final_res = n_layers > 0;
            let final_norm_ptr = SyncConstPtr(model.final_norm_ptr());
            let x_ptr = SyncPtr(self.x.as_mut_ptr());
            let tmp_ptr = SyncConstPtr(self.tmp.as_ptr());
            let norm_ptr = SyncPtr(self.norm_buf.as_mut_ptr());
            let act_ptr = SyncPtr(self.act_q8.as_mut_ptr());
            let logit_idx = SyncConstPtr(self.logit_items.as_ptr());
            // SAFETY: Each `li` maps to a distinct `m` and writes disjoint `x[m]`, `norm_buf[li]`,
            // and `act_q8[li]`.
            batch_guard.parallel_for(n_logits, 2, move |li0, li1| unsafe {
                for li in li0..li1 {
                    let m = *logit_idx.get().add(li);
                    let xm = x_ptr.get().add(m * d);
                    if has_final_res {
                        add_f32_inplace(xm, tmp_ptr.get().add(m * d), d);
                    }
                    let nm = norm_ptr.get().add(li * d);
                    (kernels.rms_norm)(xm, final_norm_ptr.get(), nm, d, eps);
                    (kernels.quantize_row_q8)(nm, act_ptr.get().add(li * nb_d), d);
                }
            });

            let tok_emb = SyncConstPtr(tok_emb_ptr);
            let act = SyncConstPtr(self.act_q8.as_ptr());
            let out_ptr = SyncPtr(logits_out.as_mut_ptr());
            // SAFETY: Disjoint vocab ranges `[r0, r1)` write disjoint rows in `logits_out[..n_logits * v]`.
            batch_guard.parallel_for(v, 64, move |r0, r1| unsafe {
                (kernels.gemm_q8_0)(
                    tok_emb.get(),
                    act.get(),
                    out_ptr.get(),
                    r0,
                    r1,
                    v,
                    nb_d,
                    n_logits,
                );
            });
        }
        n_logits as i32
    }
}
