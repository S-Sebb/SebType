//! ARM64 NEON (ARMv8.0-A baseline) and ARMv8.2-A+dotprod (`sdot`) kernels.
//!
//! # Safety Contract
//! Baseline kernels require AArch64 NEON (mandatory on `aarch64`); `*_dotprod` kernels require
//! ARMv8.2-A `dotprod` (enforced by [`crate::kernels::detect_kernels`]). All kernels rely on
//! valid, properly sized input/output buffers guaranteed by [`KernelOps`] and `Session::eval_batch`.
//! Buffers are non-overlapping except that `rms_norm` explicitly supports in-place execution
//! (`out == x`, used by QK-Norm in `Session::eval_batch`).
//! Apache-2.0, SebType.

use std::arch::aarch64::*;
use std::arch::asm;

use crate::format::{f32_to_fp16_scalar, ActQ8, BlockQ4_0, BlockQ4_0_4x8, BlockQ8_0, QUANT_GROUP};
use crate::kernels::{canon_pow2_scale, KernelOps};

const CANON_FP16_THRESHOLD: f32 = 32768.0;

#[inline(always)]
unsafe fn cvt_f16_to_f32_x4(h: uint16x4_t) -> float32x4_t {
    let out: float32x4_t;
    asm!(
        "fcvtl {out:v}.4s, {inp:v}.4h",
        inp = in(vreg) h,
        out = lateout(vreg) out,
        options(pure, nomem, nostack),
    );
    out
}

#[inline(always)]
unsafe fn cvt_f32_to_f16_x4(v: float32x4_t) -> uint16x4_t {
    let out: uint16x4_t;
    asm!(
        "fcvtn {out:v}.4h, {inp:v}.4s",
        inp = in(vreg) v,
        out = lateout(vreg) out,
        options(pure, nomem, nostack),
    );
    out
}

#[inline(always)]
unsafe fn fp16_to_f32_arm(h: u16) -> f32 {
    vgetq_lane_f32::<0>(cvt_f16_to_f32_x4(vdup_n_u16(h)))
}

#[inline(always)]
unsafe fn dot_s8x32_vec_baseline(
    a_lo: int8x16_t,
    a_hi: int8x16_t,
    b_lo: int8x16_t,
    b_hi: int8x16_t,
) -> int32x4_t {
    let p0 = vmull_s8(vget_low_s8(a_lo), vget_low_s8(b_lo));
    let p1 = vmull_s8(vget_high_s8(a_lo), vget_high_s8(b_lo));
    let p2 = vmull_s8(vget_low_s8(a_hi), vget_low_s8(b_hi));
    let p3 = vmull_s8(vget_high_s8(a_hi), vget_high_s8(b_hi));
    let s0 = vpadalq_s16(vpaddlq_s16(p0), p1);
    let s1 = vpadalq_s16(vpaddlq_s16(p2), p3);
    vaddq_s32(s0, s1)
}

#[inline(always)]
unsafe fn dot_s8x16_baseline(a: int8x16_t, b: int8x16_t) -> i32 {
    let p_lo = vmull_s8(vget_low_s8(a), vget_low_s8(b));
    let p_hi = vmull_s8(vget_high_s8(a), vget_high_s8(b));
    let s = vpadalq_s16(vpaddlq_s16(p_lo), p_hi);
    vaddvq_s32(s)
}

