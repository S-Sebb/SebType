//! SIMD kernel dispatch interface (`KernelOps`), portable scalar reference, x86-64 AVX2+FMA+F16C,
//! and ARM64 NEON / dotprod implementations.
//!
//! `KernelOps` fields are crate-private so external callers cannot forge function pointers or
//! bypass runtime CPU feature detection (`detect_kernels()` / `scalar_kernels()`).
//! Apache-2.0, SebType.

pub(crate) mod scalar;

#[cfg(target_arch = "x86_64")]
pub(crate) mod avx2;

#[cfg(target_arch = "aarch64")]
pub(crate) mod neon;

use std::sync::OnceLock;

use crate::format::{ActQ8, BlockQ4_0, BlockQ4_0_4x8, BlockQ8_0, QUANT_GROUP};

pub(crate) type CanonConvAddFn = unsafe fn(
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
);

#[derive(Clone, Copy)]
pub struct KernelOps {
    pub(crate) name: &'static str,

    pub(crate) quantize_row_q8: unsafe fn(x: *const f32, out: *mut ActQ8, cols: usize),
    pub(crate) gemm_q4_0_4x8: unsafe fn(
        w: *const BlockQ4_0_4x8,
        x: *const ActQ8,
        y: *mut f32,
        g_begin: usize,
        g_end: usize,
        total_rows: usize,
        nb: usize,
        m_count: usize,
    ),
    pub(crate) gemm_q8_0: unsafe fn(
        w: *const BlockQ8_0,
        x: *const ActQ8,
        y: *mut f32,
        r_begin: usize,
        r_end: usize,
        total_rows: usize,
        nb: usize,
        m_count: usize,
    ),
    pub(crate) dequant_q8_0_row: unsafe fn(w: *const BlockQ8_0, out: *mut f32, nb: usize),
    pub(crate) dequant_q4_0_row: unsafe fn(w: *const BlockQ4_0, out: *mut f32, nb: usize),
    pub(crate) rms_norm:
        unsafe fn(x: *const f32, weight: *const f32, out: *mut f32, n: usize, eps: f32),
    pub(crate) dot_f32_f16: unsafe fn(a: *const f32, b: *const u16, n: usize) -> f32,
    pub(crate) axpy_f32_f16: unsafe fn(out: *mut f32, v: *const u16, scale: f32, n: usize),
    pub(crate) f32_to_fp16: unsafe fn(src: *const f32, dst: *mut u16, n: usize),
    pub(crate) f32_to_scaled_fp16: unsafe fn(src: *const f32, dst: *mut u16, n: usize) -> f32,
    pub(crate) canon_conv_add: CanonConvAddFn,
    pub(crate) matvec_f32:
        unsafe fn(w: *const f32, x: *const f32, y: *mut f32, rows: usize, cols: usize),
    pub(crate) swiglu_f32: unsafe fn(gate: *const f32, up: *const f32, out: *mut f32, n: usize),
    pub(crate) softmax_inplace: unsafe fn(scores: *mut f32, n: usize, max_score: f32),
    pub(crate) log_norm_f32:
        unsafe fn(logits: *const f32, n: usize, skip_idx: usize, cutoff_delta: f32) -> f32,
}

impl KernelOps {
    #[inline]
    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn quantize_row_q8(&self, x: &[f32], out: &mut [ActQ8]) {
        assert_eq!(x.len() % QUANT_GROUP, 0);
        let nb = x.len() / QUANT_GROUP;
        assert!(out.len() >= nb);
        // SAFETY: `x` has `nb * QUANT_GROUP` floats, `out` has at least `nb` slots, and `self` was
        // constructed via `detect_kernels()` / `scalar_kernels()` for the current CPU features.
        unsafe { (self.quantize_row_q8)(x.as_ptr(), out.as_mut_ptr(), x.len()) };
    }

