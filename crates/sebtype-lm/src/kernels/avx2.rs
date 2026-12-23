//! x86-64 AVX2 + FMA + F16C kernels, runtime-dispatched via `is_x86_feature_detected!`.
//!
//! # Safety Contract
//! All `unsafe fn` kernels in this module require AVX2 + FMA + F16C (enforced by
//! [`crate::kernels::detect_kernels`]) and valid, properly sized input/output buffers guaranteed
//! by [`KernelOps`] and `Session::eval_batch`. Buffers are non-overlapping except that `rms_norm`
//! explicitly supports in-place execution (`out == x`, used by QK-Norm in `Session::eval_batch`).
//! Apache-2.0, SebType.

use std::arch::x86_64::*;

use crate::format::{f32_to_fp16_scalar, ActQ8, BlockQ4_0, BlockQ4_0_4x8, BlockQ8_0, QUANT_GROUP};
use crate::kernels::{canon_pow2_scale, KernelOps};

const CANON_FP16_THRESHOLD: f32 = 32768.0;

#[inline]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn hsum256(v: __m256) -> f32 {
    let lo = _mm256_castps256_ps128(v);
    let hi = _mm256_extractf128_ps::<1>(v);
    let s = _mm_add_ps(lo, hi);
    let s = _mm_add_ps(s, _mm_movehl_ps(s, s));
    let s = _mm_add_ss(s, _mm_shuffle_ps::<0x55>(s, s));
    _mm_cvtss_f32(s)
}

#[inline]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn fp16_to_f32_hw(h: u16) -> f32 {
    _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(h as i32)))
}

#[inline]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn bias_lane0(v: i32) -> __m256i {
    _mm256_zextsi128_si256(_mm_cvtsi32_si128(v))
}

#[inline]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn set_m128i(hi: __m128i, lo: __m128i) -> __m256i {
    _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(lo), hi)
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn quantize_row_q8_avx2(x: *const f32, out: *mut ActQ8, cols: usize) {
    let nb = cols / QUANT_GROUP;
    let sign_mask = _mm256_set1_ps(-0.0f32);
    let c_min = _mm256_set1_ps(-127.0f32);
    let c_max = _mm256_set1_ps(127.0f32);
    let ones_u8 = _mm256_set1_epi8(1);
    let ones_16 = _mm256_set1_epi16(1);

    for b in 0..nb {
        let xb = x.add(b * QUANT_GROUP);
        let v0 = _mm256_loadu_ps(xb);
        let v1 = _mm256_loadu_ps(xb.add(8));
        let v2 = _mm256_loadu_ps(xb.add(16));
        let v3 = _mm256_loadu_ps(xb.add(24));

        let m01 = _mm256_max_ps(
            _mm256_andnot_ps(sign_mask, v0),
            _mm256_andnot_ps(sign_mask, v1),
        );
        let m23 = _mm256_max_ps(
            _mm256_andnot_ps(sign_mask, v2),
            _mm256_andnot_ps(sign_mask, v3),
        );
        let m = _mm256_max_ps(m01, m23);
        let m128 = _mm_max_ps(_mm256_castps256_ps128(m), _mm256_extractf128_ps::<1>(m));
        let m128 = _mm_max_ps(m128, _mm_movehl_ps(m128, m128));
        let m128 = _mm_max_ss(m128, _mm_shuffle_ps::<0x55>(m128, m128));
        let max_abs = _mm_cvtss_f32(m128);

        let d = max_abs / 127.0;
        let inv_d = if d > 0.0 { 1.0 / d } else { 0.0 };
        let dst = &mut *out.add(b);
        dst.d = d;

        let v_inv = _mm256_set1_ps(inv_d);
        let i0 = _mm256_cvtps_epi32(_mm256_min_ps(
            _mm256_max_ps(_mm256_mul_ps(v0, v_inv), c_min),
            c_max,
        ));
        let i1 = _mm256_cvtps_epi32(_mm256_min_ps(
            _mm256_max_ps(_mm256_mul_ps(v1, v_inv), c_min),
            c_max,
        ));
        let i2 = _mm256_cvtps_epi32(_mm256_min_ps(
            _mm256_max_ps(_mm256_mul_ps(v2, v_inv), c_min),
            c_max,
        ));
        let i3 = _mm256_cvtps_epi32(_mm256_min_ps(
            _mm256_max_ps(_mm256_mul_ps(v3, v_inv), c_min),
            c_max,
        ));

        let p0 = _mm_packs_epi32(
            _mm256_castsi256_si128(i0),
            _mm256_extracti128_si256::<1>(i0),
        );
        let p1 = _mm_packs_epi32(
            _mm256_castsi256_si128(i1),
            _mm256_extracti128_si256::<1>(i1),
        );
        let p2 = _mm_packs_epi32(
            _mm256_castsi256_si128(i2),
            _mm256_extracti128_si256::<1>(i2),
        );
        let p3 = _mm_packs_epi32(
            _mm256_castsi256_si128(i3),
            _mm256_extracti128_si256::<1>(i3),
        );

        let q_lo = _mm_packs_epi16(p0, p1);
        let q_hi = _mm_packs_epi16(p2, p3);
        let q_all = set_m128i(q_hi, q_lo);
        _mm256_store_si256(dst.qs.as_mut_ptr() as *mut __m256i, q_all);

        let s16 = _mm256_maddubs_epi16(ones_u8, q_all);
        let s32 = _mm256_madd_epi16(s16, ones_16);
        let s128 = _mm_add_epi32(
            _mm256_castsi256_si128(s32),
            _mm256_extracti128_si256::<1>(s32),
        );
        let s64 = _mm_add_epi32(s128, _mm_shuffle_epi32::<0b01_00_11_10>(s128));
        let s_final = _mm_add_epi32(s64, _mm_shuffle_epi32::<0b10_11_00_01>(s64));
        dst.neg8_sum = -8 * _mm_cvtsi128_si32(s_final);
    }
}

#[inline]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn unpack_q4_unsigned(qs: *const u8, mask_lo: __m128i) -> __m256i {
    let packed = _mm_loadu_si128(qs as *const __m128i);
    let lo = _mm_and_si128(packed, mask_lo);
    let hi = _mm_and_si128(_mm_srli_epi16::<4>(packed), mask_lo);
    set_m128i(hi, lo)
}