unsafe fn quantize_row_q8_neon(x: *const f32, out: *mut ActQ8, cols: usize) {
    let nb = cols / QUANT_GROUP;
    for b in 0..nb {
        let xb = x.add(b * QUANT_GROUP);
        let mut vmax = vdupq_n_f32(0.0);
        let mut j = 0usize;
        while j < QUANT_GROUP {
            vmax = vmaxq_f32(vmax, vabsq_f32(vld1q_f32(xb.add(j))));
            j += 4;
        }
        let max_abs = vmaxvq_f32(vmax);
        let d = max_abs / 127.0;
        let inv_d = if d > 0.0 { 1.0 / d } else { 0.0 };
        let dst = &mut *out.add(b);
        dst.d = d;
        let v_inv = vdupq_n_f32(inv_d);
        let c_min = vdupq_n_s32(-127);
        let c_max = vdupq_n_s32(127);
        let mut sum: i32 = 0;
        let mut j = 0usize;
        while j < QUANT_GROUP {
            let i0 = vminq_s32(
                vmaxq_s32(
                    vcvtnq_s32_f32(vmulq_f32(vld1q_f32(xb.add(j)), v_inv)),
                    c_min,
                ),
                c_max,
            );
            let i1 = vminq_s32(
                vmaxq_s32(
                    vcvtnq_s32_f32(vmulq_f32(vld1q_f32(xb.add(j + 4)), v_inv)),
                    c_min,
                ),
                c_max,
            );
            sum += vaddvq_s32(i0) + vaddvq_s32(i1);
            let p16 = vcombine_s16(vmovn_s32(i0), vmovn_s32(i1));
            vst1_s8(dst.qs.as_mut_ptr().add(j), vmovn_s16(p16));
            j += 8;
        }
        dst.neg8_sum = -8 * sum;
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn gemm_q4_0_4x8_neon(
    w: *const BlockQ4_0_4x8,
    x: *const ActQ8,
    y: *mut f32,
    g_begin: usize,
    g_end: usize,
    total_rows: usize,
    nb: usize,
    m_count: usize,
) {
    let mask0f = vdupq_n_u8(0x0F);

    for g in g_begin..g_end {
        let tile_row = w.add(g * nb);
        let r_base = g * 4;
        let mut m = 0usize;

        while m + 1 < m_count {
            let x0 = x.add(m * nb);
            let x1 = x.add((m + 1) * nb);
            let mut acc0 = vdupq_n_f32(0.0);
            let mut acc1 = vdupq_n_f32(0.0);
            for b in 0..nb {
                let blk = &*tile_row.add(b);
                let vwd =
                    cvt_f16_to_f32_x4(vreinterpret_u16_u8(vld1_u8(blk.d.as_ptr() as *const u8)));
                let mut w_lo = [vdupq_n_s8(0); 4];
                let mut w_hi = [vdupq_n_s8(0); 4];
                for r in 0..4 {
                    let packed = vld1q_u8(blk.qs[r].as_ptr());
                    w_lo[r] = vreinterpretq_s8_u8(vandq_u8(packed, mask0f));
                    w_hi[r] = vreinterpretq_s8_u8(vshrq_n_u8::<4>(packed));
                }
                {
                    let xb = &*x0.add(b);
                    let xl = vld1q_s8(xb.qs.as_ptr());
                    let xh = vld1q_s8(xb.qs.as_ptr().add(16));
                    let d0 = dot_s8x32_vec_baseline(w_lo[0], w_hi[0], xl, xh);
                    let d1 = dot_s8x32_vec_baseline(w_lo[1], w_hi[1], xl, xh);
                    let d2 = dot_s8x32_vec_baseline(w_lo[2], w_hi[2], xl, xh);
                    let d3 = dot_s8x32_vec_baseline(w_lo[3], w_hi[3], xl, xh);
                    let sum4 = vaddq_s32(
                        vpaddq_s32(vpaddq_s32(d0, d1), vpaddq_s32(d2, d3)),
                        vdupq_n_s32(xb.neg8_sum),
                    );
                    acc0 = vfmaq_f32(acc0, vcvtq_f32_s32(sum4), vmulq_n_f32(vwd, xb.d));
                }
                {
                    let xb = &*x1.add(b);
                    let xl = vld1q_s8(xb.qs.as_ptr());
                    let xh = vld1q_s8(xb.qs.as_ptr().add(16));
                    let d0 = dot_s8x32_vec_baseline(w_lo[0], w_hi[0], xl, xh);
                    let d1 = dot_s8x32_vec_baseline(w_lo[1], w_hi[1], xl, xh);
                    let d2 = dot_s8x32_vec_baseline(w_lo[2], w_hi[2], xl, xh);
                    let d3 = dot_s8x32_vec_baseline(w_lo[3], w_hi[3], xl, xh);
                    let sum4 = vaddq_s32(
                        vpaddq_s32(vpaddq_s32(d0, d1), vpaddq_s32(d2, d3)),
                        vdupq_n_s32(xb.neg8_sum),
                    );
                    acc1 = vfmaq_f32(acc1, vcvtq_f32_s32(sum4), vmulq_n_f32(vwd, xb.d));
                }
            }
            vst1q_f32(y.add(m * total_rows + r_base), acc0);
            vst1q_f32(y.add((m + 1) * total_rows + r_base), acc1);
            m += 2;
        }

        while m < m_count {
            let xm = x.add(m * nb);
            let mut acc = vdupq_n_f32(0.0);
            for b in 0..nb {
                let blk = &*tile_row.add(b);
                let xb = &*xm.add(b);
                let x_lo = vld1q_s8(xb.qs.as_ptr());
                let x_hi = vld1q_s8(xb.qs.as_ptr().add(16));
                let vwd =
                    cvt_f16_to_f32_x4(vreinterpret_u16_u8(vld1_u8(blk.d.as_ptr() as *const u8)));
                let mut d = [vdupq_n_s32(0); 4];
                for r in 0..4 {
                    let packed = vld1q_u8(blk.qs[r].as_ptr());
                    let w_lo = vreinterpretq_s8_u8(vandq_u8(packed, mask0f));
                    let w_hi = vreinterpretq_s8_u8(vshrq_n_u8::<4>(packed));
                    d[r] = dot_s8x32_vec_baseline(w_lo, w_hi, x_lo, x_hi);
                }
                let sum4 = vaddq_s32(
                    vpaddq_s32(vpaddq_s32(d[0], d[1]), vpaddq_s32(d[2], d[3])),
                    vdupq_n_s32(xb.neg8_sum),
                );
                acc = vfmaq_f32(acc, vcvtq_f32_s32(sum4), vmulq_n_f32(vwd, xb.d));
            }
            vst1q_f32(y.add(m * total_rows + r_base), acc);
            m += 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn gemm_q8_0_neon(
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
                let w_lo = vld1q_s8(wb.qs.as_ptr());
                let w_hi = vld1q_s8(wb.qs.as_ptr().add(16));
                let x_lo = vld1q_s8(xb.qs.as_ptr());
                let x_hi = vld1q_s8(xb.qs.as_ptr().add(16));
                let isum = dot_s8x16_baseline(w_lo, x_lo) + dot_s8x16_baseline(w_hi, x_hi);
                acc += (isum as f32) * (fp16_to_f32_arm(wb.scale_bits()) * xb.d);
            }
            *y.add(m * total_rows + r) = acc;
        }
    }
}

unsafe fn dequant_q8_0_row_neon(w: *const BlockQ8_0, out: *mut f32, nb: usize) {
    for b in 0..nb {
        let wb = &*w.add(b);
        let vd = vdupq_n_f32(fp16_to_f32_arm(wb.scale_bits()));
        let dst = out.add(b * QUANT_GROUP);
        let mut k = 0usize;
        while k < 32 {
            let q16 = vmovl_s8(vld1_s8(wb.qs.as_ptr().add(k)));
            vst1q_f32(
                dst.add(k),
                vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(q16))), vd),
            );
            vst1q_f32(
                dst.add(k + 4),
                vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_high_s16(q16))), vd),
            );
            k += 8;
        }
    }
}

