//! Zero-copy mmapped `.sblm` model reader with strict layout validation and precomputed RoPE tables.
//! Apache-2.0, SebType.

use std::collections::HashMap;
use std::path::Path;

use crate::format::{
    BlockQ4_0, BlockQ4_0_4x8, BlockQ8_0, Dtype, SblmHeader, SblmTensorDesc, FLAG_HAS_BOUNDARY_HEAD,
    FLAG_HAS_CANON_CONV, FLAG_HAS_NGRAM, FLAG_HAS_QK_NORM, FLAG_NGRAM_Q4, QUANT_GROUP,
    SBLM_HEADER_SIZE, SBLM_MAGIC, SBLM_TENSOR_DESC_SIZE, SBLM_VERSION,
};
use crate::tokenizer::Tokenizer;
use sebtype_core::mmap::MappedFile;

/// Byte offsets into `Model`'s read-only backing buffer for one transformer layer.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct LayerOffsets {
    pub canon: Option<usize>,  // [conv_kernel, d_model] F32
    pub norm1: usize,          // [d_model] F32
    pub wq: usize,             // [d_model, d_model] Q4_0_4x8
    pub wk: usize,             // [kv_dim, d_model] Q4_0_4x8
    pub wv: usize,             // [kv_dim, d_model] Q4_0_4x8
    pub wo: usize,             // [d_model, d_model] Q4_0_4x8
    pub q_norm: Option<usize>, // [head_dim] F32
    pub k_norm: Option<usize>, // [head_dim] F32
    pub norm2: usize,          // [d_model] F32
    pub w_gate: usize,         // [ffn_dim, d_model] Q4_0_4x8
    pub w_up: usize,           // [ffn_dim, d_model] Q4_0_4x8
    pub w_down: usize,         // [d_model, ffn_dim] Q4_0_4x8
}

/// Read-only mmapped `.sblm` model. Zero load-time weight repacking RAM.
pub struct Model {
    valid: bool,
    header: SblmHeader,
    tokenizer: Tokenizer,

    backing: Option<MappedFile>,
    tok_emb_off: usize,
    final_norm_off: usize,
    layers: Vec<LayerOffsets>,

    ngram_table_off: Option<usize>,
    ngram_proj_off: Option<usize>,
    ngram_norm_off: Option<usize>,
    ngram_gate: f32,

    rope_cos: Vec<f32>,
    rope_sin: Vec<f32>,
}

impl Default for Model {
    fn default() -> Self {
        Self::new()
    }
}

impl Model {
    pub fn new() -> Self {
        Self {
            valid: false,
            header: SblmHeader::default(),
            tokenizer: Tokenizer::new(),
            backing: None,
            tok_emb_off: 0,
            final_norm_off: 0,
            layers: Vec::new(),
            ngram_table_off: None,
            ngram_proj_off: None,
            ngram_norm_off: None,
            ngram_gate: 0.0,
            rope_cos: Vec::new(),
            rope_sin: Vec::new(),
        }
    }

    pub fn from_file(path: impl AsRef<Path>, offset: i64, length: i64) -> Option<Self> {
        let mut m = Self::new();
        if m.open_file(path, offset, length) {
            Some(m)
        } else {
            None
        }
    }

    pub fn from_buffer(bytes: Vec<u8>) -> Option<Self> {
        let mut m = Self::new();
        if m.open_buffer(bytes) {
            Some(m)
        } else {
            None
        }
    }

    pub fn close(&mut self) {
        self.valid = false;
        self.header = SblmHeader::default();
        self.tokenizer.clear();
        self.backing = None;
        self.tok_emb_off = 0;
        self.final_norm_off = 0;
        self.layers.clear();
        self.ngram_table_off = None;
        self.ngram_proj_off = None;
        self.ngram_norm_off = None;
        self.ngram_gate = 0.0;
        self.rope_cos.clear();
        self.rope_sin.clear();
    }