    #[allow(clippy::too_many_arguments)]
    pub fn gemm_q4_0_4x8(
        &self,
        w: &[BlockQ4_0_4x8],
        x: &[ActQ8],
        y: &mut [f32],
        g_begin: usize,
        g_end: usize,
        total_rows: usize,
        nb: usize,
        m_count: usize,
    ) {
        assert!(g_begin <= g_end);
        assert!(g_end.checked_mul(4).is_some_and(|rows| rows <= total_rows));
        assert!(g_end.checked_mul(nb).is_some_and(|n| w.len() >= n));
        assert!(m_count.checked_mul(nb).is_some_and(|n| x.len() >= n));
        assert!(m_count
            .checked_mul(total_rows)
            .is_some_and(|n| y.len() >= n));
        // SAFETY: Slice lengths satisfy all `w`, `x`, and `y` bounds asserted above, and `self`
        // matches the detected CPU feature set.
        unsafe {
            (self.gemm_q4_0_4x8)(
                w.as_ptr(),
                x.as_ptr(),
                y.as_mut_ptr(),
                g_begin,
                g_end,
                total_rows,
                nb,
                m_count,
            )
        };
    }

    #[allow(clippy::too_many_arguments)]
    pub fn gemm_q8_0(
        &self,
        w: &[BlockQ8_0],
        x: &[ActQ8],
        y: &mut [f32],
        r_begin: usize,
        r_end: usize,
        total_rows: usize,
        nb: usize,
        m_count: usize,
    ) {
        assert!(r_begin <= r_end && r_end <= total_rows);
        assert!(r_end.checked_mul(nb).is_some_and(|n| w.len() >= n));
        assert!(m_count.checked_mul(nb).is_some_and(|n| x.len() >= n));
        assert!(m_count
            .checked_mul(total_rows)
            .is_some_and(|n| y.len() >= n));
        // SAFETY: Slice lengths satisfy all `w`, `x`, and `y` bounds asserted above, and `self`
        // matches the detected CPU feature set.
        unsafe {
            (self.gemm_q8_0)(
                w.as_ptr(),
                x.as_ptr(),
                y.as_mut_ptr(),
                r_begin,
                r_end,
                total_rows,
                nb,
                m_count,
            )
        };
    }

    pub fn dequant_q8_0_row(&self, w: &[BlockQ8_0], out: &mut [f32]) {
        assert!(w
            .len()
            .checked_mul(QUANT_GROUP)
            .is_some_and(|n| out.len() >= n));
        // SAFETY: `out` has at least `w.len() * QUANT_GROUP` elements and CPU features are verified.
        unsafe { (self.dequant_q8_0_row)(w.as_ptr(), out.as_mut_ptr(), w.len()) };
    }

    pub fn dequant_q4_0_row(&self, w: &[BlockQ4_0], out: &mut [f32]) {
        assert!(w
            .len()
            .checked_mul(QUANT_GROUP)
            .is_some_and(|n| out.len() >= n));
        // SAFETY: `out` has at least `w.len() * QUANT_GROUP` elements and CPU features are verified.
        unsafe { (self.dequant_q4_0_row)(w.as_ptr(), out.as_mut_ptr(), w.len()) };
    }

    pub fn rms_norm(&self, x: &[f32], weight: &[f32], out: &mut [f32], eps: f32) {
        let n = x.len();
        assert!(weight.len() >= n && out.len() >= n);
        // SAFETY: `x`, `weight`, and `out` all have at least `n` elements and CPU features are verified.
        unsafe { (self.rms_norm)(x.as_ptr(), weight.as_ptr(), out.as_mut_ptr(), n, eps) };
    }

    pub fn dot_f32_f16(&self, a: &[f32], b: &[u16]) -> f32 {
        let n = a.len();
        assert!(b.len() >= n);
        // SAFETY: `a` and `b` both have at least `n` elements and CPU features are verified.
        unsafe { (self.dot_f32_f16)(a.as_ptr(), b.as_ptr(), n) }
    }

    pub fn axpy_f32_f16(&self, out: &mut [f32], v: &[u16], scale: f32) {
        let n = out.len();
        assert!(v.len() >= n);
        // SAFETY: `out` and `v` both have at least `n` elements and CPU features are verified.
        unsafe { (self.axpy_f32_f16)(out.as_mut_ptr(), v.as_ptr(), scale, n) };
    }

    pub fn f32_to_fp16(&self, src: &[f32], dst: &mut [u16]) {
        let n = src.len();
        assert!(dst.len() >= n);
        // SAFETY: `src` and `dst` both have at least `n` elements and CPU features are verified.
        unsafe { (self.f32_to_fp16)(src.as_ptr(), dst.as_mut_ptr(), n) };
    }