unsafe fn dequant_q4_0_row_neon(w: *const BlockQ4_0, out: *mut f32, nb: usize) {
    let mask0f = vdupq_n_u8(0x0F);
    let v8 = vdupq_n_s8(8);
    for b in 0..nb {
        let wb = &*w.add(b);
        let vd = vdupq_n_f32(fp16_to_f32_arm(wb.scale_bits()));
        let packed = vld1q_u8(wb.qs.as_ptr());
        let lo = vsubq_s8(vreinterpretq_s8_u8(vandq_u8(packed, mask0f)), v8);
        let hi = vsubq_s8(vreinterpretq_s8_u8(vshrq_n_u8::<4>(packed)), v8);
        let dst = out.add(b * QUANT_GROUP);
        let store16 = |q: int8x16_t, p: *mut f32| {
            let q_lo = vmovl_s8(vget_low_s8(q));
            let q_hi = vmovl_s8(vget_high_s8(q));
            vst1q_f32(
                p.add(0),
                vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(q_lo))), vd),
            );
            vst1q_f32(
                p.add(4),
                vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_high_s16(q_lo))), vd),
            );
            vst1q_f32(
                p.add(8),
                vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(q_hi))), vd),
            );
            vst1q_f32(
                p.add(12),
                vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_high_s16(q_hi))), vd),
            );
        };
        store16(lo, dst);
        store16(hi, dst.add(16));
    }
}

unsafe fn rms_norm_neon(x: *const f32, weight: *const f32, out: *mut f32, n: usize, eps: f32) {
    let mut acc = vdupq_n_f32(0.0);
    let mut i = 0usize;
    while i + 3 < n {
        let v = vld1q_f32(x.add(i));
        acc = vfmaq_f32(acc, v, v);
        i += 4;
    }
    let mut ss = vaddvq_f32(acc);
    while i < n {
        let v = *x.add(i);
        ss += v * v;
        i += 1;
    }
    let inv_rms = 1.0 / (ss / (n as f32) + eps).sqrt();
    let v_inv = vdupq_n_f32(inv_rms);
    i = 0;
    while i + 3 < n {
        let v = vld1q_f32(x.add(i));
        let w = vld1q_f32(weight.add(i));
        vst1q_f32(out.add(i), vmulq_f32(vmulq_f32(v, v_inv), w));
        i += 4;
    }
    while i < n {
        *out.add(i) = *x.add(i) * inv_rms * *weight.add(i);
        i += 1;
    }
}

unsafe fn dot_f32_f16_neon(a: *const f32, b: *const u16, n: usize) -> f32 {
    let mut acc = vdupq_n_f32(0.0);
    let mut i = 0usize;
    while i + 3 < n {
        let va = vld1q_f32(a.add(i));
        let vb = cvt_f16_to_f32_x4(vld1_u16(b.add(i)));
        acc = vfmaq_f32(acc, va, vb);
        i += 4;
    }
    let mut sum = vaddvq_f32(acc);
    while i < n {
        sum += *a.add(i) * fp16_to_f32_arm(*b.add(i));
        i += 1;
    }
    sum
}

unsafe fn axpy_f32_f16_neon(out: *mut f32, v: *const u16, scale: f32, n: usize) {
    let vs = vdupq_n_f32(scale);
    let mut i = 0usize;
    while i + 3 < n {
        let vo = vld1q_f32(out.add(i));
        let vv = cvt_f16_to_f32_x4(vld1_u16(v.add(i)));
        vst1q_f32(out.add(i), vfmaq_f32(vo, vs, vv));
        i += 4;
    }
    while i < n {
        *out.add(i) += scale * fp16_to_f32_arm(*v.add(i));
        i += 1;
    }
}

unsafe fn f32_to_fp16_row_neon(src: *const f32, dst: *mut u16, n: usize) {
    let mut i = 0usize;
    while i + 3 < n {
        let h = cvt_f32_to_f16_x4(vld1q_f32(src.add(i)));
        vst1_u16(dst.add(i), h);
        i += 4;
    }
    while i < n {
        *dst.add(i) = f32_to_fp16_scalar(*src.add(i));
        i += 1;
    }
}

unsafe fn f32_to_scaled_fp16_row_neon(src: *const f32, dst: *mut u16, n: usize) -> f32 {
    let mut vmax = vdupq_n_f32(0.0);
    let mut i = 0usize;
    while i + 3 < n {
        vmax = vmaxq_f32(vmax, vabsq_f32(vld1q_f32(src.add(i))));
        i += 4;
    }
    let mut max_abs = vmaxvq_f32(vmax);
    while i < n {
        let a = (*src.add(i)).abs();
        if a > max_abs {
            max_abs = a;
        }
        i += 1;
    }
    if !max_abs.is_finite() || max_abs <= CANON_FP16_THRESHOLD {
        f32_to_fp16_row_neon(src, dst, n);
        return 1.0;
    }
    let (scale, inv_scale) = canon_pow2_scale(max_abs);
    let v_inv = vdupq_n_f32(inv_scale);
    i = 0;
    while i + 3 < n {
        let h = cvt_f32_to_f16_x4(vmulq_f32(vld1q_f32(src.add(i)), v_inv));
        vst1_u16(dst.add(i), h);
        i += 4;
    }
    while i < n {
        *dst.add(i) = f32_to_fp16_scalar(*src.add(i) * inv_scale);
        i += 1;
    }
    scale
}