#[inline]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn fma_q4_block(
    u: __m256i,
    xq: __m256i,
    bias: __m256i,
    ones_16: __m256i,
    scale: f32,
    acc: __m256,
) -> __m256 {
    let p16 = _mm256_maddubs_epi16(u, xq);
    let p32 = _mm256_add_epi32(_mm256_madd_epi16(p16, ones_16), bias);
    _mm256_fmadd_ps(_mm256_cvtepi32_ps(p32), _mm256_set1_ps(scale), acc)
}

#[allow(clippy::too_many_arguments)]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn gemm_q4_0_4x8_avx2(
    w: *const BlockQ4_0_4x8,
    x: *const ActQ8,
    y: *mut f32,
    g_begin: usize,
    g_end: usize,
    total_rows: usize,
    nb: usize,
    m_count: usize,
) {
    let mask_lo = _mm_set1_epi8(0x0F);
    let ones_16 = _mm256_set1_epi16(1);

    for g in g_begin..g_end {
        let tile_row = w.add(g * nb);
        let r_base = g * 4;
        let mut m = 0usize;

        // 1 row x 8 tokens (8 YMM accumulators, 8x weight load & unpack reuse for M >= 8)
        while m + 7 < m_count {
            let x0 = x.add(m * nb);
            let x1 = x.add((m + 1) * nb);
            let x2 = x.add((m + 2) * nb);
            let x3 = x.add((m + 3) * nb);
            let x4 = x.add((m + 4) * nb);
            let x5 = x.add((m + 5) * nb);
            let x6 = x.add((m + 6) * nb);
            let x7 = x.add((m + 7) * nb);

            for r in 0..4 {
                let mut a0 = _mm256_setzero_ps();
                let mut a1 = _mm256_setzero_ps();
                let mut a2 = _mm256_setzero_ps();
                let mut a3 = _mm256_setzero_ps();
                let mut a4 = _mm256_setzero_ps();
                let mut a5 = _mm256_setzero_ps();
                let mut a6 = _mm256_setzero_ps();
                let mut a7 = _mm256_setzero_ps();

                for b in 0..nb {
                    let blk = &*tile_row.add(b);
                    let u = unpack_q4_unsigned(blk.qs[r].as_ptr(), mask_lo);
                    let wd = fp16_to_f32_hw(blk.scale_bits(r));

                    let b0 = &*x0.add(b);
                    a0 = fma_q4_block(
                        u,
                        _mm256_load_si256(b0.qs.as_ptr() as *const __m256i),
                        bias_lane0(b0.neg8_sum),
                        ones_16,
                        wd * b0.d,
                        a0,
                    );
                    let b1 = &*x1.add(b);
                    a1 = fma_q4_block(
                        u,
                        _mm256_load_si256(b1.qs.as_ptr() as *const __m256i),
                        bias_lane0(b1.neg8_sum),
                        ones_16,
                        wd * b1.d,
                        a1,
                    );
                    let b2 = &*x2.add(b);
                    a2 = fma_q4_block(
                        u,
                        _mm256_load_si256(b2.qs.as_ptr() as *const __m256i),
                        bias_lane0(b2.neg8_sum),
                        ones_16,
                        wd * b2.d,
                        a2,
                    );
                    let b3 = &*x3.add(b);
                    a3 = fma_q4_block(
                        u,
                        _mm256_load_si256(b3.qs.as_ptr() as *const __m256i),
                        bias_lane0(b3.neg8_sum),
                        ones_16,
                        wd * b3.d,
                        a3,
                    );
                    let b4 = &*x4.add(b);
                    a4 = fma_q4_block(
                        u,
                        _mm256_load_si256(b4.qs.as_ptr() as *const __m256i),
                        bias_lane0(b4.neg8_sum),
                        ones_16,
                        wd * b4.d,
                        a4,
                    );
                    let b5 = &*x5.add(b);
                    a5 = fma_q4_block(
                        u,
                        _mm256_load_si256(b5.qs.as_ptr() as *const __m256i),
                        bias_lane0(b5.neg8_sum),
                        ones_16,
                        wd * b5.d,
                        a5,
                    );
                    let b6 = &*x6.add(b);
                    a6 = fma_q4_block(
                        u,
                        _mm256_load_si256(b6.qs.as_ptr() as *const __m256i),
                        bias_lane0(b6.neg8_sum),
                        ones_16,
                        wd * b6.d,
                        a6,
                    );
                    let b7 = &*x7.add(b);
                    a7 = fma_q4_block(
                        u,
                        _mm256_load_si256(b7.qs.as_ptr() as *const __m256i),
                        bias_lane0(b7.neg8_sum),
                        ones_16,
                        wd * b7.d,
                        a7,
                    );
                }

                let row = r_base + r;
                *y.add(m * total_rows + row) = hsum256(a0);
                *y.add((m + 1) * total_rows + row) = hsum256(a1);
                *y.add((m + 2) * total_rows + row) = hsum256(a2);
                *y.add((m + 3) * total_rows + row) = hsum256(a3);
                *y.add((m + 4) * total_rows + row) = hsum256(a4);
                *y.add((m + 5) * total_rows + row) = hsum256(a5);
                *y.add((m + 6) * total_rows + row) = hsum256(a6);
                *y.add((m + 7) * total_rows + row) = hsum256(a7);
            }
            m += 8;
        }

        // 2 rows x 4 tokens (8 YMM accumulators, zero spills)
        while m + 3 < m_count {
            let x0 = x.add(m * nb);
            let x1 = x.add((m + 1) * nb);
            let x2 = x.add((m + 2) * nb);
            let x3 = x.add((m + 3) * nb);

            for r_half in (0..4).step_by(2) {
                let mut a00 = _mm256_setzero_ps();
                let mut a01 = _mm256_setzero_ps();
                let mut a02 = _mm256_setzero_ps();
                let mut a03 = _mm256_setzero_ps();
                let mut a10 = _mm256_setzero_ps();
                let mut a11 = _mm256_setzero_ps();
                let mut a12 = _mm256_setzero_ps();
                let mut a13 = _mm256_setzero_ps();

                for b in 0..nb {
                    let blk = &*tile_row.add(b);
                    let u0 = unpack_q4_unsigned(blk.qs[r_half].as_ptr(), mask_lo);
                    let u1 = unpack_q4_unsigned(blk.qs[r_half + 1].as_ptr(), mask_lo);
                    let wd0 = fp16_to_f32_hw(blk.scale_bits(r_half));
                    let wd1 = fp16_to_f32_hw(blk.scale_bits(r_half + 1));

                    let xb0 = &*x0.add(b);
                    let xq0 = _mm256_load_si256(xb0.qs.as_ptr() as *const __m256i);
                    let b0 = bias_lane0(xb0.neg8_sum);
                    a00 = fma_q4_block(u0, xq0, b0, ones_16, wd0 * xb0.d, a00);
                    a10 = fma_q4_block(u1, xq0, b0, ones_16, wd1 * xb0.d, a10);

                    let xb1 = &*x1.add(b);
                    let xq1 = _mm256_load_si256(xb1.qs.as_ptr() as *const __m256i);
                    let b1 = bias_lane0(xb1.neg8_sum);
                    a01 = fma_q4_block(u0, xq1, b1, ones_16, wd0 * xb1.d, a01);
                    a11 = fma_q4_block(u1, xq1, b1, ones_16, wd1 * xb1.d, a11);

                    let xb2 = &*x2.add(b);
                    let xq2 = _mm256_load_si256(xb2.qs.as_ptr() as *const __m256i);
                    let b2 = bias_lane0(xb2.neg8_sum);
                    a02 = fma_q4_block(u0, xq2, b2, ones_16, wd0 * xb2.d, a02);
                    a12 = fma_q4_block(u1, xq2, b2, ones_16, wd1 * xb2.d, a12);

                    let xb3 = &*x3.add(b);
                    let xq3 = _mm256_load_si256(xb3.qs.as_ptr() as *const __m256i);
                    let b3 = bias_lane0(xb3.neg8_sum);
                    a03 = fma_q4_block(u0, xq3, b3, ones_16, wd0 * xb3.d, a03);
                    a13 = fma_q4_block(u1, xq3, b3, ones_16, wd1 * xb3.d, a13);
                }

                let r = r_base + r_half;
                *y.add(m * total_rows + r) = hsum256(a00);
                *y.add((m + 1) * total_rows + r) = hsum256(a01);
                *y.add((m + 2) * total_rows + r) = hsum256(a02);
                *y.add((m + 3) * total_rows + r) = hsum256(a03);
                *y.add(m * total_rows + r + 1) = hsum256(a10);
                *y.add((m + 1) * total_rows + r + 1) = hsum256(a11);
                *y.add((m + 2) * total_rows + r + 1) = hsum256(a12);
                *y.add((m + 3) * total_rows + r + 1) = hsum256(a13);
            }
            m += 4;
        }

        // 4 rows x 2 tokens
        while m + 1 < m_count {
            let x0 = x.add(m * nb);
            let x1 = x.add((m + 1) * nb);
            let mut a00 = _mm256_setzero_ps();
            let mut a01 = _mm256_setzero_ps();
            let mut a10 = _mm256_setzero_ps();
            let mut a11 = _mm256_setzero_ps();
            let mut a20 = _mm256_setzero_ps();
            let mut a21 = _mm256_setzero_ps();
            let mut a30 = _mm256_setzero_ps();
            let mut a31 = _mm256_setzero_ps();

            for b in 0..nb {
                let blk = &*tile_row.add(b);
                let xb0 = &*x0.add(b);
                let xb1 = &*x1.add(b);
                let xq0 = _mm256_load_si256(xb0.qs.as_ptr() as *const __m256i);
                let b0 = bias_lane0(xb0.neg8_sum);
                let xq1 = _mm256_load_si256(xb1.qs.as_ptr() as *const __m256i);
                let b1 = bias_lane0(xb1.neg8_sum);

                let u0 = unpack_q4_unsigned(blk.qs[0].as_ptr(), mask_lo);
                let wd0 = fp16_to_f32_hw(blk.scale_bits(0));
                a00 = fma_q4_block(u0, xq0, b0, ones_16, wd0 * xb0.d, a00);
                a01 = fma_q4_block(u0, xq1, b1, ones_16, wd0 * xb1.d, a01);

                let u1 = unpack_q4_unsigned(blk.qs[1].as_ptr(), mask_lo);
                let wd1 = fp16_to_f32_hw(blk.scale_bits(1));
                a10 = fma_q4_block(u1, xq0, b0, ones_16, wd1 * xb0.d, a10);
                a11 = fma_q4_block(u1, xq1, b1, ones_16, wd1 * xb1.d, a11);

                let u2 = unpack_q4_unsigned(blk.qs[2].as_ptr(), mask_lo);
                let wd2 = fp16_to_f32_hw(blk.scale_bits(2));
                a20 = fma_q4_block(u2, xq0, b0, ones_16, wd2 * xb0.d, a20);
                a21 = fma_q4_block(u2, xq1, b1, ones_16, wd2 * xb1.d, a21);

                let u3 = unpack_q4_unsigned(blk.qs[3].as_ptr(), mask_lo);
                let wd3 = fp16_to_f32_hw(blk.scale_bits(3));
                a30 = fma_q4_block(u3, xq0, b0, ones_16, wd3 * xb0.d, a30);
                a31 = fma_q4_block(u3, xq1, b1, ones_16, wd3 * xb1.d, a31);
            }

            let y0 = y.add(m * total_rows + r_base);
            let y1 = y.add((m + 1) * total_rows + r_base);
            *y0.add(0) = hsum256(a00);
            *y0.add(1) = hsum256(a10);
            *y0.add(2) = hsum256(a20);
            *y0.add(3) = hsum256(a30);
            *y1.add(0) = hsum256(a01);
            *y1.add(1) = hsum256(a11);
            *y1.add(2) = hsum256(a21);
            *y1.add(3) = hsum256(a31);
            m += 2;
        }

        // 4 rows x 1 token (GEMV fast path)
        while m < m_count {
            let x0 = x.add(m * nb);
            let mut a0 = _mm256_setzero_ps();
            let mut a1 = _mm256_setzero_ps();
            let mut a2 = _mm256_setzero_ps();
            let mut a3 = _mm256_setzero_ps();

            for b in 0..nb {
                let blk = &*tile_row.add(b);
                let xb = &*x0.add(b);
                let xq = _mm256_load_si256(xb.qs.as_ptr() as *const __m256i);
                let b0 = bias_lane0(xb.neg8_sum);
                let xd = xb.d;

                a0 = fma_q4_block(
                    unpack_q4_unsigned(blk.qs[0].as_ptr(), mask_lo),
                    xq,
                    b0,
                    ones_16,
                    fp16_to_f32_hw(blk.scale_bits(0)) * xd,
                    a0,
                );
                a1 = fma_q4_block(
                    unpack_q4_unsigned(blk.qs[1].as_ptr(), mask_lo),
                    xq,
                    b0,
                    ones_16,
                    fp16_to_f32_hw(blk.scale_bits(1)) * xd,
                    a1,
                );
                a2 = fma_q4_block(
                    unpack_q4_unsigned(blk.qs[2].as_ptr(), mask_lo),
                    xq,
                    b0,
                    ones_16,
                    fp16_to_f32_hw(blk.scale_bits(2)) * xd,
                    a2,
                );
                a3 = fma_q4_block(
                    unpack_q4_unsigned(blk.qs[3].as_ptr(), mask_lo),
                    xq,
                    b0,
                    ones_16,
                    fp16_to_f32_hw(blk.scale_bits(3)) * xd,
                    a3,
                );
            }

            let y0 = y.add(m * total_rows + r_base);
            *y0.add(0) = hsum256(a0);
            *y0.add(1) = hsum256(a1);
            *y0.add(2) = hsum256(a2);
            *y0.add(3) = hsum256(a3);
            m += 1;
        }
    }
}

