//! `.sblm` v1 binary format definitions, quantization blocks, and portable IEEE-754 FP16 conversion.
//! Exact binary layout match to `engines/sebtype-lm/rt/sblm_format.h` and `tools/sebtype-lm/export_sblm.py`.
//! Apache-2.0, SebType.

pub const SBLM_MAGIC: [u8; 4] = *b"SBLM";
pub const SBLM_VERSION: u32 = 1;
pub const QUANT_GROUP: usize = 32;

// Header flags (must match tools/sebtype-lm/export_sblm.py)
pub const FLAG_HAS_QK_NORM: u32 = 1 << 0;
pub const FLAG_HAS_CANON_CONV: u32 = 1 << 1;
pub const FLAG_HAS_NGRAM: u32 = 1 << 2;
pub const FLAG_HAS_BOUNDARY_HEAD: u32 = 1 << 3;
pub const FLAG_TOKENIZER_BPE: u32 = 1 << 4;
pub const FLAG_ADD_DUMMY_PREFIX: u32 = 1 << 5;
pub const FLAG_LINEAR_Q4_4X8: u32 = 1 << 6;
pub const FLAG_NGRAM_Q4: u32 = 1 << 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Dtype {
    F32 = 0,
    F16 = 1,
    Q8_0 = 2,
    Q4_0 = 3,
    Q4_0_4x8 = 4,
}

impl Dtype {
    #[inline]
    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::F32),
            1 => Some(Self::F16),
            2 => Some(Self::Q8_0),
            3 => Some(Self::Q4_0),
            4 => Some(Self::Q4_0_4x8),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PieceType {
    Normal = 1,
    Unknown = 2,
    Control = 3,
    UserDefined = 4,
    Unused = 5,
    Byte = 6,
}

impl PieceType {
    #[inline]
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Normal,
            2 => Self::Unknown,
            3 => Self::Control,
            4 => Self::UserDefined,
            5 => Self::Unused,
            6 => Self::Byte,
            _ => Self::Unknown,
        }
    }
}

pub const SBLM_HEADER_SIZE: usize = 128;
pub const SBLM_VOCAB_ENTRY_SIZE: usize = 12;
pub const SBLM_TENSOR_DESC_SIZE: usize = 64;

#[derive(Debug, Clone, Copy, Default)]
pub struct SblmHeader {
    pub magic: [u8; 4],
    pub version: u32,
    pub flags: u32,
    pub vocab_size: u32,
    pub n_layers: u32,
    pub d_model: u32,
    pub ffn_dim: u32,
    pub n_heads: u32,
    pub n_kv_heads: u32,
    pub head_dim: u32,
    pub max_ctx: u32,
    pub rope_theta: f32,
    pub rms_norm_eps: f32,
    pub ngram_buckets: u32,
    pub ngram_dim: u32,
    pub conv_kernel: u32,
    pub bos_id: i32,
    pub eos_id: i32,
    pub unk_id: i32,
    pub tok_t_id: i32,
    pub tok_s_id: i32,
    pub tok_e_id: i32,
    pub tok_b_id: i32,
    pub n_tensors: u32,
    pub vocab_offset: u64,
    pub vocab_bytes: u64,
    pub tensors_offset: u64,
    pub data_offset: u64,
}