#[allow(clippy::too_many_arguments)]
unsafe fn canon_conv_add_neon(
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
    let mut d = 0usize;
    if x1.is_null() && x2.is_null() && x3.is_null() {
        while d + 3 < n {
            let vx = vld1q_f32(xm.add(d));
            vst1q_f32(xm.add(d), vfmaq_f32(vx, vld1q_f32(w3.add(d)), vx));
            d += 4;
        }
        while d < n {
            let v = *xm.add(d);
            *xm.add(d) = (*w3.add(d)).mul_add(v, v);
            d += 1;
        }
        return;
    }
    let vs1 = vdupq_n_f32(s1);
    let vs2 = vdupq_n_f32(s2);
    let vs3 = vdupq_n_f32(s3);
    if !x1.is_null() && !x2.is_null() && !x3.is_null() {
        while d + 3 < n {
            let vx = vld1q_f32(xm.add(d));
            let mut vy = vmulq_f32(vld1q_f32(w3.add(d)), vx);
            let v1 = vmulq_f32(cvt_f16_to_f32_x4(vld1_u16(x1.add(d))), vs1);
            vy = vfmaq_f32(vy, vld1q_f32(w2.add(d)), v1);
            let v2 = vmulq_f32(cvt_f16_to_f32_x4(vld1_u16(x2.add(d))), vs2);
            vy = vfmaq_f32(vy, vld1q_f32(w1.add(d)), v2);
            let v3 = vmulq_f32(cvt_f16_to_f32_x4(vld1_u16(x3.add(d))), vs3);
            vy = vfmaq_f32(vy, vld1q_f32(w0.add(d)), v3);
            vst1q_f32(xm.add(d), vaddq_f32(vx, vy));
            d += 4;
        }
    } else {
        while d + 3 < n {
            let vx = vld1q_f32(xm.add(d));
            let mut vy = vmulq_f32(vld1q_f32(w3.add(d)), vx);
            if !x1.is_null() {
                let v1 = vmulq_f32(cvt_f16_to_f32_x4(vld1_u16(x1.add(d))), vs1);
                vy = vfmaq_f32(vy, vld1q_f32(w2.add(d)), v1);
            }
            if !x2.is_null() {
                let v2 = vmulq_f32(cvt_f16_to_f32_x4(vld1_u16(x2.add(d))), vs2);
                vy = vfmaq_f32(vy, vld1q_f32(w1.add(d)), v2);
            }
            if !x3.is_null() {
                let v3 = vmulq_f32(cvt_f16_to_f32_x4(vld1_u16(x3.add(d))), vs3);
                vy = vfmaq_f32(vy, vld1q_f32(w0.add(d)), v3);
            }
            vst1q_f32(xm.add(d), vaddq_f32(vx, vy));
            d += 4;
        }
    }
    while d < n {
        let mut y = *w3.add(d) * *xm.add(d);
        if !x1.is_null() {
            y += *w2.add(d) * (fp16_to_f32_arm(*x1.add(d)) * s1);
        }
        if !x2.is_null() {
            y += *w1.add(d) * (fp16_to_f32_arm(*x2.add(d)) * s2);
        }
        if !x3.is_null() {
            y += *w0.add(d) * (fp16_to_f32_arm(*x3.add(d)) * s3);
        }
        *xm.add(d) += y;
        d += 1;
    }
}

unsafe fn matvec_f32_neon(w: *const f32, x: *const f32, y: *mut f32, rows: usize, cols: usize) {
    let mut r = 0usize;
    while r + 3 < rows {
        let w0 = w.add(r * cols);
        let w1 = w.add((r + 1) * cols);
        let w2 = w.add((r + 2) * cols);
        let w3 = w.add((r + 3) * cols);
        let mut a0 = vdupq_n_f32(0.0);
        let mut a1 = vdupq_n_f32(0.0);
        let mut a2 = vdupq_n_f32(0.0);
        let mut a3 = vdupq_n_f32(0.0);
        let mut k = 0usize;
        while k + 3 < cols {
            let vx = vld1q_f32(x.add(k));
            a0 = vfmaq_f32(a0, vld1q_f32(w0.add(k)), vx);
            a1 = vfmaq_f32(a1, vld1q_f32(w1.add(k)), vx);
            a2 = vfmaq_f32(a2, vld1q_f32(w2.add(k)), vx);
            a3 = vfmaq_f32(a3, vld1q_f32(w3.add(k)), vx);
            k += 4;
        }
        let sums = vpaddq_f32(vpaddq_f32(a0, a1), vpaddq_f32(a2, a3));
        if k < cols {
            let mut s = [0.0f32; 4];
            vst1q_f32(s.as_mut_ptr(), sums);
            while k < cols {
                let xv = *x.add(k);
                s[0] += *w0.add(k) * xv;
                s[1] += *w1.add(k) * xv;
                s[2] += *w2.add(k) * xv;
                s[3] += *w3.add(k) * xv;
                k += 1;
            }
            *y.add(r) = s[0];
            *y.add(r + 1) = s[1];
            *y.add(r + 2) = s[2];
            *y.add(r + 3) = s[3];
        } else {
            vst1q_f32(y.add(r), sums);
        }
        r += 4;
    }
    while r < rows {
        let w0 = w.add(r * cols);
        let mut a0 = vdupq_n_f32(0.0);
        let mut k = 0usize;
        while k + 3 < cols {
            a0 = vfmaq_f32(a0, vld1q_f32(w0.add(k)), vld1q_f32(x.add(k)));
            k += 4;
        }
        let mut s0 = vaddvq_f32(a0);
        while k < cols {
            s0 += *w0.add(k) * *x.add(k);
            k += 1;
        }
        *y.add(r) = s0;
        r += 1;
    }
}