    pub fn open_buffer(&mut self, bytes: Vec<u8>) -> bool {
        self.close();
        if bytes.is_empty() {
            return false;
        }
        let align_mod4 = (bytes.as_ptr() as usize) & 3;
        self.backing = Some(MappedFile::from_vec(bytes));
        if !self.parse_mapped(align_mod4) {
            self.close();
            return false;
        }
        true
    }

    pub fn open_file(&mut self, path: impl AsRef<Path>, offset: i64, length: i64) -> bool {
        self.close();
        // SAFETY: `.sblm` model files and read-only APK assets are immutable while mapped.
        let Some(backing) =
            (unsafe { MappedFile::open_region_clamped(path.as_ref(), offset, length) })
        else {
            return false;
        };
        let align_mod4 = (backing.as_slice().as_ptr() as usize) & 3;
        self.backing = Some(backing);
        if !self.parse_mapped(align_mod4) {
            self.close();
            return false;
        }
        true
    }

    fn parse_mapped(&mut self, slice_align_mod4: usize) -> bool {
        let base = match self.backing.as_ref() {
            Some(b) => b.as_slice(),
            None => return false,
        };
        let size = base.len();
        if size < SBLM_HEADER_SIZE {
            return false;
        }
        let Some(hdr) = SblmHeader::parse(base) else {
            return false;
        };
        if hdr.magic != SBLM_MAGIC || hdr.version != SBLM_VERSION {
            return false;
        }

        // Sensible upper bounds + checked 64-bit arithmetic to reject malformed headers cleanly.
        const MAX_VOCAB: u32 = 262_144;
        const MAX_LAYERS: u32 = 64;
        const MAX_D_MODEL: u32 = 4096;
        const MAX_FFN_DIM: u32 = 16_384;
        const MAX_HEADS: u32 = 128;
        const MAX_HEAD_DIM: u32 = 256;
        const MAX_CTX: u32 = 4096;
        const MAX_TENSORS: u32 = 2048;
        const MAX_NGRAM_BUCKETS: u32 = 16_777_216;
        const MAX_NGRAM_DIM: u32 = 256;

        if hdr.vocab_size == 0
            || hdr.vocab_size > MAX_VOCAB
            || hdr.n_layers == 0
            || hdr.n_layers > MAX_LAYERS
            || hdr.d_model == 0
            || hdr.d_model > MAX_D_MODEL
            || hdr.ffn_dim == 0
            || hdr.ffn_dim > MAX_FFN_DIM
            || hdr.n_heads == 0
            || hdr.n_heads > MAX_HEADS
            || hdr.n_kv_heads == 0
            || hdr.n_kv_heads > hdr.n_heads
            || hdr.head_dim == 0
            || hdr.head_dim > MAX_HEAD_DIM
            || hdr.max_ctx == 0
            || hdr.max_ctx > MAX_CTX
            || hdr.n_tensors == 0
            || hdr.n_tensors > MAX_TENSORS
        {
            return false;
        }
        if !hdr.rope_theta.is_finite()
            || hdr.rope_theta <= 0.0
            || !hdr.rms_norm_eps.is_finite()
            || hdr.rms_norm_eps <= 0.0
        {
            return false;
        }
        if !(hdr.d_model as usize).is_multiple_of(QUANT_GROUP)
            || !(hdr.ffn_dim as usize).is_multiple_of(QUANT_GROUP)
        {
            return false;
        }
        if (hdr.n_heads as u64) * (hdr.head_dim as u64) != (hdr.d_model as u64) {
            return false;
        }
        if (hdr.n_heads % hdr.n_kv_heads) != 0 || (hdr.head_dim % 2) != 0 {
            return false;
        }
        let kv_dim64 = (hdr.n_kv_heads as u64) * (hdr.head_dim as u64);
        if kv_dim64 == 0 || kv_dim64 > hdr.d_model as u64 || !kv_dim64.is_multiple_of(4) {
            return false;
        }

        // Validate special token IDs against vocab_size (-1 permitted only for optional tokens).
        let v_signed = hdr.vocab_size as i64;
        let valid_opt_tok = |id: i32| id == -1 || (id >= 0 && (id as i64) < v_signed);
        if hdr.unk_id < 0 || (hdr.unk_id as i64) >= v_signed {
            return false;
        }
        if !valid_opt_tok(hdr.bos_id)
            || !valid_opt_tok(hdr.eos_id)
            || !valid_opt_tok(hdr.tok_t_id)
            || !valid_opt_tok(hdr.tok_s_id)
            || !valid_opt_tok(hdr.tok_e_id)
            || !valid_opt_tok(hdr.tok_b_id)
        {
            return false;
        }
        let has_boundary_head = (hdr.flags & FLAG_HAS_BOUNDARY_HEAD) != 0;
        if has_boundary_head && hdr.tok_b_id < 0 {
            return false;
        }

        let size64 = size as u64;
        if hdr.vocab_offset > size64 || hdr.vocab_bytes > size64 - hdr.vocab_offset {
            return false;
        }
        let vocab_start = hdr.vocab_offset as usize;
        let vocab_end = vocab_start + hdr.vocab_bytes as usize;
        if !self.tokenizer.init(&hdr, &base[vocab_start..vocab_end]) {
            return false;
        }

        let table_bytes64 = (hdr.n_tensors as u64) * (SBLM_TENSOR_DESC_SIZE as u64);
        if hdr.tensors_offset > size64 || table_bytes64 > size64 - hdr.tensors_offset {
            return false;
        }

        let mut tensors: HashMap<String, SblmTensorDesc> =
            HashMap::with_capacity((hdr.n_tensors as usize) * 2);
        let t_base = hdr.tensors_offset as usize;
        for i in 0..hdr.n_tensors as usize {
            let off = t_base + i * SBLM_TENSOR_DESC_SIZE;
            let Some(d) = SblmTensorDesc::parse(&base[off..off + SBLM_TENSOR_DESC_SIZE]) else {
                return false;
            };
            if d.offset > size64 || d.n_bytes > size64 - d.offset {
                return false;
            }
            tensors.entry(d.name_str().to_string()).or_insert(d);
        }

        let base_ptr_addr = base.as_ptr() as usize;
        let find_tensor = |name: &str,
                           want_dtype: Dtype,
                           want_d0: u32,
                           want_d1: u32,
                           want_bytes: u64|
         -> Option<usize> {
            let d = tensors.get(name)?;
            if Dtype::from_u32(d.dtype) != Some(want_dtype) {
                return None;
            }
            if d.dims[0] != want_d0 || d.dims[1] != want_d1 || d.n_bytes != want_bytes {
                return None;
            }
            let off = usize::try_from(d.offset).ok()?;
            // Enforce 4-byte alignment for directly mapped float* tensors (including APK slice base offset).
            if want_dtype == Dtype::F32
                && (((base_ptr_addr.wrapping_add(off)) & 3) != 0
                    || ((slice_align_mod4.wrapping_add(off)) & 3) != 0)
            {
                return None;
            }
            Some(off)
        };

        let v = hdr.vocab_size;
        let d = hdr.d_model;
        let f = hdr.ffn_dim;
        let kvd = kv_dim64 as u32;
        let hd = hdr.head_dim;

        let f32_bytes = |elems: u64| elems * 4;
        let q8_bytes =
            |r: u64, c: u64| r * (c / QUANT_GROUP as u64) * std::mem::size_of::<BlockQ8_0>() as u64;
        let q4_bytes =
            |r: u64, c: u64| r * (c / QUANT_GROUP as u64) * std::mem::size_of::<BlockQ4_0>() as u64;
        let q4_4x8_bytes = |r: u64, c: u64| {
            (r / 4) * (c / QUANT_GROUP as u64) * std::mem::size_of::<BlockQ4_0_4x8>() as u64
        };

        let Some(tok_emb_off) =
            find_tensor("tok_emb", Dtype::Q8_0, v, d, q8_bytes(v as u64, d as u64))
        else {
            return false;
        };
        let Some(final_norm_off) = find_tensor("final_norm", Dtype::F32, d, 1, f32_bytes(d as u64))
        else {
            return false;
        };
        self.tok_emb_off = tok_emb_off;
        self.final_norm_off = final_norm_off;

        let has_ngram = (hdr.flags & FLAG_HAS_NGRAM) != 0;
        let ngram_is_q4 = (hdr.flags & FLAG_NGRAM_Q4) != 0;
        if has_ngram {
            let b = hdr.ngram_buckets;
            let nd = hdr.ngram_dim;
            if b == 0
                || b > MAX_NGRAM_BUCKETS
                || (b & (b - 1)) != 0
                || nd == 0
                || nd > MAX_NGRAM_DIM
                || !(nd as usize).is_multiple_of(QUANT_GROUP)
            {
                return false;
            }
            let tbl_off = if ngram_is_q4 {
                find_tensor(
                    "ngram.table",
                    Dtype::Q4_0,
                    b,
                    nd,
                    q4_bytes(b as u64, nd as u64),
                )
            } else {
                find_tensor(
                    "ngram.table",
                    Dtype::Q8_0,
                    b,
                    nd,
                    q8_bytes(b as u64, nd as u64),
                )
            };
            let proj_off = find_tensor(
                "ngram.proj",
                Dtype::F32,
                d,
                3 * nd,
                f32_bytes((d as u64) * 3 * (nd as u64)),
            );
            let norm_off = find_tensor("ngram.norm", Dtype::F32, d, 1, f32_bytes(d as u64));
            let gate_off = find_tensor("ngram.gate", Dtype::F32, 1, 1, 4);
            let (Some(tbl_off), Some(proj_off), Some(norm_off), Some(gate_off)) =
                (tbl_off, proj_off, norm_off, gate_off)
            else {
                return false;
            };
            self.ngram_table_off = Some(tbl_off);
            self.ngram_proj_off = Some(proj_off);
            self.ngram_norm_off = Some(norm_off);
            self.ngram_gate = f32::from_le_bytes(base[gate_off..gate_off + 4].try_into().unwrap());
        }

        let has_canon = (hdr.flags & FLAG_HAS_CANON_CONV) != 0;
        let has_qk_norm = (hdr.flags & FLAG_HAS_QK_NORM) != 0;
        let mut layers = Vec::with_capacity(hdr.n_layers as usize);
        for l in 0..hdr.n_layers {
            let p = format!("blk.{l}.");
            let canon = if has_canon {
                if hdr.conv_kernel != 4 {
                    return false;
                }
                let Some(off) = find_tensor(
                    &format!("{p}canon"),
                    Dtype::F32,
                    hdr.conv_kernel,
                    d,
                    f32_bytes((hdr.conv_kernel as u64) * (d as u64)),
                ) else {
                    return false;
                };
                Some(off)
            } else {
                None
            };

            let Some(norm1) =
                find_tensor(&format!("{p}norm1"), Dtype::F32, d, 1, f32_bytes(d as u64))
            else {
                return false;
            };
            let Some(wq) = find_tensor(
                &format!("{p}wq"),
                Dtype::Q4_0_4x8,
                d,
                d,
                q4_4x8_bytes(d as u64, d as u64),
            ) else {
                return false;
            };
            let Some(wk) = find_tensor(
                &format!("{p}wk"),
                Dtype::Q4_0_4x8,
                kvd,
                d,
                q4_4x8_bytes(kvd as u64, d as u64),
            ) else {
                return false;
            };
            let Some(wv) = find_tensor(
                &format!("{p}wv"),
                Dtype::Q4_0_4x8,
                kvd,
                d,
                q4_4x8_bytes(kvd as u64, d as u64),
            ) else {
                return false;
            };
            let Some(wo) = find_tensor(
                &format!("{p}wo"),
                Dtype::Q4_0_4x8,
                d,
                d,
                q4_4x8_bytes(d as u64, d as u64),
            ) else {
                return false;
            };

            let (q_norm, k_norm) = if has_qk_norm {
                let Some(qn) = find_tensor(
                    &format!("{p}q_norm"),
                    Dtype::F32,
                    hd,
                    1,
                    f32_bytes(hd as u64),
                ) else {
                    return false;
                };
                let Some(kn) = find_tensor(
                    &format!("{p}k_norm"),
                    Dtype::F32,
                    hd,
                    1,
                    f32_bytes(hd as u64),
                ) else {
                    return false;
                };
                (Some(qn), Some(kn))
            } else {
                (None, None)
            };

            let Some(norm2) =
                find_tensor(&format!("{p}norm2"), Dtype::F32, d, 1, f32_bytes(d as u64))
            else {
                return false;
            };
            let Some(w_gate) = find_tensor(
                &format!("{p}w_gate"),
                Dtype::Q4_0_4x8,
                f,
                d,
                q4_4x8_bytes(f as u64, d as u64),
            ) else {
                return false;
            };
            let Some(w_up) = find_tensor(
                &format!("{p}w_up"),
                Dtype::Q4_0_4x8,
                f,
                d,
                q4_4x8_bytes(f as u64, d as u64),
            ) else {
                return false;
            };
            let Some(w_down) = find_tensor(
                &format!("{p}w_down"),
                Dtype::Q4_0_4x8,
                d,
                f,
                q4_4x8_bytes(d as u64, f as u64),
            ) else {
                return false;
            };

            layers.push(LayerOffsets {
                canon,
                norm1,
                wq,
                wk,
                wv,
                wo,
                q_norm,
                k_norm,
                norm2,
                w_gate,
                w_up,
                w_down,
            });
        }
        self.layers = layers;

        // Precompute interleaved RoPE cos/sin tables: [max_ctx, head_dim / 2]
        let half_hd = (hd / 2) as usize;
        let max_ctx = hdr.max_ctx as usize;
        self.rope_cos = vec![0.0f32; max_ctx * half_hd];
        self.rope_sin = vec![0.0f32; max_ctx * half_hd];
        let mut inv_freq = vec![0.0f64; half_hd];
        for (i, slot) in inv_freq.iter_mut().enumerate() {
            *slot = 1.0 / (hdr.rope_theta as f64).powf((2 * i) as f64 / (hd as f64));
        }
        for pos in 0..max_ctx {
            let row_off = pos * half_hd;
            for i in 0..half_hd {
                let angle = (pos as f64) * inv_freq[i];
                self.rope_cos[row_off + i] = angle.cos() as f32;
                self.rope_sin[row_off + i] = angle.sin() as f32;
            }
        }

        self.header = hdr;
        self.valid = true;
        true
    }

