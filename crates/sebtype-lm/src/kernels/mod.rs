//! SIMD kernel dispatch interface (`KernelOps`), scalar reference, AVX2+FMA+F16C, and ARM64 NEON/dotprod.
//! Exact match to `engines/sebtype-lm/rt/sblm_kernels.h`. Apache-2.0, SebType.

pub mod scalar;

#[cfg(target_arch = "x86_64")]
pub mod avx2;

#[cfg(target_arch = "aarch64")]
pub mod neon;

use std::sync::OnceLock;

use crate::format::{ActQ8, BlockQ4_0, BlockQ4_0_4x8, BlockQ8_0};

#[derive(Clone, Copy)]
pub struct KernelOps {
    pub name: &'static str,

    /// Quantize one float32 activation row `[cols]` (`cols % 32 == 0`) into `nb = cols / 32` `ActQ8` blocks.
    pub quantize_row_q8: unsafe fn(x: *const f32, out: *mut ActQ8, cols: usize),

    /// GEMM / GEMV over row groups `[g_begin, g_end)` of a `Q4_0_4x8` matrix:
    /// `y[m * total_rows + r] = dot(W[r], X[m])` for `r in [4*g_begin, 4*g_end)`, `m in [0, m_count)`.
    pub gemm_q4_0_4x8: unsafe fn(
        w: *const BlockQ4_0_4x8,
        x: *const ActQ8,
        y: *mut f32,
        g_begin: usize,
        g_end: usize,
        total_rows: usize,
        nb: usize,
        m_count: usize,
    ),

    /// GEMM / GEMV over rows `[r_begin, r_end)` of a row-major `Q8_0` matrix:
    /// `y[m * total_rows + r] = dot(W[r], X[m])` for `r in [r_begin, r_end)`, `m in [0, m_count)`.
    pub gemm_q8_0: unsafe fn(
        w: *const BlockQ8_0,
        x: *const ActQ8,
        y: *mut f32,
        r_begin: usize,
        r_end: usize,
        total_rows: usize,
        nb: usize,
        m_count: usize,
    ),

    /// Dequantize one `Q8_0` row (`nb` blocks) to float32 `[nb * 32]`.
    pub dequant_q8_0_row: unsafe fn(w: *const BlockQ8_0, out: *mut f32, nb: usize),

    /// Dequantize one `Q4_0` row (`nb` blocks) to float32 `[nb * 32]`.
    pub dequant_q4_0_row: unsafe fn(w: *const BlockQ4_0, out: *mut f32, nb: usize),

    /// RMSNorm: `out[i] = x[i] * weight[i] / sqrt(mean(x^2) + eps)`.
    pub rms_norm: unsafe fn(x: *const f32, weight: *const f32, out: *mut f32, n: usize, eps: f32),

    /// Attention dot product: `dot(f32, f16)`.
    pub dot_f32_f16: unsafe fn(a: *const f32, b: *const u16, n: usize) -> f32,

    /// Attention accumulation: `out[i] += scale * f16(v[i])`.
    pub axpy_f32_f16: unsafe fn(out: *mut f32, v: *const u16, scale: f32, n: usize),

    /// Vectorized FP32 -> FP16 (KV cache).
    pub f32_to_fp16: unsafe fn(src: *const f32, dst: *mut u16, n: usize),

    /// Power-of-2 scaled FP32 -> FP16 (Canon cache).
    pub f32_to_scaled_fp16: unsafe fn(src: *const f32, dst: *mut u16, n: usize) -> f32,

    /// Scaled-FP16 Canon causal depthwise Conv1d(k=4): `xm += w3*xm + w2*(x1*s1) + w1*(x2*s2) + w0*(x3*s3)`.
    #[allow(clippy::too_many_arguments)]
    pub canon_conv_add: unsafe fn(
        xm: *mut f32,
        x1: *const u16,
        s1: f32,
        x2: *const u16,
        s2: f32,
        x3: *const u16,
        s3: f32,
        w0: *const f32,
        w1: *const f32,
        w2: *const f32,
        w3: *const f32,
        n: usize,
    ),

    /// Dense FP32 matrix-vector multiply: `y[r] = dot(w[r*cols..(r+1)*cols], x[0..cols])`.
    pub matvec_f32: unsafe fn(w: *const f32, x: *const f32, y: *mut f32, rows: usize, cols: usize),
}

/// Always available portable scalar reference kernels.
pub fn scalar_kernels() -> &'static KernelOps {
    scalar::scalar_kernels()
}

/// Returns the fastest kernel table supported by the current CPU (cached via runtime dispatch).
pub fn detect_kernels() -> &'static KernelOps {
    static SELECTED: OnceLock<&'static KernelOps> = OnceLock::new();
    *SELECTED.get_or_init(|| {
        #[cfg(target_arch = "x86_64")]
        {
            if is_x86_feature_detected!("avx2")
                && is_x86_feature_detected!("fma")
                && is_x86_feature_detected!("f16c")
            {
                return avx2::avx2_kernels();
            }
            scalar::scalar_kernels()
        }
        #[cfg(target_arch = "aarch64")]
        {
            if std::arch::is_aarch64_feature_detected!("dotprod") {
                return neon::neon_dotprod_kernels();
            }
            neon::neon_kernels()
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            scalar::scalar_kernels()
        }
    })
}

/// Exact power-of-two scale computation matching `std::frexp` + `std::ldexp` for `max_abs > 32768.0`.
#[inline]
pub(crate) fn canon_pow2_scale(max_abs: f32) -> (f32, f32) {
    const THRESHOLD: f32 = 32768.0;
    let ratio = max_abs / THRESHOLD;
    // `ratio` is finite and > 1.0, so it is a normal positive f32.
    // `frexp(ratio)` has exponent `exp = biased_exp - 126`.
    let biased_exp = ((ratio.to_bits() >> 23) & 0xFF) as i32;
    let exp = biased_exp - 126;
    let scale = f32::from_bits(((127 + exp) as u32) << 23);
    let inv_scale = f32::from_bits(((127 - exp) as u32) << 23);
    (scale, inv_scale)
}