// ============================================================================
// Fast accurate NEON transcendental kernels (`swiglu`, `softmax`, `log_norm`)
// ============================================================================

/// Fast 4-wide NEON `expf` approximation (`<= 1 ULP` max error on `[-87, 88]`).
///
/// Assumes finite inputs (clamped to `[-87, 88]` via `vminq_f32`/`vmaxq_f32`; `NaN` inputs are
/// not preserved as `NaN` and are outside the valid domain of normalized LM activations/logits).
#[inline(always)]
unsafe fn fast_exp_neon(x: float32x4_t) -> float32x4_t {
    let x = vmaxq_f32(vminq_f32(x, vdupq_n_f32(88.0)), vdupq_n_f32(-87.0));
    let fx = vrndnq_f32(vmulq_f32(x, vdupq_n_f32(std::f32::consts::LOG2_E)));
    // Full 48-bit FMA Cody-Waite range reduction: LN2_HI = f32::consts::LN_2, LN2_LO = ln(2) - LN2_HI.
    let r = vfmsq_f32(x, fx, vdupq_n_f32(std::f32::consts::LN_2));
    let r = vfmsq_f32(r, fx, vdupq_n_f32(-1.904_654_2e-9_f32));

    // Degree-7 Horner on [-ln(2)/2, ln(2)/2]: <= 1 ULP max error.
    let one = vdupq_n_f32(1.0);
    let mut p = vfmaq_f32(
        vdupq_n_f32(1.388_888_9e-3_f32),
        vdupq_n_f32(1.984_127e-4_f32),
        r,
    );
    p = vfmaq_f32(vdupq_n_f32(8.333_334e-3_f32), p, r);
    p = vfmaq_f32(vdupq_n_f32(4.166_666_8e-2_f32), p, r);
    p = vfmaq_f32(vdupq_n_f32(1.666_666_7e-1_f32), p, r);
    p = vfmaq_f32(vdupq_n_f32(0.5_f32), p, r);
    p = vfmaq_f32(one, p, r);
    p = vfmaq_f32(one, p, r);

    let n = vcvtnq_s32_f32(fx);
    let pow2n = vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(n, vdupq_n_s32(127))));
    vmulq_f32(p, pow2n)
}

unsafe fn swiglu_f32_neon(gate: *const f32, up: *const f32, out: *mut f32, n: usize) {
    let one = vdupq_n_f32(1.0);
    let mut i = 0usize;
    while i + 7 < n {
        let g0 = vld1q_f32(gate.add(i));
        let g1 = vld1q_f32(gate.add(i + 4));
        let u0 = vld1q_f32(up.add(i));
        let u1 = vld1q_f32(up.add(i + 4));
        let e0 = fast_exp_neon(vnegq_f32(g0));
        let e1 = fast_exp_neon(vnegq_f32(g1));
        let s0 = vmulq_f32(vdivq_f32(g0, vaddq_f32(one, e0)), u0);
        let s1 = vmulq_f32(vdivq_f32(g1, vaddq_f32(one, e1)), u1);
        vst1q_f32(out.add(i), s0);
        vst1q_f32(out.add(i + 4), s1);
        i += 8;
    }
    while i + 3 < n {
        let g = vld1q_f32(gate.add(i));
        let u = vld1q_f32(up.add(i));
        let e = fast_exp_neon(vnegq_f32(g));
        let s = vmulq_f32(vdivq_f32(g, vaddq_f32(one, e)), u);
        vst1q_f32(out.add(i), s);
        i += 4;
    }
    while i < n {
        let g = *gate.add(i);
        *out.add(i) = (g / (1.0 + (-g).exp())) * *up.add(i);
        i += 1;
    }
}

/// In-place attention softmax assuming finite `scores` and `max_score`.
unsafe fn softmax_inplace_neon(scores: *mut f32, n: usize, max_score: f32) {
    let vmax = vdupq_n_f32(max_score);
    let mut vsum = vdupq_n_f32(0.0);
    let mut i = 0usize;
    while i + 3 < n {
        let w = fast_exp_neon(vsubq_f32(vld1q_f32(scores.add(i)), vmax));
        vst1q_f32(scores.add(i), w);
        vsum = vaddq_f32(vsum, w);
        i += 4;
    }
    let mut sum_exp = vaddvq_f32(vsum);
    while i < n {
        let w = (*scores.add(i) - max_score).exp();
        *scores.add(i) = w;
        sum_exp += w;
        i += 1;
    }
    let inv_sum = 1.0 / sum_exp;
    let vinv = vdupq_n_f32(inv_sum);
    i = 0;
    while i + 3 < n {
        vst1q_f32(scores.add(i), vmulq_f32(vld1q_f32(scores.add(i)), vinv));
        i += 4;
    }
    while i < n {
        *scores.add(i) *= inv_sum;
        i += 1;
    }
}

#[inline(always)]
unsafe fn max_slice_neon(ptr: *const f32, len: usize, init: f32) -> f32 {
    // Use IEEE-754 `vmaxnm*` so any unexpected `NaN` lane does not poison the max reduction
    // (matching the scalar `if v > top` comparison semantics at zero extra cost on ARMv8.0-A).
    let mut m0 = vdupq_n_f32(init);
    let mut m1 = vdupq_n_f32(init);
    let mut i = 0usize;
    while i + 7 < len {
        m0 = vmaxnmq_f32(m0, vld1q_f32(ptr.add(i)));
        m1 = vmaxnmq_f32(m1, vld1q_f32(ptr.add(i + 4)));
        i += 8;
    }
    m0 = vmaxnmq_f32(m0, m1);
    while i + 3 < len {
        m0 = vmaxnmq_f32(m0, vld1q_f32(ptr.add(i)));
        i += 4;
    }
    let mut top = vmaxnmvq_f32(m0);
    while i < len {
        let v = *ptr.add(i);
        if v > top {
            top = v;
        }
        i += 1;
    }
    top
}