    #[inline]
    pub fn is_valid(&self) -> bool {
        self.valid
    }
    #[inline]
    pub fn header(&self) -> &SblmHeader {
        &self.header
    }
    #[inline]
    pub fn tokenizer(&self) -> &Tokenizer {
        &self.tokenizer
    }
    #[inline]
    pub fn has_qk_norm(&self) -> bool {
        (self.header.flags & FLAG_HAS_QK_NORM) != 0
    }
    #[inline]
    pub fn has_canon_conv(&self) -> bool {
        (self.header.flags & FLAG_HAS_CANON_CONV) != 0
    }
    #[inline]
    pub fn has_ngram(&self) -> bool {
        (self.header.flags & FLAG_HAS_NGRAM) != 0
    }
    #[inline]
    pub fn ngram_is_q4(&self) -> bool {
        (self.header.flags & FLAG_NGRAM_Q4) != 0
    }
    #[inline]
    pub fn has_boundary_head(&self) -> bool {
        (self.header.flags & FLAG_HAS_BOUNDARY_HEAD) != 0
    }

    #[inline]
    fn base_slice(&self) -> &[u8] {
        self.backing.as_ref().expect("Model not loaded").as_slice()
    }

    #[inline]
    fn base_ptr(&self) -> *const u8 {
        self.base_slice().as_ptr()
    }