impl SblmHeader {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < SBLM_HEADER_SIZE {
            return None;
        }
        let u32_at = |off: usize| -> u32 {
            u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
        };
        let i32_at = |off: usize| -> i32 {
            i32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
        };
        let f32_at = |off: usize| -> f32 {
            f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
        };
        let u64_at = |off: usize| -> u64 {
            u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap())
        };
        Some(Self {
            magic: bytes[0..4].try_into().unwrap(),
            version: u32_at(4),
            flags: u32_at(8),
            vocab_size: u32_at(12),
            n_layers: u32_at(16),
            d_model: u32_at(20),
            ffn_dim: u32_at(24),
            n_heads: u32_at(28),
            n_kv_heads: u32_at(32),
            head_dim: u32_at(36),
            max_ctx: u32_at(40),
            rope_theta: f32_at(44),
            rms_norm_eps: f32_at(48),
            ngram_buckets: u32_at(52),
            ngram_dim: u32_at(56),
            conv_kernel: u32_at(60),
            bos_id: i32_at(64),
            eos_id: i32_at(68),
            unk_id: i32_at(72),
            tok_t_id: i32_at(76),
            tok_s_id: i32_at(80),
            tok_e_id: i32_at(84),
            tok_b_id: i32_at(88),
            n_tensors: u32_at(92),
            vocab_offset: u64_at(96),
            vocab_bytes: u64_at(104),
            tensors_offset: u64_at(112),
            data_offset: u64_at(120),
        })
    }

    pub fn to_bytes(&self) -> [u8; SBLM_HEADER_SIZE] {
        let mut out = [0u8; SBLM_HEADER_SIZE];
        out[0..4].copy_from_slice(&self.magic);
        out[4..8].copy_from_slice(&self.version.to_le_bytes());
        out[8..12].copy_from_slice(&self.flags.to_le_bytes());
        out[12..16].copy_from_slice(&self.vocab_size.to_le_bytes());
        out[16..20].copy_from_slice(&self.n_layers.to_le_bytes());
        out[20..24].copy_from_slice(&self.d_model.to_le_bytes());
        out[24..28].copy_from_slice(&self.ffn_dim.to_le_bytes());
        out[28..32].copy_from_slice(&self.n_heads.to_le_bytes());
        out[32..36].copy_from_slice(&self.n_kv_heads.to_le_bytes());
        out[36..40].copy_from_slice(&self.head_dim.to_le_bytes());
        out[40..44].copy_from_slice(&self.max_ctx.to_le_bytes());
        out[44..48].copy_from_slice(&self.rope_theta.to_le_bytes());
        out[48..52].copy_from_slice(&self.rms_norm_eps.to_le_bytes());
        out[52..56].copy_from_slice(&self.ngram_buckets.to_le_bytes());
        out[56..60].copy_from_slice(&self.ngram_dim.to_le_bytes());
        out[60..64].copy_from_slice(&self.conv_kernel.to_le_bytes());
        out[64..68].copy_from_slice(&self.bos_id.to_le_bytes());
        out[68..72].copy_from_slice(&self.eos_id.to_le_bytes());
        out[72..76].copy_from_slice(&self.unk_id.to_le_bytes());
        out[76..80].copy_from_slice(&self.tok_t_id.to_le_bytes());
        out[80..84].copy_from_slice(&self.tok_s_id.to_le_bytes());
        out[84..88].copy_from_slice(&self.tok_e_id.to_le_bytes());
        out[88..92].copy_from_slice(&self.tok_b_id.to_le_bytes());
        out[92..96].copy_from_slice(&self.n_tensors.to_le_bytes());
        out[96..104].copy_from_slice(&self.vocab_offset.to_le_bytes());
        out[104..112].copy_from_slice(&self.vocab_bytes.to_le_bytes());
        out[112..120].copy_from_slice(&self.tensors_offset.to_le_bytes());
        out[120..128].copy_from_slice(&self.data_offset.to_le_bytes());
        out
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SblmVocabEntry {
    pub str_offset: u32,
    pub str_len: u16,
    pub piece_type: u8,
    pub reserved: u8,
    pub score: f32,
}

impl SblmVocabEntry {
    #[inline]
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < SBLM_VOCAB_ENTRY_SIZE {
            return None;
        }
        Some(Self {
            str_offset: u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
            str_len: u16::from_le_bytes(bytes[4..6].try_into().unwrap()),
            piece_type: bytes[6],
            reserved: bytes[7],
            score: f32::from_le_bytes(bytes[8..12].try_into().unwrap()),
        })
    }

    pub fn to_bytes(&self) -> [u8; SBLM_VOCAB_ENTRY_SIZE] {
        let mut out = [0u8; SBLM_VOCAB_ENTRY_SIZE];
        out[0..4].copy_from_slice(&self.str_offset.to_le_bytes());
        out[4..6].copy_from_slice(&self.str_len.to_le_bytes());
        out[6] = self.piece_type;
        out[7] = self.reserved;
        out[8..12].copy_from_slice(&self.score.to_le_bytes());
        out
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SblmTensorDesc {
    pub name: [u8; 32],
    pub dtype: u32,
    pub n_dims: u32,
    pub dims: [u32; 2],
    pub offset: u64,
    pub n_bytes: u64,
}

impl Default for SblmTensorDesc {
    fn default() -> Self {
        Self {
            name: [0u8; 32],
            dtype: 0,
            n_dims: 0,
            dims: [0, 0],
            offset: 0,
            n_bytes: 0,
        }
    }
}

impl SblmTensorDesc {
    #[inline]
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < SBLM_TENSOR_DESC_SIZE {
            return None;
        }
        let mut name = [0u8; 32];
        name.copy_from_slice(&bytes[0..32]);
        name[31] = 0;
        Some(Self {
            name,
            dtype: u32::from_le_bytes(bytes[32..36].try_into().unwrap()),
            n_dims: u32::from_le_bytes(bytes[36..40].try_into().unwrap()),
            dims: [
                u32::from_le_bytes(bytes[40..44].try_into().unwrap()),
                u32::from_le_bytes(bytes[44..48].try_into().unwrap()),
            ],
            offset: u64::from_le_bytes(bytes[48..56].try_into().unwrap()),
            n_bytes: u64::from_le_bytes(bytes[56..64].try_into().unwrap()),
        })
    }

    pub fn name_str(&self) -> &str {
        let end = self.name.iter().position(|&b| b == 0).unwrap_or(self.name.len());
        std::str::from_utf8(&self.name[..end]).unwrap_or("")
    }

    pub fn to_bytes(&self) -> [u8; SBLM_TENSOR_DESC_SIZE] {
        let mut out = [0u8; SBLM_TENSOR_DESC_SIZE];
        out[0..32].copy_from_slice(&self.name);
        out[32..36].copy_from_slice(&self.dtype.to_le_bytes());
        out[36..40].copy_from_slice(&self.n_dims.to_le_bytes());
        out[40..44].copy_from_slice(&self.dims[0].to_le_bytes());
        out[44..48].copy_from_slice(&self.dims[1].to_le_bytes());
        out[48..56].copy_from_slice(&self.offset.to_le_bytes());
        out[56..64].copy_from_slice(&self.n_bytes.to_le_bytes());
        out
    }
}

/// Quantized weight block Q8_0 (34 bytes, alignment 1 — zero-copy safe from any byte offset).
#[derive(Clone, Copy)]
#[repr(C)]
pub struct BlockQ8_0 {
    pub d: [u8; 2], // IEEE-754 binary16 scale (little-endian)
    pub qs: [i8; QUANT_GROUP],
}

impl BlockQ8_0 {
    #[inline]
    pub fn scale_bits(&self) -> u16 {
        u16::from_le_bytes(self.d)
    }
}

/// Quantized weight block Q4_0 (18 bytes, alignment 1 — zero-copy safe from any byte offset).
#[derive(Clone, Copy)]
#[repr(C)]
pub struct BlockQ4_0 {
    pub d: [u8; 2], // IEEE-754 binary16 scale (little-endian)
    pub qs: [u8; QUANT_GROUP / 2], // split-16: lo = q[0..15]+8, hi = q[16..31]+8
}

impl BlockQ4_0 {
    #[inline]
    pub fn scale_bits(&self) -> u16 {
        u16::from_le_bytes(self.d)
    }
}

/// Quantized 4-row-interleaved Q4_0 weight block (72 bytes, alignment 1).
#[derive(Clone, Copy)]
#[repr(C)]
pub struct BlockQ4_0_4x8 {
    pub d: [[u8; 2]; 4],                // IEEE-754 binary16 scales for rows 0..3
    pub qs: [[u8; QUANT_GROUP / 2]; 4], // split-16 packed nibbles for rows 0..3
}

impl BlockQ4_0_4x8 {
    #[inline]
    pub fn scale_bits(&self, row: usize) -> u16 {
        u16::from_le_bytes(self.d[row])
    }
}

/// Runtime quantized activation block (32-byte aligned for AVX2 / NEON loads).
/// Stores `neg8_sum = -8 * sum(qs[0..31])` so AVX2 Q4_0 can use unsigned*signed maddubs directly.
#[derive(Clone, Copy)]
#[repr(C, align(32))]
pub struct ActQ8 {
    pub qs: [i8; QUANT_GROUP],
    pub d: f32,
    pub neg8_sum: i32,
    pub _pad: [u32; 6],
}

impl Default for ActQ8 {
    fn default() -> Self {
        Self {
            qs: [0; QUANT_GROUP],
            d: 0.0,
            neg8_sum: 0,
            _pad: [0; 6],
        }
    }
}

const _: () = {
    assert!(std::mem::size_of::<BlockQ8_0>() == 34);
    assert!(std::mem::align_of::<BlockQ8_0>() == 1);
    assert!(std::mem::size_of::<BlockQ4_0>() == 18);
    assert!(std::mem::align_of::<BlockQ4_0>() == 1);
    assert!(std::mem::size_of::<BlockQ4_0_4x8>() == 72);
    assert!(std::mem::align_of::<BlockQ4_0_4x8>() == 1);
    assert!(std::mem::size_of::<ActQ8>() == 64);
    assert!(std::mem::align_of::<ActQ8>() == 32);
};

/// Portable IEEE-754 binary16 -> binary32 conversion (zero UB, bit-exact match to `sblm_format.h`).
#[inline]
pub fn fp16_to_f32_scalar(h: u16) -> f32 {
    let sign = ((h & 0x8000) as u32) << 16;
    let exp = ((h >> 10) & 0x1F) as u32;
    let mant = (h & 0x03FF) as u32;
    let bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut m = mant;
            let mut e: i32 = -14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            sign | (((e + 127) as u32) << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | 0x7F80_0000 | (mant << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (mant << 13)
    };
    f32::from_bits(bits)
}

/// Portable IEEE-754 binary32 -> binary16 conversion with round-to-nearest-even (matches hardware F16C/NEON).
#[inline]
pub fn f32_to_fp16_scalar(f: f32) -> u16 {
    let bits = f.to_bits();
    let sign = (bits >> 16) & 0x8000;
    let exp = (((bits >> 23) & 0xFF) as i32) - 127 + 15;
    let mant = bits & 0x007F_FFFF;
    if exp <= 0 {
        if exp < -10 {
            return sign as u16;
        }
        let sig = mant | 0x0080_0000;
        let shift = (14 - exp) as u32; // in [14, 24]
        let mut m = sig >> shift;
        let mask = (1u32 << shift) - 1;
        let rem = sig & mask;
        let half = 1u32 << (shift - 1);
        if rem > half || (rem == half && (m & 1) != 0) {
            m += 1;
        }
        return (sign | m) as u16;
    }
    if exp >= 31 {
        if ((bits >> 23) & 0xFF) == 0xFF && mant != 0 {
            return (sign | 0x7E00 | (mant >> 13)) as u16; // NaN
        }
        return (sign | 0x7C00) as u16; // Inf
    }
    let mut out = sign | ((exp as u32) << 10) | (mant >> 13);
    let rem = mant & 0x1FFF;
    if rem > 0x1000 || (rem == 0x1000 && (out & 1) != 0) {
        out += 1;
    }
    out as u16
}