#[inline(always)]
unsafe fn sum_exp_cutoff_neon(ptr: *const f32, len: usize, top: f32, cutoff: f32) -> f32 {
    let vtop = vdupq_n_f32(top);
    let vcut = vdupq_n_f32(cutoff);
    let mut vsum = vdupq_n_f32(0.0);
    let mut i = 0usize;
    while i + 3 < len {
        let v = vld1q_f32(ptr.add(i));
        let mask = vcgtq_f32(v, vcut);
        if vmaxvq_u32(mask) != 0 {
            let e = fast_exp_neon(vsubq_f32(vmaxnmq_f32(v, vcut), vtop));
            let masked = vreinterpretq_f32_u32(vandq_u32(vreinterpretq_u32_f32(e), mask));
            vsum = vaddq_f32(vsum, masked);
        }
        i += 4;
    }
    let mut sum = vaddvq_f32(vsum);
    while i < len {
        let v = *ptr.add(i);
        if v > cutoff {
            sum += (v - top).exp();
        }
        i += 1;
    }
    sum
}

/// Computes `log(sum_{i != skip_idx, logits[i] > top - cutoff_delta} exp(logits[i]))` assuming
/// finite LM logits (any `NaN` lane is ignored by `vmaxnm*` and `vcgtq_f32`).
unsafe fn log_norm_f32_neon(
    logits: *const f32,
    n: usize,
    skip_idx: usize,
    cutoff_delta: f32,
) -> f32 {
    let split = skip_idx.min(n);
    let mut top = max_slice_neon(logits, split, f32::NEG_INFINITY);
    if split < n {
        top = max_slice_neon(logits.add(split + 1), n - split - 1, top);
    }
    let cutoff = top - cutoff_delta;
    let mut sum = sum_exp_cutoff_neon(logits, split, top, cutoff);
    if split < n {
        sum += sum_exp_cutoff_neon(logits.add(split + 1), n - split - 1, top, cutoff);
    }
    top + sum.ln()
}

// ============================================================================
// ARMv8.2-A + dotprod (`sdot`) GEMM kernels
// ============================================================================

#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn sdot32(w_lo: int8x16_t, w_hi: int8x16_t, x_lo: int8x16_t, x_hi: int8x16_t) -> i32 {
    let acc = vdotq_s32(vdupq_n_s32(0), w_lo, x_lo);
    vaddvq_s32(vdotq_s32(acc, w_hi, x_hi))
}

/// Computes the 4-row × 32-element signed int8 dot products (`sdot`) and horizontally reduces
/// each row into one lane of the returned `int32x4_t`. Keeping the 4 transient `sdot` accumulators
/// scoped inside one inline-asm block prevents LLVM from hoisting all `4*K` accumulators live
/// across an unrolled `K=8`/`K=6` tile (which would otherwise spill NEON registers to the stack).
#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn sdot4_reduce(
    w_lo: [int8x16_t; 4],
    w_hi: [int8x16_t; 4],
    x_lo: int8x16_t,
    x_hi: int8x16_t,
) -> int32x4_t {
    let d0: int32x4_t;
    let _d1: int32x4_t;
    let _d2: int32x4_t;
    let _d3: int32x4_t;
    asm!(
        "movi {d0:v}.4s, #0",
        "movi {d1:v}.4s, #0",
        "movi {d2:v}.4s, #0",
        "movi {d3:v}.4s, #0",
        "sdot {d0:v}.4s, {w0l:v}.16b, {xl:v}.16b",
        "sdot {d1:v}.4s, {w1l:v}.16b, {xl:v}.16b",
        "sdot {d2:v}.4s, {w2l:v}.16b, {xl:v}.16b",
        "sdot {d3:v}.4s, {w3l:v}.16b, {xl:v}.16b",
        "sdot {d0:v}.4s, {w0h:v}.16b, {xh:v}.16b",
        "sdot {d1:v}.4s, {w1h:v}.16b, {xh:v}.16b",
        "sdot {d2:v}.4s, {w2h:v}.16b, {xh:v}.16b",
        "sdot {d3:v}.4s, {w3h:v}.16b, {xh:v}.16b",
        "addp {d0:v}.4s, {d0:v}.4s, {d1:v}.4s",
        "addp {d2:v}.4s, {d2:v}.4s, {d3:v}.4s",
        "addp {d0:v}.4s, {d0:v}.4s, {d2:v}.4s",
        w0l = in(vreg) w_lo[0],
        w1l = in(vreg) w_lo[1],
        w2l = in(vreg) w_lo[2],
        w3l = in(vreg) w_lo[3],
        w0h = in(vreg) w_hi[0],
        w1h = in(vreg) w_hi[1],
        w2h = in(vreg) w_hi[2],
        w3h = in(vreg) w_hi[3],
        xl = in(vreg) x_lo,
        xh = in(vreg) x_hi,
        d0 = out(vreg) d0,
        d1 = out(vreg) _d1,
        d2 = out(vreg) _d2,
        d3 = out(vreg) _d3,
        options(pure, nomem, nostack),
    );
    d0
}

#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn sdot4_q4_acc(
    w_lo: [int8x16_t; 4],
    w_hi: [int8x16_t; 4],
    xb: &ActQ8,
    vwd: float32x4_t,
    acc: float32x4_t,
) -> float32x4_t {
    let x_lo = vld1q_s8(xb.qs.as_ptr());
    let x_hi = vld1q_s8(xb.qs.as_ptr().add(16));
    let sum4 = vaddq_s32(
        sdot4_reduce(w_lo, w_hi, x_lo, x_hi),
        vdupq_n_s32(xb.neg8_sum),
    );
    vfmaq_f32(acc, vcvtq_f32_s32(sum4), vmulq_n_f32(vwd, xb.d))
}