    #[inline]
    pub(crate) fn tok_emb_ptr(&self) -> *const BlockQ8_0 {
        debug_assert!(self.tok_emb_off < self.base_slice().len());
        // SAFETY: `parse_mapped` verified `tok_emb_off` + full `[vocab_size, d_model]` Q8_0 tensor
        // lies in bounds of `self.backing`; `BlockQ8_0` has alignment 1.
        unsafe { self.base_ptr().add(self.tok_emb_off) as *const BlockQ8_0 }
    }

    #[inline]
    pub(crate) fn final_norm_ptr(&self) -> *const f32 {
        debug_assert!(self.final_norm_off < self.base_slice().len());
        // SAFETY: `parse_mapped` verified `final_norm_off` is 4-byte aligned and `[d_model] f32`
        // lies in bounds of `self.backing`.
        unsafe { self.base_ptr().add(self.final_norm_off) as *const f32 }
    }

    #[inline]
    pub(crate) fn layer(&self, idx: usize) -> &LayerOffsets {
        &self.layers[idx]
    }

    #[inline]
    pub(crate) fn f32_ptr(&self, byte_off: usize) -> *const f32 {
        debug_assert!(byte_off < self.base_slice().len() && (byte_off & 3) == 0);
        // SAFETY: `parse_mapped` validated every stored `f32` tensor offset for alignment and bounds.
        unsafe { self.base_ptr().add(byte_off) as *const f32 }
    }

