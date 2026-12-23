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
                let raw_d = [
                    blk.scale_bits(0),
                    blk.scale_bits(1),
                    blk.scale_bits(2),
                    blk.scale_bits(3),
                ];
                let vwd = cvt_f16_to_f32_x4(vld1_u16(raw_d.as_ptr()));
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
                    acc0 = vfmaq_f32(acc0, vcvtq_f32_s32(sum4), vmulq_f32(vwd, vdupq_n_f32(xb.d)));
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
                    acc1 = vfmaq_f32(acc1, vcvtq_f32_s32(sum4), vmulq_f32(vwd, vdupq_n_f32(xb.d)));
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
                let raw_d = [
                    blk.scale_bits(0),
                    blk.scale_bits(1),
                    blk.scale_bits(2),
                    blk.scale_bits(3),
                ];
                let vwd = cvt_f16_to_f32_x4(vld1_u16(raw_d.as_ptr()));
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
                acc = vfmaq_f32(acc, vcvtq_f32_s32(sum4), vmulq_f32(vwd, vdupq_n_f32(xb.d)));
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
    let vs1 = vdupq_n_f32(s1);
    let vs2 = vdupq_n_f32(s2);
    let vs3 = vdupq_n_f32(s3);
    let mut d = 0usize;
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
// ARMv8.2-A + dotprod (`sdot`) GEMM kernels
// ============================================================================

#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn sdot32_vec(
    w_lo: int8x16_t,
    w_hi: int8x16_t,
    x_lo: int8x16_t,
    x_hi: int8x16_t,
) -> int32x4_t {
    let acc = vdotq_s32(vdupq_n_s32(0), w_lo, x_lo);
    vdotq_s32(acc, w_hi, x_hi)
}