#[inline]
#[target_feature(enable = "neon,dotprod")]
#[allow(clippy::too_many_arguments)]
unsafe fn gemm_q4_0_4x8_dotprod_tile<const K: usize>(
    tile_row: *const BlockQ4_0_4x8,
    x: *const ActQ8,
    y: *mut f32,
    r_base: usize,
    total_rows: usize,
    nb: usize,
    m: usize,
    mask0f: uint8x16_t,
) {
    let xm: [*const ActQ8; K] = std::array::from_fn(|k| x.add((m + k) * nb));
    let mut acc = [vdupq_n_f32(0.0); K];
    for b in 0..nb {
        let blk = &*tile_row.add(b);
        let vwd = cvt_f16_to_f32_x4(vreinterpret_u16_u8(vld1_u8(blk.d.as_ptr() as *const u8)));
        let p0 = vld1q_u8(blk.qs[0].as_ptr());
        let p1 = vld1q_u8(blk.qs[1].as_ptr());
        let p2 = vld1q_u8(blk.qs[2].as_ptr());
        let p3 = vld1q_u8(blk.qs[3].as_ptr());
        let w_lo = [
            vreinterpretq_s8_u8(vandq_u8(p0, mask0f)),
            vreinterpretq_s8_u8(vandq_u8(p1, mask0f)),
            vreinterpretq_s8_u8(vandq_u8(p2, mask0f)),
            vreinterpretq_s8_u8(vandq_u8(p3, mask0f)),
        ];
        let w_hi = [
            vreinterpretq_s8_u8(vshrq_n_u8::<4>(p0)),
            vreinterpretq_s8_u8(vshrq_n_u8::<4>(p1)),
            vreinterpretq_s8_u8(vshrq_n_u8::<4>(p2)),
            vreinterpretq_s8_u8(vshrq_n_u8::<4>(p3)),
        ];
        for k in 0..K {
            acc[k] = sdot4_q4_acc(w_lo, w_hi, &*xm[k].add(b), vwd, acc[k]);
        }
    }
    for (k, &a) in acc.iter().enumerate() {
        vst1q_f32(y.add((m + k) * total_rows + r_base), a);
    }
}

#[allow(clippy::too_many_arguments)]
#[target_feature(enable = "neon,dotprod")]
unsafe fn gemm_q4_0_4x8_dotprod(
    w: *const BlockQ4_0_4x8,
    x: *const ActQ8,
    y: *mut f32,
    g_begin: usize,
    g_end: usize,
    total_rows: usize,
    nb: usize,
    m_count: usize,
) {
    let mask0f = vdupq_n_u8(0x0F);

    for g in g_begin..g_end {
        let tile_row = w.add(g * nb);
        let r_base = g * 4;
        let mut m = 0usize;

        while m + 7 < m_count {
            gemm_q4_0_4x8_dotprod_tile::<8>(tile_row, x, y, r_base, total_rows, nb, m, mask0f);
            m += 8;
        }
        while m + 5 < m_count {
            gemm_q4_0_4x8_dotprod_tile::<6>(tile_row, x, y, r_base, total_rows, nb, m, mask0f);
            m += 6;
        }
        while m + 3 < m_count {
            gemm_q4_0_4x8_dotprod_tile::<4>(tile_row, x, y, r_base, total_rows, nb, m, mask0f);
            m += 4;
        }
        while m + 1 < m_count {
            gemm_q4_0_4x8_dotprod_tile::<2>(tile_row, x, y, r_base, total_rows, nb, m, mask0f);
            m += 2;
        }
        if m < m_count {
            gemm_q4_0_4x8_dotprod_tile::<1>(tile_row, x, y, r_base, total_rows, nb, m, mask0f);
        }
    }
}

#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn sdot4_q8_acc(
    w_lo: [int8x16_t; 4],
    w_hi: [int8x16_t; 4],
    xb: &ActQ8,
    vwd: float32x4_t,
    acc: float32x4_t,
) -> float32x4_t {
    let x_lo = vld1q_s8(xb.qs.as_ptr());
    let x_hi = vld1q_s8(xb.qs.as_ptr().add(16));
    let sum4 = sdot4_reduce(w_lo, w_hi, x_lo, x_hi);
    vfmaq_f32(acc, vcvtq_f32_s32(sum4), vmulq_n_f32(vwd, xb.d))
}

