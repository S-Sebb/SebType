//! Portable scalar reference kernels for `sebtype-lm`.
//!
//! # Safety Contract
//! All `unsafe fn` kernels in this module are dispatched exclusively through [`KernelOps`], whose
//! callers (`KernelOps` safe wrappers and `Session::eval_batch`) guarantee valid input/output
//! pointer ranges matching the documented dimensions. Buffers are non-overlapping except that
//! `rms_norm` explicitly supports in-place execution (`out == x`, used by QK-Norm in
//! `Session::eval_batch`).
//! Apache-2.0, SebType.

use crate::format::{
    f32_to_fp16_scalar, fp16_to_f32_scalar, ActQ8, BlockQ4_0, BlockQ4_0_4x8, BlockQ8_0, QUANT_GROUP,
};
use crate::kernels::{canon_pow2_scale, KernelOps};

const CANON_FP16_THRESHOLD: f32 = 32768.0;

unsafe fn quantize_row_q8_scalar(x: *const f32, out: *mut ActQ8, cols: usize) {
    let nb = cols / QUANT_GROUP;
    for b in 0..nb {
        let xb = std::slice::from_raw_parts(x.add(b * QUANT_GROUP), QUANT_GROUP);
        let mut max_abs = 0.0f32;
        for &v in xb {
            let a = v.abs();
            if a > max_abs {
                max_abs = a;
            }
        }
        let d = max_abs / 127.0;
        let inv_d = if d > 0.0 { 1.0 / d } else { 0.0 };
        let dst = &mut *out.add(b);
        dst.d = d;
        let mut sum: i32 = 0;
        for j in 0..QUANT_GROUP {
            let q = ((xb[j] * inv_d).round_ties_even() as i32).clamp(-127, 127);
            dst.qs[j] = q as i8;
            sum += q;
        }
        dst.neg8_sum = -8 * sum;
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn gemm_q4_0_4x8_scalar(
    w: *const BlockQ4_0_4x8,
    x: *const ActQ8,
    y: *mut f32,
    g_begin: usize,
    g_end: usize,
    total_rows: usize,
    nb: usize,
    m_count: usize,
) {
    for g in g_begin..g_end {
        let tile_row = w.add(g * nb);
        let r_base = g * 4;
        for m in 0..m_count {
            let xm = x.add(m * nb);
            let mut acc = [0.0f32; 4];
            for b in 0..nb {
                let blk = &*tile_row.add(b);
                let xb = &*xm.add(b);
                for r in 0..4 {
                    let mut isum: i32 = 0;
                    for j in 0..16 {
                        let packed = blk.qs[r][j];
                        let w0 = ((packed & 0x0F) as i32) - 8;
                        let w1 = ((packed >> 4) as i32) - 8;
                        isum += w0 * (xb.qs[j] as i32);
                        isum += w1 * (xb.qs[j + 16] as i32);
                    }
                    acc[r] += (isum as f32) * (fp16_to_f32_scalar(blk.scale_bits(r)) * xb.d);
                }
            }
            let ym = y.add(m * total_rows + r_base);
            *ym.add(0) = acc[0];
            *ym.add(1) = acc[1];
            *ym.add(2) = acc[2];
            *ym.add(3) = acc[3];
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn gemm_q8_0_scalar(
    w: *const BlockQ8_0,
    x: *const ActQ8,
    y: *mut f32,
    r_begin: usize,
    r_end: usize,
    total_rows: usize,
    nb: usize,
    m_count: usize,
) {
    for r in r_begin..r_end {
        let w_row = w.add(r * nb);
        for m in 0..m_count {
            let xm = x.add(m * nb);
            let mut acc = 0.0f32;
            for b in 0..nb {
                let wb = &*w_row.add(b);
                let xb = &*xm.add(b);
                let mut isum: i32 = 0;
                for j in 0..QUANT_GROUP {
                    isum += (wb.qs[j] as i32) * (xb.qs[j] as i32);
                }
                acc += (isum as f32) * (fp16_to_f32_scalar(wb.scale_bits()) * xb.d);
            }
            *y.add(m * total_rows + r) = acc;
        }
    }
}

unsafe fn dequant_q8_0_row_scalar(w: *const BlockQ8_0, out: *mut f32, nb: usize) {
    for b in 0..nb {
        let wb = &*w.add(b);
        let d = fp16_to_f32_scalar(wb.scale_bits());
        let dst = out.add(b * QUANT_GROUP);
        for (j, &q) in wb.qs.iter().enumerate() {
            *dst.add(j) = (q as f32) * d;
        }
    }
}

unsafe fn dequant_q4_0_row_scalar(w: *const BlockQ4_0, out: *mut f32, nb: usize) {
    for b in 0..nb {
        let wb = &*w.add(b);
        let d = fp16_to_f32_scalar(wb.scale_bits());
        let dst = out.add(b * QUANT_GROUP);
        for (j, &packed) in wb.qs.iter().enumerate() {
            *dst.add(j) = (((packed & 0x0F) as i32) - 8) as f32 * d;
            *dst.add(j + 16) = (((packed >> 4) as i32) - 8) as f32 * d;
        }
    }
}

unsafe fn rms_norm_scalar(x: *const f32, weight: *const f32, out: *mut f32, n: usize, eps: f32) {
    let mut ss = 0.0f32;
    for i in 0..n {
        let v = *x.add(i);
        ss += v * v;
    }
    let inv_rms = 1.0 / (ss / (n as f32) + eps).sqrt();
    for i in 0..n {
        *out.add(i) = *x.add(i) * inv_rms * *weight.add(i);
    }
}

unsafe fn dot_f32_f16_scalar(a: *const f32, b: *const u16, n: usize) -> f32 {
    let mut sum = 0.0f32;
    for i in 0..n {
        sum += *a.add(i) * fp16_to_f32_scalar(*b.add(i));
    }
    sum
}

unsafe fn axpy_f32_f16_scalar(out: *mut f32, v: *const u16, scale: f32, n: usize) {
    for i in 0..n {
        *out.add(i) += scale * fp16_to_f32_scalar(*v.add(i));
    }
}

unsafe fn f32_to_fp16_row_scalar(src: *const f32, dst: *mut u16, n: usize) {
    for i in 0..n {
        *dst.add(i) = f32_to_fp16_scalar(*src.add(i));
    }
}

unsafe fn f32_to_scaled_fp16_row_scalar(src: *const f32, dst: *mut u16, n: usize) -> f32 {
    let mut max_abs = 0.0f32;
    for i in 0..n {
        let a = (*src.add(i)).abs();
        if a > max_abs {
            max_abs = a;
        }
    }
    if !max_abs.is_finite() || max_abs <= CANON_FP16_THRESHOLD {
        f32_to_fp16_row_scalar(src, dst, n);
        return 1.0;
    }
    let (scale, inv_scale) = canon_pow2_scale(max_abs);
    for i in 0..n {
        *dst.add(i) = f32_to_fp16_scalar(*src.add(i) * inv_scale);
    }
    scale
}

#[allow(clippy::too_many_arguments)]
unsafe fn canon_conv_add_scalar(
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
) {
    for d in 0..n {
        let mut y = *w3.add(d) * *xm.add(d);
        if !x1.is_null() {
            y += *w2.add(d) * (fp16_to_f32_scalar(*x1.add(d)) * s1);
        }
        if !x2.is_null() {
            y += *w1.add(d) * (fp16_to_f32_scalar(*x2.add(d)) * s2);
        }
        if !x3.is_null() {
            y += *w0.add(d) * (fp16_to_f32_scalar(*x3.add(d)) * s3);
        }
        *xm.add(d) += y;
    }
}

unsafe fn matvec_f32_scalar(w: *const f32, x: *const f32, y: *mut f32, rows: usize, cols: usize) {
    for r in 0..rows {
        let w_row = w.add(r * cols);
        let mut acc = 0.0f32;
        for k in 0..cols {
            acc += *w_row.add(k) * *x.add(k);
        }
        *y.add(r) = acc;
    }
}

unsafe fn swiglu_f32_scalar(gate: *const f32, up: *const f32, out: *mut f32, n: usize) {
    for i in 0..n {
        let g = *gate.add(i);
        *out.add(i) = (g / (1.0 + (-g).exp())) * *up.add(i);
    }
}

unsafe fn softmax_inplace_scalar(scores: *mut f32, n: usize, max_score: f32) {
    let mut sum_exp = 0.0f32;
    for i in 0..n {
        let w = (*scores.add(i) - max_score).exp();
        *scores.add(i) = w;
        sum_exp += w;
    }
    let inv_sum = 1.0 / sum_exp;
    for i in 0..n {
        *scores.add(i) *= inv_sum;
    }
}

unsafe fn log_norm_f32_scalar(
    logits: *const f32,
    n: usize,
    skip_idx: usize,
    cutoff_delta: f32,
) -> f32 {
    let split = skip_idx.min(n);
    let mut top = f32::NEG_INFINITY;
    for i in 0..split {
        let v = *logits.add(i);
        if v > top {
            top = v;
        }
    }
    if split < n {
        for i in (split + 1)..n {
            let v = *logits.add(i);
            if v > top {
                top = v;
            }
        }
    }
    let cutoff = top - cutoff_delta;
    let mut sum = 0.0f32;
    for i in 0..split {
        let v = *logits.add(i);
        if v > cutoff {
            sum += (v - top).exp();
        }
    }
    if split < n {
        for i in (split + 1)..n {
            let v = *logits.add(i);
            if v > cutoff {
                sum += (v - top).exp();
            }
        }
    }
    top + sum.ln()
}

static SCALAR_OPS: KernelOps = KernelOps {
    name: "scalar",
    quantize_row_q8: quantize_row_q8_scalar,
    gemm_q4_0_4x8: gemm_q4_0_4x8_scalar,
    gemm_q8_0: gemm_q8_0_scalar,
    dequant_q8_0_row: dequant_q8_0_row_scalar,
    dequant_q4_0_row: dequant_q4_0_row_scalar,
    rms_norm: rms_norm_scalar,
    dot_f32_f16: dot_f32_f16_scalar,
    axpy_f32_f16: axpy_f32_f16_scalar,
    f32_to_fp16: f32_to_fp16_row_scalar,
    f32_to_scaled_fp16: f32_to_scaled_fp16_row_scalar,
    canon_conv_add: canon_conv_add_scalar,
    matvec_f32: matvec_f32_scalar,
    swiglu_f32: swiglu_f32_scalar,
    softmax_inplace: softmax_inplace_scalar,
    log_norm_f32: log_norm_f32_scalar,
};

pub(crate) fn scalar_kernels() -> &'static KernelOps {
    &SCALAR_OPS
}