#[inline]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn fma_q8_block(
    wq: __m256i,
    aw: __m256i,
    xq: __m256i,
    ones_16: __m256i,
    scale: f32,
    acc: __m256,
) -> __m256 {
    let sy = _mm256_sign_epi8(xq, wq);
    let p16 = _mm256_maddubs_epi16(aw, sy);
    let p32 = _mm256_madd_epi16(p16, ones_16);
    _mm256_fmadd_ps(_mm256_cvtepi32_ps(p32), _mm256_set1_ps(scale), acc)
}

#[allow(clippy::too_many_arguments)]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn gemm_q8_0_avx2(
    w: *const BlockQ8_0,
    x: *const ActQ8,
    y: *mut f32,
    r_begin: usize,
    r_end: usize,
    total_rows: usize,
    nb: usize,
    m_count: usize,
) {
    let ones_16 = _mm256_set1_epi16(1);
    let mut r = r_begin;

    while r + 1 < r_end {
        let w0 = w.add(r * nb);
        let w1 = w.add((r + 1) * nb);
        let mut m = 0usize;

        while m + 7 < m_count {
            let xm = [
                x.add(m * nb),
                x.add((m + 1) * nb),
                x.add((m + 2) * nb),
                x.add((m + 3) * nb),
                x.add((m + 4) * nb),
                x.add((m + 5) * nb),
                x.add((m + 6) * nb),
                x.add((m + 7) * nb),
            ];
            for rr in 0..2 {
                let wr = if rr == 0 { w0 } else { w1 };
                let mut a0 = _mm256_setzero_ps();
                let mut a1 = _mm256_setzero_ps();
                let mut a2 = _mm256_setzero_ps();
                let mut a3 = _mm256_setzero_ps();
                let mut a4 = _mm256_setzero_ps();
                let mut a5 = _mm256_setzero_ps();
                let mut a6 = _mm256_setzero_ps();
                let mut a7 = _mm256_setzero_ps();
                for b in 0..nb {
                    let wb = &*wr.add(b);
                    let wq = _mm256_loadu_si256(wb.qs.as_ptr() as *const __m256i);
                    let aw = _mm256_sign_epi8(wq, wq);
                    let wd = fp16_to_f32_hw(wb.scale_bits());

                    let b0 = &*xm[0].add(b);
                    a0 = fma_q8_block(
                        wq,
                        aw,
                        _mm256_load_si256(b0.qs.as_ptr() as *const __m256i),
                        ones_16,
                        wd * b0.d,
                        a0,
                    );
                    let b1 = &*xm[1].add(b);
                    a1 = fma_q8_block(
                        wq,
                        aw,
                        _mm256_load_si256(b1.qs.as_ptr() as *const __m256i),
                        ones_16,
                        wd * b1.d,
                        a1,
                    );
                    let b2 = &*xm[2].add(b);
                    a2 = fma_q8_block(
                        wq,
                        aw,
                        _mm256_load_si256(b2.qs.as_ptr() as *const __m256i),
                        ones_16,
                        wd * b2.d,
                        a2,
                    );
                    let b3 = &*xm[3].add(b);
                    a3 = fma_q8_block(
                        wq,
                        aw,
                        _mm256_load_si256(b3.qs.as_ptr() as *const __m256i),
                        ones_16,
                        wd * b3.d,
                        a3,
                    );
                    let b4 = &*xm[4].add(b);
                    a4 = fma_q8_block(
                        wq,
                        aw,
                        _mm256_load_si256(b4.qs.as_ptr() as *const __m256i),
                        ones_16,
                        wd * b4.d,
                        a4,
                    );
                    let b5 = &*xm[5].add(b);
                    a5 = fma_q8_block(
                        wq,
                        aw,
                        _mm256_load_si256(b5.qs.as_ptr() as *const __m256i),
                        ones_16,
                        wd * b5.d,
                        a5,
                    );
                    let b6 = &*xm[6].add(b);
                    a6 = fma_q8_block(
                        wq,
                        aw,
                        _mm256_load_si256(b6.qs.as_ptr() as *const __m256i),
                        ones_16,
                        wd * b6.d,
                        a6,
                    );
                    let b7 = &*xm[7].add(b);
                    a7 = fma_q8_block(
                        wq,
                        aw,
                        _mm256_load_si256(b7.qs.as_ptr() as *const __m256i),
                        ones_16,
                        wd * b7.d,
                        a7,
                    );
                }
                let row = r + rr;
                *y.add(m * total_rows + row) = hsum256(a0);
                *y.add((m + 1) * total_rows + row) = hsum256(a1);
                *y.add((m + 2) * total_rows + row) = hsum256(a2);
                *y.add((m + 3) * total_rows + row) = hsum256(a3);
                *y.add((m + 4) * total_rows + row) = hsum256(a4);
                *y.add((m + 5) * total_rows + row) = hsum256(a5);
                *y.add((m + 6) * total_rows + row) = hsum256(a6);
                *y.add((m + 7) * total_rows + row) = hsum256(a7);
            }
            m += 8;
        }

        while m + 3 < m_count {
            let x0 = x.add(m * nb);
            let x1 = x.add((m + 1) * nb);
            let x2 = x.add((m + 2) * nb);
            let x3 = x.add((m + 3) * nb);
            let mut a00 = _mm256_setzero_ps();
            let mut a01 = _mm256_setzero_ps();
            let mut a02 = _mm256_setzero_ps();
            let mut a03 = _mm256_setzero_ps();
            let mut a10 = _mm256_setzero_ps();
            let mut a11 = _mm256_setzero_ps();
            let mut a12 = _mm256_setzero_ps();
            let mut a13 = _mm256_setzero_ps();

            for b in 0..nb {
                let wb0 = &*w0.add(b);
                let wq0 = _mm256_loadu_si256(wb0.qs.as_ptr() as *const __m256i);
                let aw0 = _mm256_sign_epi8(wq0, wq0);
                let wd0 = fp16_to_f32_hw(wb0.scale_bits());

                let wb1 = &*w1.add(b);
                let wq1 = _mm256_loadu_si256(wb1.qs.as_ptr() as *const __m256i);
                let aw1 = _mm256_sign_epi8(wq1, wq1);
                let wd1 = fp16_to_f32_hw(wb1.scale_bits());

                let xb0 = &*x0.add(b);
                let xq0 = _mm256_load_si256(xb0.qs.as_ptr() as *const __m256i);
                a00 = fma_q8_block(wq0, aw0, xq0, ones_16, wd0 * xb0.d, a00);
                a10 = fma_q8_block(wq1, aw1, xq0, ones_16, wd1 * xb0.d, a10);

                let xb1 = &*x1.add(b);
                let xq1 = _mm256_load_si256(xb1.qs.as_ptr() as *const __m256i);
                a01 = fma_q8_block(wq0, aw0, xq1, ones_16, wd0 * xb1.d, a01);
                a11 = fma_q8_block(wq1, aw1, xq1, ones_16, wd1 * xb1.d, a11);

                let xb2 = &*x2.add(b);
                let xq2 = _mm256_load_si256(xb2.qs.as_ptr() as *const __m256i);
                a02 = fma_q8_block(wq0, aw0, xq2, ones_16, wd0 * xb2.d, a02);
                a12 = fma_q8_block(wq1, aw1, xq2, ones_16, wd1 * xb2.d, a12);

                let xb3 = &*x3.add(b);
                let xq3 = _mm256_load_si256(xb3.qs.as_ptr() as *const __m256i);
                a03 = fma_q8_block(wq0, aw0, xq3, ones_16, wd0 * xb3.d, a03);
                a13 = fma_q8_block(wq1, aw1, xq3, ones_16, wd1 * xb3.d, a13);
            }
            *y.add(m * total_rows + r) = hsum256(a00);
            *y.add((m + 1) * total_rows + r) = hsum256(a01);
            *y.add((m + 2) * total_rows + r) = hsum256(a02);
            *y.add((m + 3) * total_rows + r) = hsum256(a03);
            *y.add(m * total_rows + r + 1) = hsum256(a10);
            *y.add((m + 1) * total_rows + r + 1) = hsum256(a11);
            *y.add((m + 2) * total_rows + r + 1) = hsum256(a12);
            *y.add((m + 3) * total_rows + r + 1) = hsum256(a13);
            m += 4;
        }

        while m < m_count {
            let x0 = x.add(m * nb);
            let mut a0 = _mm256_setzero_ps();
            let mut a1 = _mm256_setzero_ps();
            for b in 0..nb {
                let xb = &*x0.add(b);
                let xq = _mm256_load_si256(xb.qs.as_ptr() as *const __m256i);
                let xd = xb.d;

                let wb0 = &*w0.add(b);
                let wq0 = _mm256_loadu_si256(wb0.qs.as_ptr() as *const __m256i);
                a0 = fma_q8_block(
                    wq0,
                    _mm256_sign_epi8(wq0, wq0),
                    xq,
                    ones_16,
                    fp16_to_f32_hw(wb0.scale_bits()) * xd,
                    a0,
                );

                let wb1 = &*w1.add(b);
                let wq1 = _mm256_loadu_si256(wb1.qs.as_ptr() as *const __m256i);
                a1 = fma_q8_block(
                    wq1,
                    _mm256_sign_epi8(wq1, wq1),
                    xq,
                    ones_16,
                    fp16_to_f32_hw(wb1.scale_bits()) * xd,
                    a1,
                );
            }
            *y.add(m * total_rows + r) = hsum256(a0);
            *y.add(m * total_rows + r + 1) = hsum256(a1);
            m += 1;
        }
        r += 2;
    }

    // Odd trailing row (e.g., vocab_size = 6587)
    while r < r_end {
        let w0 = w.add(r * nb);
        for m in 0..m_count {
            let x0 = x.add(m * nb);
            let mut a0 = _mm256_setzero_ps();
            for b in 0..nb {
                let wb0 = &*w0.add(b);
                let xb = &*x0.add(b);
                let wq0 = _mm256_loadu_si256(wb0.qs.as_ptr() as *const __m256i);
                let xq = _mm256_load_si256(xb.qs.as_ptr() as *const __m256i);
                a0 = fma_q8_block(
                    wq0,
                    _mm256_sign_epi8(wq0, wq0),
                    xq,
                    ones_16,
                    fp16_to_f32_hw(wb0.scale_bits()) * xb.d,
                    a0,
                );
            }
            *y.add(m * total_rows + r) = hsum256(a0);
        }
        r += 1;
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn dequant_q8_0_row_avx2(w: *const BlockQ8_0, out: *mut f32, nb: usize) {
    for b in 0..nb {
        let wb = &*w.add(b);
        let vd = _mm256_set1_ps(fp16_to_f32_hw(wb.scale_bits()));
        let qs = wb.qs.as_ptr();
        let dst = out.add(b * QUANT_GROUP);
        let mut k = 0usize;
        while k < 32 {
            let q8 = _mm_loadl_epi64(qs.add(k) as *const __m128i);
            let q32 = _mm256_cvtepi8_epi32(q8);
            _mm256_storeu_ps(dst.add(k), _mm256_mul_ps(_mm256_cvtepi32_ps(q32), vd));
            k += 8;
        }
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn dequant_q4_0_row_avx2(w: *const BlockQ4_0, out: *mut f32, nb: usize) {
    let mask_lo = _mm_set1_epi8(0x0F);
    let off8 = _mm_set1_epi8(8);
    for b in 0..nb {
        let wb = &*w.add(b);
        let vd = _mm256_set1_ps(fp16_to_f32_hw(wb.scale_bits()));
        let packed = _mm_loadu_si128(wb.qs.as_ptr() as *const __m128i);
        let lo = _mm_sub_epi8(_mm_and_si128(packed, mask_lo), off8);
        let hi = _mm_sub_epi8(_mm_and_si128(_mm_srli_epi16::<4>(packed), mask_lo), off8);
        let dst = out.add(b * QUANT_GROUP);
        _mm256_storeu_ps(
            dst,
            _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(lo)), vd),
        );
        _mm256_storeu_ps(
            dst.add(8),
            _mm256_mul_ps(
                _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_srli_si128::<8>(lo))),
                vd,
            ),
        );
        _mm256_storeu_ps(
            dst.add(16),
            _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(hi)), vd),
        );
        _mm256_storeu_ps(
            dst.add(24),
            _mm256_mul_ps(
                _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_srli_si128::<8>(hi))),
                vd,
            ),
        );
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn rms_norm_avx2(x: *const f32, weight: *const f32, out: *mut f32, n: usize, eps: f32) {
    let mut acc = _mm256_setzero_ps();
    let mut i = 0usize;
    while i + 7 < n {
        let v = _mm256_loadu_ps(x.add(i));
        acc = _mm256_fmadd_ps(v, v, acc);
        i += 8;
    }
    let mut ss = hsum256(acc);
    while i < n {
        let v = *x.add(i);
        ss += v * v;
        i += 1;
    }
    let inv_rms = 1.0 / (ss / (n as f32) + eps).sqrt();
    let v_inv = _mm256_set1_ps(inv_rms);
    i = 0;
    while i + 7 < n {
        let v = _mm256_loadu_ps(x.add(i));
        let w = _mm256_loadu_ps(weight.add(i));
        _mm256_storeu_ps(out.add(i), _mm256_mul_ps(_mm256_mul_ps(v, v_inv), w));
        i += 8;
    }
    while i < n {
        *out.add(i) = *x.add(i) * inv_rms * *weight.add(i);
        i += 1;
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn dot_f32_f16_avx2(a: *const f32, b: *const u16, n: usize) -> f32 {
    let mut acc = _mm256_setzero_ps();
    let mut i = 0usize;
    while i + 7 < n {
        let va = _mm256_loadu_ps(a.add(i));
        let vb = _mm256_cvtph_ps(_mm_loadu_si128(b.add(i) as *const __m128i));
        acc = _mm256_fmadd_ps(va, vb, acc);
        i += 8;
    }
    let mut sum = hsum256(acc);
    while i < n {
        sum += *a.add(i) * fp16_to_f32_hw(*b.add(i));
        i += 1;
    }
    sum
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn axpy_f32_f16_avx2(out: *mut f32, v: *const u16, scale: f32, n: usize) {
    let vs = _mm256_set1_ps(scale);
    let mut i = 0usize;
    while i + 7 < n {
        let vo = _mm256_loadu_ps(out.add(i));
        let vv = _mm256_cvtph_ps(_mm_loadu_si128(v.add(i) as *const __m128i));
        _mm256_storeu_ps(out.add(i), _mm256_fmadd_ps(vs, vv, vo));
        i += 8;
    }
    while i < n {
        *out.add(i) += scale * fp16_to_f32_hw(*v.add(i));
        i += 1;
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn f32_to_fp16_row_avx2(src: *const f32, dst: *mut u16, n: usize) {
    let mut i = 0usize;
    while i + 7 < n {
        let h = _mm256_cvtps_ph::<_MM_FROUND_TO_NEAREST_INT>(_mm256_loadu_ps(src.add(i)));
        _mm_storeu_si128(dst.add(i) as *mut __m128i, h);
        i += 8;
    }
    while i < n {
        *dst.add(i) = f32_to_fp16_scalar(*src.add(i));
        i += 1;
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn f32_to_scaled_fp16_row_avx2(src: *const f32, dst: *mut u16, n: usize) -> f32 {
    let sign_mask = _mm256_set1_ps(-0.0f32);
    let mut vmax = _mm256_setzero_ps();
    let mut i = 0usize;
    while i + 7 < n {
        let a = _mm256_andnot_ps(sign_mask, _mm256_loadu_ps(src.add(i)));
        vmax = _mm256_max_ps(vmax, a);
        i += 8;
    }
    let hi = _mm256_extractf128_ps::<1>(vmax);
    let m4 = _mm_max_ps(_mm256_castps256_ps128(vmax), hi);
    let m4 = _mm_max_ps(m4, _mm_movehl_ps(m4, m4));
    let m4 = _mm_max_ss(m4, _mm_shuffle_ps::<1>(m4, m4));
    let mut max_abs = _mm_cvtss_f32(m4);
    while i < n {
        let a = (*src.add(i)).abs();
        if a > max_abs {
            max_abs = a;
        }
        i += 1;
    }
    if !max_abs.is_finite() || max_abs <= CANON_FP16_THRESHOLD {
        f32_to_fp16_row_avx2(src, dst, n);
        return 1.0;
    }
    let (scale, inv_scale) = canon_pow2_scale(max_abs);
    let v_inv = _mm256_set1_ps(inv_scale);
    i = 0;
    while i + 7 < n {
        let scaled = _mm256_mul_ps(_mm256_loadu_ps(src.add(i)), v_inv);
        let h = _mm256_cvtps_ph::<_MM_FROUND_TO_NEAREST_INT>(scaled);
        _mm_storeu_si128(dst.add(i) as *mut __m128i, h);
        i += 8;
    }
    while i < n {
        *dst.add(i) = f32_to_fp16_scalar(*src.add(i) * inv_scale);
        i += 1;
    }
    scale
}

#[allow(clippy::too_many_arguments)]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn canon_conv_add_avx2(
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
        while d + 7 < n {
            let vx = _mm256_loadu_ps(xm.add(d));
            let res = _mm256_fmadd_ps(_mm256_loadu_ps(w3.add(d)), vx, vx);
            _mm256_storeu_ps(xm.add(d), res);
            d += 8;
        }
        while d < n {
            let v = *xm.add(d);
            *xm.add(d) = (*w3.add(d)).mul_add(v, v);
            d += 1;
        }
        return;
    }
    let vs1 = _mm256_set1_ps(s1);
    let vs2 = _mm256_set1_ps(s2);
    let vs3 = _mm256_set1_ps(s3);
    if !x1.is_null() && !x2.is_null() && !x3.is_null() {
        while d + 7 < n {
            let vx = _mm256_loadu_ps(xm.add(d));
            let mut vy = _mm256_mul_ps(_mm256_loadu_ps(w3.add(d)), vx);
            let v1 = _mm256_mul_ps(
                _mm256_cvtph_ps(_mm_loadu_si128(x1.add(d) as *const __m128i)),
                vs1,
            );
            vy = _mm256_fmadd_ps(_mm256_loadu_ps(w2.add(d)), v1, vy);
            let v2 = _mm256_mul_ps(
                _mm256_cvtph_ps(_mm_loadu_si128(x2.add(d) as *const __m128i)),
                vs2,
            );
            vy = _mm256_fmadd_ps(_mm256_loadu_ps(w1.add(d)), v2, vy);
            let v3 = _mm256_mul_ps(
                _mm256_cvtph_ps(_mm_loadu_si128(x3.add(d) as *const __m128i)),
                vs3,
            );
            vy = _mm256_fmadd_ps(_mm256_loadu_ps(w0.add(d)), v3, vy);
            _mm256_storeu_ps(xm.add(d), _mm256_add_ps(vx, vy));
            d += 8;
        }
    } else {
        while d + 7 < n {
            let vx = _mm256_loadu_ps(xm.add(d));
            let mut vy = _mm256_mul_ps(_mm256_loadu_ps(w3.add(d)), vx);
            if !x1.is_null() {
                let v1 = _mm256_mul_ps(
                    _mm256_cvtph_ps(_mm_loadu_si128(x1.add(d) as *const __m128i)),
                    vs1,
                );
                vy = _mm256_fmadd_ps(_mm256_loadu_ps(w2.add(d)), v1, vy);
            }
            if !x2.is_null() {
                let v2 = _mm256_mul_ps(
                    _mm256_cvtph_ps(_mm_loadu_si128(x2.add(d) as *const __m128i)),
                    vs2,
                );
                vy = _mm256_fmadd_ps(_mm256_loadu_ps(w1.add(d)), v2, vy);
            }
            if !x3.is_null() {
                let v3 = _mm256_mul_ps(
                    _mm256_cvtph_ps(_mm_loadu_si128(x3.add(d) as *const __m128i)),
                    vs3,
                );
                vy = _mm256_fmadd_ps(_mm256_loadu_ps(w0.add(d)), v3, vy);
            }
            _mm256_storeu_ps(xm.add(d), _mm256_add_ps(vx, vy));
            d += 8;
        }
    }
    while d < n {
        let mut y = *w3.add(d) * *xm.add(d);
        if !x1.is_null() {
            y += *w2.add(d) * (fp16_to_f32_hw(*x1.add(d)) * s1);
        }
        if !x2.is_null() {
            y += *w1.add(d) * (fp16_to_f32_hw(*x2.add(d)) * s2);
        }
        if !x3.is_null() {
            y += *w0.add(d) * (fp16_to_f32_hw(*x3.add(d)) * s3);
        }
        *xm.add(d) += y;
        d += 1;
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn matvec_f32_avx2(w: *const f32, x: *const f32, y: *mut f32, rows: usize, cols: usize) {
    let mut r = 0usize;
    while r + 3 < rows {
        let w0 = w.add(r * cols);
        let w1 = w.add((r + 1) * cols);
        let w2 = w.add((r + 2) * cols);
        let w3 = w.add((r + 3) * cols);
        let mut a0 = _mm256_setzero_ps();
        let mut a1 = _mm256_setzero_ps();
        let mut a2 = _mm256_setzero_ps();
        let mut a3 = _mm256_setzero_ps();
        let mut k = 0usize;
        while k + 7 < cols {
            let vx = _mm256_loadu_ps(x.add(k));
            a0 = _mm256_fmadd_ps(_mm256_loadu_ps(w0.add(k)), vx, a0);
            a1 = _mm256_fmadd_ps(_mm256_loadu_ps(w1.add(k)), vx, a1);
            a2 = _mm256_fmadd_ps(_mm256_loadu_ps(w2.add(k)), vx, a2);
            a3 = _mm256_fmadd_ps(_mm256_loadu_ps(w3.add(k)), vx, a3);
            k += 8;
        }
        let mut s0 = hsum256(a0);
        let mut s1 = hsum256(a1);
        let mut s2 = hsum256(a2);
        let mut s3 = hsum256(a3);
        while k < cols {
            let xv = *x.add(k);
            s0 += *w0.add(k) * xv;
            s1 += *w1.add(k) * xv;
            s2 += *w2.add(k) * xv;
            s3 += *w3.add(k) * xv;
            k += 1;
        }
        *y.add(r) = s0;
        *y.add(r + 1) = s1;
        *y.add(r + 2) = s2;
        *y.add(r + 3) = s3;
        r += 4;
    }
    while r < rows {
        let w0 = w.add(r * cols);
        let mut a0 = _mm256_setzero_ps();
        let mut k = 0usize;
        while k + 7 < cols {
            a0 = _mm256_fmadd_ps(_mm256_loadu_ps(w0.add(k)), _mm256_loadu_ps(x.add(k)), a0);
            k += 8;
        }
        let mut s0 = hsum256(a0);
        while k < cols {
            s0 += *w0.add(k) * *x.add(k);
            k += 1;
        }
        *y.add(r) = s0;
        r += 1;
    }
}

#[inline]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn fast_exp_avx2(x: __m256) -> __m256 {
    let x = _mm256_max_ps(
        _mm256_min_ps(x, _mm256_set1_ps(88.0)),
        _mm256_set1_ps(-87.0),
    );
    let inv_ln2 = _mm256_set1_ps(std::f32::consts::LOG2_E);
    let fx = _mm256_round_ps::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(_mm256_mul_ps(
        x, inv_ln2,
    ));
    // Full 48-bit FMA Cody-Waite range reduction: LN2_HI = f32::consts::LN_2, LN2_LO = ln(2) - LN2_HI.
    let r = _mm256_fnmadd_ps(fx, _mm256_set1_ps(std::f32::consts::LN_2), x);
    let r = _mm256_fnmadd_ps(fx, _mm256_set1_ps(-1.904_654_2e-9_f32), r);

    // Degree-7 Horner on [-ln(2)/2, ln(2)/2]: <= 1 ULP max error.
    let one = _mm256_set1_ps(1.0);
    let mut p = _mm256_fmadd_ps(
        _mm256_set1_ps(1.984_127e-4_f32),
        r,
        _mm256_set1_ps(1.388_888_9e-3_f32),
    );
    p = _mm256_fmadd_ps(p, r, _mm256_set1_ps(8.333_334e-3_f32));
    p = _mm256_fmadd_ps(p, r, _mm256_set1_ps(4.166_666_8e-2_f32));
    p = _mm256_fmadd_ps(p, r, _mm256_set1_ps(1.666_666_7e-1_f32));
    p = _mm256_fmadd_ps(p, r, _mm256_set1_ps(0.5_f32));
    p = _mm256_fmadd_ps(p, r, one);
    p = _mm256_fmadd_ps(p, r, one);

    let n = _mm256_cvtps_epi32(fx);
    let pow2n = _mm256_castsi256_ps(_mm256_slli_epi32::<23>(_mm256_add_epi32(
        n,
        _mm256_set1_epi32(127),
    )));
    _mm256_mul_ps(p, pow2n)
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn swiglu_f32_avx2(gate: *const f32, up: *const f32, out: *mut f32, n: usize) {
    // Keep exact libm `expf` on x86_64 so Q8 activation rounding stays bit-exact with the
    // reference x86_64 glibc scores (`1e-4` parity test); per-token parallelism across `m`
    // eliminates the single-threaded bottleneck.
    for i in 0..n {
        let g = *gate.add(i);
        *out.add(i) = (g / (1.0 + (-g).exp())) * *up.add(i);
    }
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn softmax_inplace_avx2(scores: *mut f32, n: usize, max_score: f32) {
    let mut sum_exp = 0.0f32;
    for i in 0..n {
        let w = (*scores.add(i) - max_score).exp();
        *scores.add(i) = w;
        sum_exp += w;
    }
    let inv_sum = 1.0 / sum_exp;
    let vinv = _mm256_set1_ps(inv_sum);
    let mut i = 0usize;
    while i + 7 < n {
        _mm256_storeu_ps(
            scores.add(i),
            _mm256_mul_ps(_mm256_loadu_ps(scores.add(i)), vinv),
        );
        i += 8;
    }
    while i < n {
        *scores.add(i) *= inv_sum;
        i += 1;
    }
}

#[inline]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn max_slice_avx2(ptr: *const f32, len: usize, init: f32) -> f32 {
    let mut m0 = _mm256_set1_ps(init);
    let mut m1 = _mm256_set1_ps(init);
    let mut i = 0usize;
    while i + 15 < len {
        m0 = _mm256_max_ps(m0, _mm256_loadu_ps(ptr.add(i)));
        m1 = _mm256_max_ps(m1, _mm256_loadu_ps(ptr.add(i + 8)));
        i += 16;
    }
    m0 = _mm256_max_ps(m0, m1);
    while i + 7 < len {
        m0 = _mm256_max_ps(m0, _mm256_loadu_ps(ptr.add(i)));
        i += 8;
    }
    let hi = _mm256_extractf128_ps::<1>(m0);
    let m4 = _mm_max_ps(_mm256_castps256_ps128(m0), hi);
    let m4 = _mm_max_ps(m4, _mm_movehl_ps(m4, m4));
    let m4 = _mm_max_ss(m4, _mm_shuffle_ps::<1>(m4, m4));
    let mut top = _mm_cvtss_f32(m4);
    while i < len {
        let v = *ptr.add(i);
        if v > top {
            top = v;
        }
        i += 1;
    }
    top
}

#[inline]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn sum_exp_cutoff_avx2(ptr: *const f32, len: usize, top: f32, cutoff: f32) -> f32 {
    let vtop = _mm256_set1_ps(top);
    let vcut = _mm256_set1_ps(cutoff);
    let mut vsum = _mm256_setzero_ps();
    let mut i = 0usize;
    while i + 7 < len {
        let v = _mm256_loadu_ps(ptr.add(i));
        let mask = _mm256_cmp_ps::<_CMP_GT_OQ>(v, vcut);
        if _mm256_movemask_ps(mask) != 0 {
            let e = fast_exp_avx2(_mm256_sub_ps(_mm256_max_ps(v, vcut), vtop));
            vsum = _mm256_add_ps(vsum, _mm256_and_ps(e, mask));
        }
        i += 8;
    }
    let mut sum = hsum256(vsum);
    while i < len {
        let v = *ptr.add(i);
        if v > cutoff {
            sum += (v - top).exp();
        }
        i += 1;
    }
    sum
}

#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn log_norm_f32_avx2(
    logits: *const f32,
    n: usize,
    skip_idx: usize,
    cutoff_delta: f32,
) -> f32 {
    let split = skip_idx.min(n);
    let mut top = max_slice_avx2(logits, split, f32::NEG_INFINITY);
    if split < n {
        top = max_slice_avx2(logits.add(split + 1), n - split - 1, top);
    }
    let cutoff = top - cutoff_delta;
    let mut sum = sum_exp_cutoff_avx2(logits, split, top, cutoff);
    if split < n {
        sum += sum_exp_cutoff_avx2(logits.add(split + 1), n - split - 1, top, cutoff);
    }
    top + sum.ln()
}

static AVX2_OPS: KernelOps = KernelOps {
    name: "avx2+fma+f16c",
    quantize_row_q8: quantize_row_q8_avx2,
    gemm_q4_0_4x8: gemm_q4_0_4x8_avx2,
    gemm_q8_0: gemm_q8_0_avx2,
    dequant_q8_0_row: dequant_q8_0_row_avx2,
    dequant_q4_0_row: dequant_q4_0_row_avx2,
    rms_norm: rms_norm_avx2,
    dot_f32_f16: dot_f32_f16_avx2,
    axpy_f32_f16: axpy_f32_f16_avx2,
    f32_to_fp16: f32_to_fp16_row_avx2,
    f32_to_scaled_fp16: f32_to_scaled_fp16_row_avx2,
    canon_conv_add: canon_conv_add_avx2,
    matvec_f32: matvec_f32_avx2,
    swiglu_f32: swiglu_f32_avx2,
    softmax_inplace: softmax_inplace_avx2,
    log_norm_f32: log_norm_f32_avx2,
};

pub(crate) fn avx2_kernels() -> &'static KernelOps {
    &AVX2_OPS
}