    pub fn f32_to_scaled_fp16(&self, src: &[f32], dst: &mut [u16]) -> f32 {
        let n = src.len();
        assert!(dst.len() >= n);
        // SAFETY: `src` and `dst` both have at least `n` elements and CPU features are verified.
        unsafe { (self.f32_to_scaled_fp16)(src.as_ptr(), dst.as_mut_ptr(), n) }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn canon_conv_add(
        &self,
        xm: &mut [f32],
        x1: Option<(&[u16], f32)>,
        x2: Option<(&[u16], f32)>,
        x3: Option<(&[u16], f32)>,
        w0: &[f32],
        w1: &[f32],
        w2: &[f32],
        w3: &[f32],
    ) {
        let n = xm.len();
        assert!(w0.len() >= n && w1.len() >= n && w2.len() >= n && w3.len() >= n);
        let (p1, s1) = match x1 {
            Some((s, sc)) => {
                assert!(s.len() >= n);
                (s.as_ptr(), sc)
            }
            None => (std::ptr::null(), 1.0),
        };
        let (p2, s2) = match x2 {
            Some((s, sc)) => {
                assert!(s.len() >= n);
                (s.as_ptr(), sc)
            }
            None => (std::ptr::null(), 1.0),
        };
        let (p3, s3) = match x3 {
            Some((s, sc)) => {
                assert!(s.len() >= n);
                (s.as_ptr(), sc)
            }
            None => (std::ptr::null(), 1.0),
        };
        // SAFETY: `xm`, `w0..w3`, and every non-null history tap (`p1..p3`) have at least `n`
        // elements, and `self` matches the detected CPU feature set.
        unsafe {
            (self.canon_conv_add)(
                xm.as_mut_ptr(),
                p1,
                s1,
                p2,
                s2,
                p3,
                s3,
                w0.as_ptr(),
                w1.as_ptr(),
                w2.as_ptr(),
                w3.as_ptr(),
                n,
            )
        };
    }

    pub fn matvec_f32(&self, w: &[f32], x: &[f32], y: &mut [f32]) {
        let rows = y.len();
        let cols = x.len();
        assert!(rows.checked_mul(cols).is_some_and(|n| w.len() >= n));
        // SAFETY: `w` has at least `rows * cols` floats, `x` has `cols`, and `y` has `rows`.
        unsafe { (self.matvec_f32)(w.as_ptr(), x.as_ptr(), y.as_mut_ptr(), rows, cols) };
    }

    pub fn swiglu_f32(&self, gate: &[f32], up: &[f32], out: &mut [f32]) {
        let n = gate.len();
        assert!(up.len() >= n && out.len() >= n);
        // SAFETY: `gate`, `up`, and `out` all have at least `n` elements and CPU features are verified.
        unsafe { (self.swiglu_f32)(gate.as_ptr(), up.as_ptr(), out.as_mut_ptr(), n) };
    }

    pub fn softmax_inplace(&self, scores: &mut [f32], max_score: f32) {
        // SAFETY: `scores` has `scores.len()` valid elements and CPU features are verified.
        unsafe { (self.softmax_inplace)(scores.as_mut_ptr(), scores.len(), max_score) };
    }

    pub fn log_norm_f32(&self, logits: &[f32], skip_idx: usize, cutoff_delta: f32) -> f32 {
        // SAFETY: `logits` has `logits.len()` valid elements and CPU features are verified.
        unsafe { (self.log_norm_f32)(logits.as_ptr(), logits.len(), skip_idx, cutoff_delta) }
    }
}

/// Always available portable scalar reference kernels.
pub fn scalar_kernels() -> &'static KernelOps {
    scalar::scalar_kernels()
}

/// Returns the fastest kernel table supported by the current CPU (cached via runtime dispatch).
pub fn detect_kernels() -> &'static KernelOps {
    static SELECTED: OnceLock<&'static KernelOps> = OnceLock::new();
    SELECTED.get_or_init(|| {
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
    let biased_exp = ((ratio.to_bits() >> 23) & 0xFF) as i32;
    let exp = biased_exp - 126;
    let scale = f32::from_bits(((127 + exp) as u32) << 23);
    let inv_scale = f32::from_bits(((127 - exp) as u32) << 23);
    (scale, inv_scale)
}