#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn sdot32(w_lo: int8x16_t, w_hi: int8x16_t, x_lo: int8x16_t, x_hi: int8x16_t) -> i32 {
    vaddvq_s32(sdot32_vec(w_lo, w_hi, x_lo, x_hi))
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

        // 4 rows x 4 tokens
        while m + 3 < m_count {
            let xm = [
                x.add(m * nb),
                x.add((m + 1) * nb),
                x.add((m + 2) * nb),
                x.add((m + 3) * nb),
            ];
            let mut acc = [vdupq_n_f32(0.0); 4];
            for b in 0..nb {
                let blk = &*tile_row.add(b);
                let raw_d = [
                    blk.scale_bits(0),
                    blk.scale_bits(1),
                    blk.scale_bits(2),
                    blk.scale_bits(3),
                ];
                let vwd = cvt_f16_to_f32_x4(vld1_u16(raw_d.as_ptr()));
                let mut w_lo = [vdupq_n_s8(0); 4];
                let mut w_hi = [vdupq_n_s8(0); 4];
                for r in 0..4 {
                    let packed = vld1q_u8(blk.qs[r].as_ptr());
                    w_lo[r] = vreinterpretq_s8_u8(vandq_u8(packed, mask0f));
                    w_hi[r] = vreinterpretq_s8_u8(vshrq_n_u8::<4>(packed));
                }
                for k in 0..4 {
                    let xb = &*xm[k].add(b);
                    let x_lo = vld1q_s8(xb.qs.as_ptr());
                    let x_hi = vld1q_s8(xb.qs.as_ptr().add(16));
                    let d0 = sdot32_vec(w_lo[0], w_hi[0], x_lo, x_hi);
                    let d1 = sdot32_vec(w_lo[1], w_hi[1], x_lo, x_hi);
                    let d2 = sdot32_vec(w_lo[2], w_hi[2], x_lo, x_hi);
                    let d3 = sdot32_vec(w_lo[3], w_hi[3], x_lo, x_hi);
                    let sum4 = vaddq_s32(
                        vpaddq_s32(vpaddq_s32(d0, d1), vpaddq_s32(d2, d3)),
                        vdupq_n_s32(xb.neg8_sum),
                    );
                    acc[k] = vfmaq_f32(
                        acc[k],
                        vcvtq_f32_s32(sum4),
                        vmulq_f32(vwd, vdupq_n_f32(xb.d)),
                    );
                }
            }
            for (k, &a) in acc.iter().enumerate() {
                vst1q_f32(y.add((m + k) * total_rows + r_base), a);
            }
            m += 4;
        }

        while m < m_count {
            let xm = x.add(m * nb);
            let mut acc = vdupq_n_f32(0.0);
            for b in 0..nb {
                let blk = &*tile_row.add(b);
                let xb = &*xm.add(b);
                let x_lo = vld1q_s8(xb.qs.as_ptr());
                let x_hi = vld1q_s8(xb.qs.as_ptr().add(16));
                let raw_d = [
                    blk.scale_bits(0),
                    blk.scale_bits(1),
                    blk.scale_bits(2),
                    blk.scale_bits(3),
                ];
                let vwd = cvt_f16_to_f32_x4(vld1_u16(raw_d.as_ptr()));
                let mut d = [vdupq_n_s32(0); 4];
                for r in 0..4 {
                    let packed = vld1q_u8(blk.qs[r].as_ptr());
                    let w_lo = vreinterpretq_s8_u8(vandq_u8(packed, mask0f));
                    let w_hi = vreinterpretq_s8_u8(vshrq_n_u8::<4>(packed));
                    d[r] = sdot32_vec(w_lo, w_hi, x_lo, x_hi);
                }
                let sum4 = vaddq_s32(
                    vpaddq_s32(vpaddq_s32(d[0], d[1]), vpaddq_s32(d[2], d[3])),
                    vdupq_n_s32(xb.neg8_sum),
                );
                acc = vfmaq_f32(acc, vcvtq_f32_s32(sum4), vmulq_f32(vwd, vdupq_n_f32(xb.d)));
            }
            vst1q_f32(y.add(m * total_rows + r_base), acc);
            m += 1;
        }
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
        while m + 3 < m_count {
            let xm = [
                x.add(m * nb),
                x.add((m + 1) * nb),
                x.add((m + 2) * nb),
                x.add((m + 3) * nb),
            ];
            let mut acc = [vdupq_n_f32(0.0); 4];
            for b in 0..nb {
                let wb0 = &*w0.add(b);
                let wb1 = &*w1.add(b);
                let wb2 = &*w2.add(b);
                let wb3 = &*w3.add(b);
                let raw_d = [
                    wb0.scale_bits(),
                    wb1.scale_bits(),
                    wb2.scale_bits(),
                    wb3.scale_bits(),
                ];
                let vwd = cvt_f16_to_f32_x4(vld1_u16(raw_d.as_ptr()));
                let w0_lo = vld1q_s8(wb0.qs.as_ptr());
                let w0_hi = vld1q_s8(wb0.qs.as_ptr().add(16));
                let w1_lo = vld1q_s8(wb1.qs.as_ptr());
                let w1_hi = vld1q_s8(wb1.qs.as_ptr().add(16));
                let w2_lo = vld1q_s8(wb2.qs.as_ptr());
                let w2_hi = vld1q_s8(wb2.qs.as_ptr().add(16));
                let w3_lo = vld1q_s8(wb3.qs.as_ptr());
                let w3_hi = vld1q_s8(wb3.qs.as_ptr().add(16));
                for k in 0..4 {
                    let xb = &*xm[k].add(b);
                    let x_lo = vld1q_s8(xb.qs.as_ptr());
                    let x_hi = vld1q_s8(xb.qs.as_ptr().add(16));
                    let d0 = sdot32_vec(w0_lo, w0_hi, x_lo, x_hi);
                    let d1 = sdot32_vec(w1_lo, w1_hi, x_lo, x_hi);
                    let d2 = sdot32_vec(w2_lo, w2_hi, x_lo, x_hi);
                    let d3 = sdot32_vec(w3_lo, w3_hi, x_lo, x_hi);
                    let sum4 = vpaddq_s32(vpaddq_s32(d0, d1), vpaddq_s32(d2, d3));
                    acc[k] = vfmaq_f32(
                        acc[k],
                        vcvtq_f32_s32(sum4),
                        vmulq_f32(vwd, vdupq_n_f32(xb.d)),
                    );
                }
            }
            for (k, &a) in acc.iter().enumerate() {
                vst1q_f32(y.add((m + k) * total_rows + r), a);
            }
            m += 4;
        }
        while m < m_count {
            let xm = x.add(m * nb);
            let mut acc = vdupq_n_f32(0.0);
            for b in 0..nb {
                let wb0 = &*w0.add(b);
                let wb1 = &*w1.add(b);
                let wb2 = &*w2.add(b);
                let wb3 = &*w3.add(b);
                let xb = &*xm.add(b);
                let raw_d = [
                    wb0.scale_bits(),
                    wb1.scale_bits(),
                    wb2.scale_bits(),
                    wb3.scale_bits(),
                ];
                let vwd = cvt_f16_to_f32_x4(vld1_u16(raw_d.as_ptr()));
                let x_lo = vld1q_s8(xb.qs.as_ptr());
                let x_hi = vld1q_s8(xb.qs.as_ptr().add(16));
                let d0 = sdot32_vec(
                    vld1q_s8(wb0.qs.as_ptr()),
                    vld1q_s8(wb0.qs.as_ptr().add(16)),
                    x_lo,
                    x_hi,
                );
                let d1 = sdot32_vec(
                    vld1q_s8(wb1.qs.as_ptr()),
                    vld1q_s8(wb1.qs.as_ptr().add(16)),
                    x_lo,
                    x_hi,
                );
                let d2 = sdot32_vec(
                    vld1q_s8(wb2.qs.as_ptr()),
                    vld1q_s8(wb2.qs.as_ptr().add(16)),
                    x_lo,
                    x_hi,
                );
                let d3 = sdot32_vec(
                    vld1q_s8(wb3.qs.as_ptr()),
                    vld1q_s8(wb3.qs.as_ptr().add(16)),
                    x_lo,
                    x_hi,
                );
                let sum4 = vpaddq_s32(vpaddq_s32(d0, d1), vpaddq_s32(d2, d3));
                acc = vfmaq_f32(acc, vcvtq_f32_s32(sum4), vmulq_f32(vwd, vdupq_n_f32(xb.d)));
            }
            vst1q_f32(y.add(m * total_rows + r), acc);
            m += 1;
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
};

pub(crate) fn neon_kernels() -> &'static KernelOps {
    &NEON_OPS
}

pub(crate) fn neon_dotprod_kernels() -> &'static KernelOps {
    &NEON_DOTPROD_OPS
}