#[inline]
#[target_feature(enable = "neon,dotprod")]
#[allow(clippy::too_many_arguments)]
unsafe fn gemm_q8_0_dotprod_tile<const K: usize>(
    w0: *const BlockQ8_0,
    w1: *const BlockQ8_0,
    w2: *const BlockQ8_0,
    w3: *const BlockQ8_0,
    x: *const ActQ8,
    y: *mut f32,
    r: usize,
    total_rows: usize,
    nb: usize,
    m: usize,
) {
    let xm: [*const ActQ8; K] = std::array::from_fn(|k| x.add((m + k) * nb));
    let mut acc = [vdupq_n_f32(0.0); K];
    for b in 0..nb {
        let wb0 = &*w0.add(b);
        let wb1 = &*w1.add(b);
        let wb2 = &*w2.add(b);
        let wb3 = &*w3.add(b);
        let packed_d = (wb0.scale_bits() as u64)
            | ((wb1.scale_bits() as u64) << 16)
            | ((wb2.scale_bits() as u64) << 32)
            | ((wb3.scale_bits() as u64) << 48);
        let vwd = cvt_f16_to_f32_x4(vcreate_u16(packed_d));
        let w_lo = [
            vld1q_s8(wb0.qs.as_ptr()),
            vld1q_s8(wb1.qs.as_ptr()),
            vld1q_s8(wb2.qs.as_ptr()),
            vld1q_s8(wb3.qs.as_ptr()),
        ];
        let w_hi = [
            vld1q_s8(wb0.qs.as_ptr().add(16)),
            vld1q_s8(wb1.qs.as_ptr().add(16)),
            vld1q_s8(wb2.qs.as_ptr().add(16)),
            vld1q_s8(wb3.qs.as_ptr().add(16)),
        ];
        for k in 0..K {
            acc[k] = sdot4_q8_acc(w_lo, w_hi, &*xm[k].add(b), vwd, acc[k]);
        }
    }
    for (k, &a) in acc.iter().enumerate() {
        vst1q_f32(y.add((m + k) * total_rows + r), a);
    }
}

#[allow(clippy::too_many_arguments)]
#[target_feature(enable = "neon,dotprod")]
unsafe fn gemm_q8_0_dotprod(
    w: *const BlockQ8_0,
    x: *const ActQ8,
    y: *mut f32,
    r_begin: usize,
    r_end: usize,
    total_rows: usize,
    nb: usize,
    m_count: usize,
) {
    let mut r = r_begin;
    while r + 3 < r_end {
        let w0 = w.add(r * nb);
        let w1 = w.add((r + 1) * nb);
        let w2 = w.add((r + 2) * nb);
        let w3 = w.add((r + 3) * nb);
        let mut m = 0usize;
        while m + 7 < m_count {
            gemm_q8_0_dotprod_tile::<8>(w0, w1, w2, w3, x, y, r, total_rows, nb, m);
            m += 8;
        }
        while m + 5 < m_count {
            gemm_q8_0_dotprod_tile::<6>(w0, w1, w2, w3, x, y, r, total_rows, nb, m);
            m += 6;
        }
        while m + 3 < m_count {
            gemm_q8_0_dotprod_tile::<4>(w0, w1, w2, w3, x, y, r, total_rows, nb, m);
            m += 4;
        }
        while m + 1 < m_count {
            gemm_q8_0_dotprod_tile::<2>(w0, w1, w2, w3, x, y, r, total_rows, nb, m);
            m += 2;
        }
        if m < m_count {
            gemm_q8_0_dotprod_tile::<1>(w0, w1, w2, w3, x, y, r, total_rows, nb, m);
        }
        r += 4;
    }
    while r < r_end {
        let w0 = w.add(r * nb);
        for m in 0..m_count {
            let xm = x.add(m * nb);
            let mut a0 = 0.0f32;
            for b in 0..nb {
                let wb0 = &*w0.add(b);
                let xb = &*xm.add(b);
                let s = sdot32(
                    vld1q_s8(wb0.qs.as_ptr()),
                    vld1q_s8(wb0.qs.as_ptr().add(16)),
                    vld1q_s8(xb.qs.as_ptr()),
                    vld1q_s8(xb.qs.as_ptr().add(16)),
                );
                a0 += (s as f32) * (fp16_to_f32_arm(wb0.scale_bits()) * xb.d);
            }
            *y.add(m * total_rows + r) = a0;
        }
        r += 1;
    }
}

static NEON_OPS: KernelOps = KernelOps {
    name: "arm64-neon",
    quantize_row_q8: quantize_row_q8_neon,
    gemm_q4_0_4x8: gemm_q4_0_4x8_neon,
    gemm_q8_0: gemm_q8_0_neon,
    dequant_q8_0_row: dequant_q8_0_row_neon,
    dequant_q4_0_row: dequant_q4_0_row_neon,
    rms_norm: rms_norm_neon,
    dot_f32_f16: dot_f32_f16_neon,
    axpy_f32_f16: axpy_f32_f16_neon,
    f32_to_fp16: f32_to_fp16_row_neon,
    f32_to_scaled_fp16: f32_to_scaled_fp16_row_neon,
    canon_conv_add: canon_conv_add_neon,
    matvec_f32: matvec_f32_neon,
    swiglu_f32: swiglu_f32_neon,
    softmax_inplace: softmax_inplace_neon,
    log_norm_f32: log_norm_f32_neon,
};

static NEON_DOTPROD_OPS: KernelOps = KernelOps {
    name: "arm64-neon+sdot",
    quantize_row_q8: quantize_row_q8_neon,
    gemm_q4_0_4x8: gemm_q4_0_4x8_dotprod,
    gemm_q8_0: gemm_q8_0_dotprod,
    dequant_q8_0_row: dequant_q8_0_row_neon,
    dequant_q4_0_row: dequant_q4_0_row_neon,
    rms_norm: rms_norm_neon,
    dot_f32_f16: dot_f32_f16_neon,
    axpy_f32_f16: axpy_f32_f16_neon,
    f32_to_fp16: f32_to_fp16_row_neon,
    f32_to_scaled_fp16: f32_to_scaled_fp16_row_neon,
    canon_conv_add: canon_conv_add_neon,
    matvec_f32: matvec_f32_neon,
    swiglu_f32: swiglu_f32_neon,
    softmax_inplace: softmax_inplace_neon,
    log_norm_f32: log_norm_f32_neon,
};

pub(crate) fn neon_kernels() -> &'static KernelOps {
    &NEON_OPS
}

pub(crate) fn neon_dotprod_kernels() -> &'static KernelOps {
    &NEON_DOTPROD_OPS
}
