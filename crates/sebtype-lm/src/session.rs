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

#[inline]
fn silu(x: f32) -> f32 {
    x / (1.0 + (-x).exp())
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

        let (ngram_cat, ngram_proj_buf, ngram_norm_buf) = if model.has_ngram() {
            (
                vec![0.0f32; 3 * h.ngram_dim as usize],
                vec![0.0f32; d_model],
                vec![0.0f32; d_model],
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };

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
    }

    fn compute_ngram(&mut self, cell_id: i32, dst: *mut f32) {
        let h = *self.model.header();
        let bos = h.bos_id;
        let mask = (h.ngram_buckets as u64) - 1;
        let nd = h.ngram_dim as usize;
        let nb = nd / QUANT_GROUP;
        let d = h.d_model as usize;

        let c0 = self.cells[cell_id as usize];
        let x0 = c0.token;
        let p1 = c0.parent;
        let x1 = if p1 >= 0 {
            self.cells[p1 as usize].token
        } else {
            bos
        };
        let p2 = if p1 >= 0 {
            self.cells[p1 as usize].parent
        } else {
            -1
        };
        let x2 = if p2 >= 0 {
            self.cells[p2 as usize].token
        } else {
            bos
        };
        let p3 = if p2 >= 0 {
            self.cells[p2 as usize].parent
        } else {
            -1
        };
        let x3 = if p3 >= 0 {
            self.cells[p3 as usize].token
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

        let kernels = self.kernels;
        let is_q4 = self.model.ngram_is_q4();
        let cat_ptr = self.ngram_cat.as_mut_ptr();

        // SAFETY: `cat_ptr` has `3 * nd` floats; `bucket <= mask < ngram_buckets`; table pointers
        // were bounds-validated in `Model::parse_mapped`.
        let lookup_row = |active: bool, bucket: u64, out: *mut f32| unsafe {
            if !active {
                std::ptr::write_bytes(out, 0, nd);
                return;
            }
            if is_q4 {
                (kernels.dequant_q4_0_row)(
                    self.model.ngram_table_q4_ptr().add((bucket as usize) * nb),
                    out,
                    nb,
                );
            } else {
                (kernels.dequant_q8_0_row)(
                    self.model.ngram_table_q8_ptr().add((bucket as usize) * nb),
                    out,
                    nb,
                );
            }
        };

        // SAFETY: `ngram_cat` has `3 * nd` floats, `ngram_proj_buf` and `ngram_norm_buf` have `d`
        // floats, `dst` points to `d` floats of `self.x`, and model pointers match `[d, 3 * nd]` / `[d]`.
        unsafe {
            lookup_row(m2, h2, cat_ptr);
            lookup_row(m3, h3, cat_ptr.add(nd));
            lookup_row(m4, h4, cat_ptr.add(2 * nd));

            (kernels.matvec_f32)(
                self.model.ngram_proj_ptr(),
                cat_ptr,
                self.ngram_proj_buf.as_mut_ptr(),
                d,
                3 * nd,
            );
            (kernels.rms_norm)(
                self.ngram_proj_buf.as_ptr(),
                self.model.ngram_norm_ptr(),
                self.ngram_norm_buf.as_mut_ptr(),
                d,
                h.rms_norm_eps,
            );
            let gate = self.model.ngram_gate();
            for (r, &v) in self.ngram_norm_buf[..d].iter().enumerate() {
                *dst.add(r) += gate * v;
            }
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
        let count = items.len();
        if count == 0 {
            logits_out.clear();
            return 0;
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

        // Validate cells and collect ancestor chains into flat reusable scratch buffers.
        self.chain_buf.clear();
        self.chain_off.resize(count, 0);
        self.chain_len.resize(count, 0);
        let mut max_chain_len = 0usize;
        for (m, item) in items.iter().enumerate() {
            let c = item.cell;
            if c < 0 || (c as usize) >= self.max_cells || !self.cells[c as usize].alive {
                return -1;
            }
            let tok = self.cells[c as usize].token;
            if tok < 0 || (tok as usize) >= v {
                return -1;
            }
            let mut cur = c;
            let mut expected_pos = self.cells[cur as usize].pos;
            let mut expected_gen = self.cells[cur as usize].gen;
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

        // Ensure scratch buffers fit `count` tokens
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

        let kernels = self.kernels;
        let has_ngram = self.model.has_ngram();
        let tok_emb_ptr = self.model.tok_emb_ptr();

        // 1. Token embeddings (Q8_0) + optional N-gram hash memory
        for (m, item) in items.iter().enumerate() {
            let c = item.cell;
            let tok = self.cells[c as usize].token as usize;
            // SAFETY: `self.x.len() >= count * d`, `tok < vocab_size`, and `tok_emb_ptr` has
            // `vocab_size * nb_d` validated Q8_0 blocks.
            let xm = unsafe { self.x.as_mut_ptr().add(m * d) };
            // SAFETY: `tok * nb_d + nb_d <= vocab_size * nb_d` and `xm` has `d = nb_d * 32` floats.
            unsafe {
                (kernels.dequant_q8_0_row)(tok_emb_ptr.add(tok * nb_d), xm, nb_d);
            }
            if has_ngram {
                self.compute_ngram(c, xm);
            }
        }

        // Keep worker threads in lock-free spin mode for the duration of this forward pass.
        let mut batch_guard = ScopedBatch::new(&mut self.pool);

        let use_conv = self.model.has_canon_conv();
        let use_qk_norm = self.model.has_qk_norm();
        let kv_layer_stride = self.max_cells * kv_dim;
        let canon_layer_stride = self.max_cells * d;

        for l in 0..h.n_layers as usize {
            let lw = *self.model.layer(l);

            // 2a. Optional Canon depthwise causal Conv1d(k=4): x = x + conv(x)
            if use_conv {
                let canon_w = self.model.f32_ptr(lw.canon.unwrap());
                // SAFETY: `canon_cache` has `n_layers * max_cells * d` elements, `canon_scale` has
                // `n_layers * max_cells` elements, `canon_w` has `4 * d` floats, and every cell
                // index (`item.cell`, `p1`, `p2`, `p3`) was validated `< max_cells`.
                unsafe {
                    let layer_canon = self.canon_cache.as_mut_ptr().add(l * canon_layer_stride);
                    let layer_scale = self.canon_scale.as_mut_ptr().add(l * self.max_cells);
                    for (m, item) in items.iter().enumerate() {
                        let xm = self.x.as_ptr().add(m * d);
                        let cell_idx = item.cell as usize;
                        let dst = layer_canon.add(cell_idx * d);
                        *layer_scale.add(cell_idx) = (kernels.f32_to_scaled_fp16)(xm, dst, d);
                    }
                    let w0 = canon_w;
                    let w1 = canon_w.add(d);
                    let w2 = canon_w.add(2 * d);
                    let w3 = canon_w.add(3 * d);
                    for (m, item) in items.iter().enumerate() {
                        let c = item.cell as usize;
                        let p1 = self.cells[c].parent;
                        let p2 = if p1 >= 0 {
                            self.cells[p1 as usize].parent
                        } else {
                            -1
                        };
                        let p3 = if p2 >= 0 {
                            self.cells[p2 as usize].parent
                        } else {
                            -1
                        };

                        let xm = self.x.as_mut_ptr().add(m * d);
                        let (x1, s1) = if p1 >= 0 {
                            (
                                layer_canon.add(p1 as usize * d) as *const u16,
                                *layer_scale.add(p1 as usize),
                            )
                        } else {
                            (std::ptr::null(), 1.0)
                        };
                        let (x2, s2) = if p2 >= 0 {
                            (
                                layer_canon.add(p2 as usize * d) as *const u16,
                                *layer_scale.add(p2 as usize),
                            )
                        } else {
                            (std::ptr::null(), 1.0)
                        };
                        let (x3, s3) = if p3 >= 0 {
                            (
                                layer_canon.add(p3 as usize * d) as *const u16,
                                *layer_scale.add(p3 as usize),
                            )
                        } else {
                            (std::ptr::null(), 1.0)
                        };
                        (kernels.canon_conv_add)(xm, x1, s1, x2, s2, x3, s3, w0, w1, w2, w3, d);
                    }
                }
            }

            // 2b. Pre-attention RMSNorm + quantize activations once for Q/K/V
            let norm1_ptr = self.model.f32_ptr(lw.norm1);
            // SAFETY: `self.x`, `self.norm_buf`, and `self.act_q8` are sized for `count` rows of `d`/`nb_d`.
            unsafe {
                for m in 0..count {
                    let xm = self.x.as_ptr().add(m * d);
                    let nm = self.norm_buf.as_mut_ptr().add(m * d);
                    (kernels.rms_norm)(xm, norm1_ptr, nm, d, eps);
                    (kernels.quantize_row_q8)(nm, self.act_q8.as_mut_ptr().add(m * nb_d), d);
                }
            }

            // Fused single-barrier dispatch across Q, K, and V projections
            {
                let g_q = d / 4;
                let g_k = kv_dim / 4;
                let total_g = g_q + 2 * g_k;
                let wq = SyncConstPtr(self.model.q4_4x8_ptr(lw.wq));
                let wk = SyncConstPtr(self.model.q4_4x8_ptr(lw.wk));
                let wv = SyncConstPtr(self.model.q4_4x8_ptr(lw.wv));
                let act = SyncConstPtr(self.act_q8.as_ptr());
                let q_ptr = SyncPtr(self.q.as_mut_ptr());
                let k_ptr = SyncPtr(self.k.as_mut_ptr());
                let v_ptr = SyncPtr(self.v.as_mut_ptr());
                // SAFETY: Worker partitions `[b0, b1)` are disjoint across output row groups of Q/K/V,
                // so writes into `q_ptr`, `k_ptr`, and `v_ptr` never alias; weight/act pointers are read-only.
                batch_guard.parallel_for(total_g, 8, move |b0, b1| unsafe {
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

            // 2c. QK-Norm + Interleaved RoPE + store K/V into FP16 arena
            // SAFETY: `k_cache` and `v_cache` hold `n_layers * max_cells * kv_dim` elements and `l < n_layers`.
            let layer_k = unsafe { self.k_cache.as_mut_ptr().add(l * kv_layer_stride) };
            // SAFETY: Same bounds as `layer_k` for `v_cache`.
            let layer_v = unsafe { self.v_cache.as_mut_ptr().add(l * kv_layer_stride) };
            let q_norm_ptr = lw.q_norm.map(|o| self.model.f32_ptr(o));
            let k_norm_ptr = lw.k_norm.map(|o| self.model.f32_ptr(o));
            for (m, item) in items.iter().enumerate() {
                let c = item.cell as usize;
                let pos = self.cells[c].pos as usize;
                // SAFETY: `q`, `k`, and `v` are sized for `count * d` / `count * kv_dim`.
                let qm = unsafe { self.q.as_mut_ptr().add(m * d) };
                // SAFETY: `m < count` and `self.k.len() >= count * kv_dim`.
                let km = unsafe { self.k.as_mut_ptr().add(m * kv_dim) };
                // SAFETY: `m < count` and `self.v.len() >= count * kv_dim`.
                let vm = unsafe { self.v.as_ptr().add(m * kv_dim) };

                if use_qk_norm {
                    let qn = q_norm_ptr.unwrap();
                    let kn = k_norm_ptr.unwrap();
                    // SAFETY: `n_h * h_dim == d`, `n_kv * h_dim == kv_dim`, and `qn`/`kn` have `h_dim` floats.
                    unsafe {
                        for hi in 0..n_h {
                            let qh = qm.add(hi * h_dim);
                            (kernels.rms_norm)(qh, qn, qh, h_dim, eps);
                        }
                        for hi in 0..n_kv {
                            let kh = km.add(hi * h_dim);
                            (kernels.rms_norm)(kh, kn, kh, h_dim, eps);
                        }
                    }
                }
                Self::apply_rope(&self.model, qm, n_h, h_dim, pos);
                Self::apply_rope(&self.model, km, n_kv, h_dim, pos);

                // SAFETY: `c < max_cells`, so `layer_k`/`layer_v` at `c * kv_dim` have `kv_dim` slots.
                unsafe {
                    (kernels.f32_to_fp16)(km, layer_k.add(c * kv_dim), kv_dim);
                    (kernels.f32_to_fp16)(vm, layer_v.add(c * kv_dim), kv_dim);
                }
            }

            // 2d. Exact ancestor-chain causal GQA attention (parallel over count * n_h)
            {
                let chain_buf = SyncConstPtr(self.chain_buf.as_ptr());
                let chain_off = SyncConstPtr(self.chain_off.as_ptr());
                let chain_len = SyncConstPtr(self.chain_len.as_ptr());
                let q_ptr = SyncConstPtr(self.q.as_ptr());
                let lk_ptr = SyncConstPtr(layer_k as *const u16);
                let lv_ptr = SyncConstPtr(layer_v as *const u16);
                let scores_ptr = SyncPtr(self.attn_scores.as_mut_ptr());
                let out_ptr = SyncPtr(self.attn_out.as_mut_ptr());

                // SAFETY: Each `idx` in `[idx0, idx1)` owns a unique `(m, hi)` head slice in
                // `attn_scores` and `attn_out`; all ancestor cell indices in `chain_buf` were validated `< max_cells`.
                batch_guard.parallel_for(total_heads, 4, move |idx0, idx1| unsafe {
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
                        let mut sum_exp = 0.0f32;
                        for t in 0..len {
                            let w = (*scores.add(t) - max_score).exp();
                            *scores.add(t) = w;
                            sum_exp += w;
                        }
                        let inv_sum = 1.0 / sum_exp;
                        let oh = out_ptr.get().add(m * d + hi * h_dim);
                        std::ptr::write_bytes(oh, 0, h_dim);
                        for t in 0..len {
                            let prob = *scores.add(t) * inv_sum;
                            let cell_idx = *ch.add(t) as usize;
                            let vh = lv_ptr.get().add(cell_idx * kv_dim + kvh * h_dim);
                            (kernels.axpy_f32_f16)(oh, vh, prob, h_dim);
                        }
                    }
                });
            }

            // 2e. Output projection + residual
            // SAFETY: `attn_out` has `count * d` floats and `act_q8` has `count * max_nb` blocks.
            unsafe {
                for m in 0..count {
                    (kernels.quantize_row_q8)(
                        self.attn_out.as_ptr().add(m * d),
                        self.act_q8.as_mut_ptr().add(m * nb_d),
                        d,
                    );
                }
            }
            {
                let wo = SyncConstPtr(self.model.q4_4x8_ptr(lw.wo));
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
            for (xv, &tv) in self.x[..count * d].iter_mut().zip(&self.tmp[..count * d]) {
                *xv += tv;
            }

            // 2f. Pre-FFN RMSNorm + SwiGLU + residual
            let norm2_ptr = self.model.f32_ptr(lw.norm2);
            // SAFETY: `x`, `norm_buf`, and `act_q8` are sized for `count` rows of `d` / `nb_d`.
            unsafe {
                for m in 0..count {
                    let xm = self.x.as_ptr().add(m * d);
                    let nm = self.norm_buf.as_mut_ptr().add(m * d);
                    (kernels.rms_norm)(xm, norm2_ptr, nm, d, eps);
                    (kernels.quantize_row_q8)(nm, self.act_q8.as_mut_ptr().add(m * nb_d), d);
                }
            }
            // Fused single-barrier dispatch across gate_proj and up_proj
            {
                let g_f = f / 4;
                let w_gate = SyncConstPtr(self.model.q4_4x8_ptr(lw.w_gate));
                let w_up = SyncConstPtr(self.model.q4_4x8_ptr(lw.w_up));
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

            // SAFETY: `gate`, `up`, and `norm_buf` have at least `count * f` floats; `act_q8` has `count * max_nb` blocks.
            unsafe {
                for m in 0..count {
                    let gm = self.gate.as_ptr().add(m * f);
                    let um = self.up.as_ptr().add(m * f);
                    let act = self.norm_buf.as_mut_ptr().add(m * f);
                    for i in 0..f {
                        *act.add(i) = silu(*gm.add(i)) * *um.add(i);
                    }
                    (kernels.quantize_row_q8)(act, self.act_q8.as_mut_ptr().add(m * nb_f), f);
                }
            }
            {
                let w_down = SyncConstPtr(self.model.q4_4x8_ptr(lw.w_down));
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
            for (xv, &tv) in self.x[..count * d].iter_mut().zip(&self.tmp[..count * d]) {
                *xv += tv;
            }
        }

        // 3. Final RMSNorm + tied LM head (ONLY for items requesting logits!)
        let mut n_logits = 0usize;
        let final_norm_ptr = self.model.final_norm_ptr();
        // SAFETY: `n_logits <= count`; `x`, `norm_buf`, and `act_q8` are sized for `count` rows.
        unsafe {
            for (m, item) in items.iter().enumerate() {
                if !item.need_logits {
                    continue;
                }
                let xm = self.x.as_ptr().add(m * d);
                let nm = self.norm_buf.as_mut_ptr().add(n_logits * d);
                (kernels.rms_norm)(xm, final_norm_ptr, nm, d, eps);
                (kernels.quantize_row_q8)(nm, self.act_q8.as_mut_ptr().add(n_logits * nb_d), d);
                n_logits += 1;
            }
        }

        logits_out.resize(n_logits * v, 0.0);
        if n_logits > 0 {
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