    #[inline]
    pub(crate) fn q4_4x8_ptr(&self, byte_off: usize) -> *const BlockQ4_0_4x8 {
        debug_assert!(byte_off < self.base_slice().len());
        // SAFETY: `parse_mapped` validated every Q4_0_4x8 tensor offset and size; `BlockQ4_0_4x8` has alignment 1.
        unsafe { self.base_ptr().add(byte_off) as *const BlockQ4_0_4x8 }
    }

    #[inline]
    pub(crate) fn ngram_table_q4_ptr(&self) -> *const BlockQ4_0 {
        let off = self.ngram_table_off.expect("no ngram table");
        debug_assert!(off < self.base_slice().len());
        // SAFETY: `parse_mapped` validated `ngram_table_off` for Q4_0 buckets within `self.backing`.
        unsafe { self.base_ptr().add(off) as *const BlockQ4_0 }
    }

    #[inline]
    pub(crate) fn ngram_table_q8_ptr(&self) -> *const BlockQ8_0 {
        let off = self.ngram_table_off.expect("no ngram table");
        debug_assert!(off < self.base_slice().len());
        // SAFETY: `parse_mapped` validated `ngram_table_off` for Q8_0 buckets within `self.backing`.
        unsafe { self.base_ptr().add(off) as *const BlockQ8_0 }
    }

    #[inline]
    pub(crate) fn ngram_proj_ptr(&self) -> *const f32 {
        let off = self.ngram_proj_off.expect("no ngram proj");
        self.f32_ptr(off)
    }

    #[inline]
    pub(crate) fn ngram_norm_ptr(&self) -> *const f32 {
        let off = self.ngram_norm_off.expect("no ngram norm");
        self.f32_ptr(off)
    }

    #[inline]
    pub fn ngram_gate(&self) -> f32 {
        self.ngram_gate
    }

    #[inline]
    pub fn rope_cos(&self, pos: usize) -> &[f32] {
        let half_hd = (self.header.head_dim / 2) as usize;
        let off = pos * half_hd;
        &self.rope_cos[off..off + half_hd]
    }

    #[inline]
    pub fn rope_sin(&self, pos: usize) -> &[f32] {
        let half_hd = (self.header.head_dim / 2) as usize;
        let off = pos * half_hd;
        &self.rope_sin[off..off + half_hd]
    }
}
