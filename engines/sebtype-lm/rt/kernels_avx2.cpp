// SebType zero-dependency inference runtime (sebtype-rt): x86-64 AVX2 + FMA + F16C kernels.
// Compiled in an isolated TU with -mavx2 -mfma -mf16c (or /arch:AVX2) and dispatched at runtime via CPUID.
// Apache-2.0, SebType.
#if defined(__x86_64__) || defined(_M_X64)

#include "sblm_kernels.h"

#include <immintrin.h>

#include <cmath>
#include <cstdint>

namespace sblm {
namespace {

inline float hsum256(__m256 v) {
    const __m128 lo = _mm256_castps256_ps128(v);
    const __m128 hi = _mm256_extractf128_ps(v, 1);
    __m128 s = _mm_add_ps(lo, hi);
    s = _mm_add_ps(s, _mm_movehl_ps(s, s));
    s = _mm_add_ss(s, _mm_shuffle_ps(s, s, 0x55));
    return _mm_cvtss_f32(s);
}

inline float fp16ToF32Hw(uint16_t h) {
    return _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(static_cast<int>(h))));
}

// Guaranteed zero upper 128 bits across GCC, Clang, and MSVC.
inline __m256i biasLane0(int32_t v) {
    return _mm256_zextsi128_si256(_mm_cvtsi32_si128(v));
}

void quantizeRowQ8Avx2(const float *x, ActQ8 *out, int cols) {
    const int nb = cols / kQuantGroup;
    const __m256 signMask = _mm256_set1_ps(-0.0f);
    const __m256 cMin = _mm256_set1_ps(-127.0f);
    const __m256 cMax = _mm256_set1_ps(127.0f);
    const __m256i onesU8 = _mm256_set1_epi8(1);
    const __m256i ones16 = _mm256_set1_epi16(1);

    for (int b = 0; b < nb; ++b) {
        const float *xb = x + b * kQuantGroup;
        const __m256 v0 = _mm256_loadu_ps(xb + 0);
        const __m256 v1 = _mm256_loadu_ps(xb + 8);
        const __m256 v2 = _mm256_loadu_ps(xb + 16);
        const __m256 v3 = _mm256_loadu_ps(xb + 24);

        __m256 m01 = _mm256_max_ps(_mm256_andnot_ps(signMask, v0), _mm256_andnot_ps(signMask, v1));
        __m256 m23 = _mm256_max_ps(_mm256_andnot_ps(signMask, v2), _mm256_andnot_ps(signMask, v3));
        __m256 m = _mm256_max_ps(m01, m23);
        __m128 m128 = _mm_max_ps(_mm256_castps256_ps128(m), _mm256_extractf128_ps(m, 1));
        m128 = _mm_max_ps(m128, _mm_movehl_ps(m128, m128));
        m128 = _mm_max_ss(m128, _mm_shuffle_ps(m128, m128, 0x55));
        const float maxAbs = _mm_cvtss_f32(m128);

        const float d = maxAbs / 127.0f;
        const float invD = (d > 0.0f) ? (1.0f / d) : 0.0f;
        out[b].d = d;

        const __m256 vInv = _mm256_set1_ps(invD);
        // Round to nearest even (matching std::lrintf under default rounding mode) and clamp [-127, 127]
        const __m256i i0 = _mm256_cvtps_epi32(_mm256_min_ps(_mm256_max_ps(_mm256_mul_ps(v0, vInv), cMin), cMax));
        const __m256i i1 = _mm256_cvtps_epi32(_mm256_min_ps(_mm256_max_ps(_mm256_mul_ps(v1, vInv), cMin), cMax));
        const __m256i i2 = _mm256_cvtps_epi32(_mm256_min_ps(_mm256_max_ps(_mm256_mul_ps(v2, vInv), cMin), cMax));
        const __m256i i3 = _mm256_cvtps_epi32(_mm256_min_ps(_mm256_max_ps(_mm256_mul_ps(v3, vInv), cMin), cMax));

        // Pack 32-bit -> 16-bit -> 8-bit while preserving linear lane order across 128-bit lanes
        const __m128i p0 = _mm_packs_epi32(_mm256_castsi256_si128(i0), _mm256_extracti128_si256(i0, 1));
        const __m128i p1 = _mm_packs_epi32(_mm256_castsi256_si128(i1), _mm256_extracti128_si256(i1, 1));
        const __m128i p2 = _mm_packs_epi32(_mm256_castsi256_si128(i2), _mm256_extracti128_si256(i2, 1));
        const __m128i p3 = _mm_packs_epi32(_mm256_castsi256_si128(i3), _mm256_extracti128_si256(i3, 1));

        const __m128i qLo = _mm_packs_epi16(p0, p1);
        const __m128i qHi = _mm_packs_epi16(p2, p3);
        const __m256i qAll = _mm256_set_m128i(qHi, qLo);
        _mm256_store_si256(reinterpret_cast<__m256i *>(out[b].qs), qAll);

        // Sum all 32 int8 values using unsigned 1 * signed q -> int16 -> int32
        const __m256i s16 = _mm256_maddubs_epi16(onesU8, qAll);
        const __m256i s32 = _mm256_madd_epi16(s16, ones16);
        const __m128i s128 = _mm_add_epi32(_mm256_castsi256_si128(s32), _mm256_extracti128_si256(s32, 1));
        const __m128i s64 = _mm_add_epi32(s128, _mm_shuffle_epi32(s128, _MM_SHUFFLE(1, 0, 3, 2)));
        const __m128i sFinal = _mm_add_epi32(s64, _mm_shuffle_epi32(s64, _MM_SHUFFLE(2, 3, 0, 1)));
        out[b].neg8_sum = -8 * _mm_cvtsi128_si32(sFinal);
    }
}

// Helper: unpack 16 packed bytes -> 32 unsigned nibbles in [0, 15]
inline __m256i unpackQ4Unsigned(const uint8_t *qs, __m128i maskLo) {
    const __m128i packed = _mm_loadu_si128(reinterpret_cast<const __m128i *>(qs));
    const __m128i lo = _mm_and_si128(packed, maskLo);
    const __m128i hi = _mm_and_si128(_mm_srli_epi16(packed, 4), maskLo);
    return _mm256_set_m128i(hi, lo);
}

// Helper: dot(u[0..31], x.qs[0..31]) - 8*sum(x.qs) accumulated into acc with scale wd * x.d
inline __m256 fmaQ4Block(__m256i u, __m256i xq, __m256i bias, __m256i ones16, float scale, __m256 acc) {
    const __m256i p16 = _mm256_maddubs_epi16(u, xq);
    const __m256i p32 = _mm256_add_epi32(_mm256_madd_epi16(p16, ones16), bias);
    return _mm256_fmadd_ps(_mm256_cvtepi32_ps(p32), _mm256_set1_ps(scale), acc);
}

void gemmQ4_0_4x8Avx2(const BlockQ4_0_4x8 *w, const ActQ8 *x, float *y, int gBegin, int gEnd,
                      int totalRows, int nb, int M) {
    const __m128i maskLo = _mm_set1_epi8(0x0F);
    const __m256i ones16 = _mm256_set1_epi16(1);

    for (int g = gBegin; g < gEnd; ++g) {
        const BlockQ4_0_4x8 *tileRow = w + static_cast<size_t>(g) * nb;
        const int rBase = g * 4;
        int m = 0;

        // 1 row x 8 tokens (8 YMM accumulators, 8x weight load & unpack reuse for M >= 8!)
        for (; m + 7 < M; m += 8) {
            const ActQ8 *x0 = x + static_cast<size_t>(m + 0) * nb;
            const ActQ8 *x1 = x + static_cast<size_t>(m + 1) * nb;
            const ActQ8 *x2 = x + static_cast<size_t>(m + 2) * nb;
            const ActQ8 *x3 = x + static_cast<size_t>(m + 3) * nb;
            const ActQ8 *x4 = x + static_cast<size_t>(m + 4) * nb;
            const ActQ8 *x5 = x + static_cast<size_t>(m + 5) * nb;
            const ActQ8 *x6 = x + static_cast<size_t>(m + 6) * nb;
            const ActQ8 *x7 = x + static_cast<size_t>(m + 7) * nb;

            for (int r = 0; r < 4; ++r) {
                __m256 a0 = _mm256_setzero_ps(), a1 = _mm256_setzero_ps();
                __m256 a2 = _mm256_setzero_ps(), a3 = _mm256_setzero_ps();
                __m256 a4 = _mm256_setzero_ps(), a5 = _mm256_setzero_ps();
                __m256 a6 = _mm256_setzero_ps(), a7 = _mm256_setzero_ps();

                for (int b = 0; b < nb; ++b) {
                    const BlockQ4_0_4x8 &blk = tileRow[b];
                    const __m256i u = unpackQ4Unsigned(blk.qs[r], maskLo);
                    const float wd = fp16ToF32Hw(blk.d[r]);

                    a0 = fmaQ4Block(u, _mm256_load_si256(reinterpret_cast<const __m256i *>(x0[b].qs)),
                                    biasLane0(x0[b].neg8_sum), ones16, wd * x0[b].d, a0);
                    a1 = fmaQ4Block(u, _mm256_load_si256(reinterpret_cast<const __m256i *>(x1[b].qs)),
                                    biasLane0(x1[b].neg8_sum), ones16, wd * x1[b].d, a1);
                    a2 = fmaQ4Block(u, _mm256_load_si256(reinterpret_cast<const __m256i *>(x2[b].qs)),
                                    biasLane0(x2[b].neg8_sum), ones16, wd * x2[b].d, a2);
                    a3 = fmaQ4Block(u, _mm256_load_si256(reinterpret_cast<const __m256i *>(x3[b].qs)),
                                    biasLane0(x3[b].neg8_sum), ones16, wd * x3[b].d, a3);
                    a4 = fmaQ4Block(u, _mm256_load_si256(reinterpret_cast<const __m256i *>(x4[b].qs)),
                                    biasLane0(x4[b].neg8_sum), ones16, wd * x4[b].d, a4);
                    a5 = fmaQ4Block(u, _mm256_load_si256(reinterpret_cast<const __m256i *>(x5[b].qs)),
                                    biasLane0(x5[b].neg8_sum), ones16, wd * x5[b].d, a5);
                    a6 = fmaQ4Block(u, _mm256_load_si256(reinterpret_cast<const __m256i *>(x6[b].qs)),
                                    biasLane0(x6[b].neg8_sum), ones16, wd * x6[b].d, a6);
                    a7 = fmaQ4Block(u, _mm256_load_si256(reinterpret_cast<const __m256i *>(x7[b].qs)),
                                    biasLane0(x7[b].neg8_sum), ones16, wd * x7[b].d, a7);
                }

                const int row = rBase + r;
                y[static_cast<size_t>(m + 0) * totalRows + row] = hsum256(a0);
                y[static_cast<size_t>(m + 1) * totalRows + row] = hsum256(a1);
                y[static_cast<size_t>(m + 2) * totalRows + row] = hsum256(a2);
                y[static_cast<size_t>(m + 3) * totalRows + row] = hsum256(a3);
                y[static_cast<size_t>(m + 4) * totalRows + row] = hsum256(a4);
                y[static_cast<size_t>(m + 5) * totalRows + row] = hsum256(a5);
                y[static_cast<size_t>(m + 6) * totalRows + row] = hsum256(a6);
                y[static_cast<size_t>(m + 7) * totalRows + row] = hsum256(a7);
            }
        }

        // 2 rows x 4 tokens (8 YMM accumulators, zero spills, 1x weight traffic for M >= 4)
        for (; m + 3 < M; m += 4) {
            const ActQ8 *x0 = x + static_cast<size_t>(m + 0) * nb;
            const ActQ8 *x1 = x + static_cast<size_t>(m + 1) * nb;
            const ActQ8 *x2 = x + static_cast<size_t>(m + 2) * nb;
            const ActQ8 *x3 = x + static_cast<size_t>(m + 3) * nb;

            for (int rHalf = 0; rHalf < 4; rHalf += 2) {
                __m256 a00 = _mm256_setzero_ps(), a01 = _mm256_setzero_ps();
                __m256 a02 = _mm256_setzero_ps(), a03 = _mm256_setzero_ps();
                __m256 a10 = _mm256_setzero_ps(), a11 = _mm256_setzero_ps();
                __m256 a12 = _mm256_setzero_ps(), a13 = _mm256_setzero_ps();

                for (int b = 0; b < nb; ++b) {
                    const BlockQ4_0_4x8 &blk = tileRow[b];
                    const __m256i u0 = unpackQ4Unsigned(blk.qs[rHalf + 0], maskLo);
                    const __m256i u1 = unpackQ4Unsigned(blk.qs[rHalf + 1], maskLo);
                    const float wd0 = fp16ToF32Hw(blk.d[rHalf + 0]);
                    const float wd1 = fp16ToF32Hw(blk.d[rHalf + 1]);

                    const __m256i xq0 = _mm256_load_si256(reinterpret_cast<const __m256i *>(x0[b].qs));
                    const __m256i b0 = biasLane0(x0[b].neg8_sum);
                    a00 = fmaQ4Block(u0, xq0, b0, ones16, wd0 * x0[b].d, a00);
                    a10 = fmaQ4Block(u1, xq0, b0, ones16, wd1 * x0[b].d, a10);

                    const __m256i xq1 = _mm256_load_si256(reinterpret_cast<const __m256i *>(x1[b].qs));
                    const __m256i b1 = biasLane0(x1[b].neg8_sum);
                    a01 = fmaQ4Block(u0, xq1, b1, ones16, wd0 * x1[b].d, a01);
                    a11 = fmaQ4Block(u1, xq1, b1, ones16, wd1 * x1[b].d, a11);

                    const __m256i xq2 = _mm256_load_si256(reinterpret_cast<const __m256i *>(x2[b].qs));
                    const __m256i b2 = biasLane0(x2[b].neg8_sum);
                    a02 = fmaQ4Block(u0, xq2, b2, ones16, wd0 * x2[b].d, a02);
                    a12 = fmaQ4Block(u1, xq2, b2, ones16, wd1 * x2[b].d, a12);

                    const __m256i xq3 = _mm256_load_si256(reinterpret_cast<const __m256i *>(x3[b].qs));
                    const __m256i b3 = biasLane0(x3[b].neg8_sum);
                    a03 = fmaQ4Block(u0, xq3, b3, ones16, wd0 * x3[b].d, a03);
                    a13 = fmaQ4Block(u1, xq3, b3, ones16, wd1 * x3[b].d, a13);
                }

                const int r = rBase + rHalf;
                y[static_cast<size_t>(m + 0) * totalRows + r + 0] = hsum256(a00);
                y[static_cast<size_t>(m + 1) * totalRows + r + 0] = hsum256(a01);
                y[static_cast<size_t>(m + 2) * totalRows + r + 0] = hsum256(a02);
                y[static_cast<size_t>(m + 3) * totalRows + r + 0] = hsum256(a03);
                y[static_cast<size_t>(m + 0) * totalRows + r + 1] = hsum256(a10);
                y[static_cast<size_t>(m + 1) * totalRows + r + 1] = hsum256(a11);
                y[static_cast<size_t>(m + 2) * totalRows + r + 1] = hsum256(a12);
                y[static_cast<size_t>(m + 3) * totalRows + r + 1] = hsum256(a13);
            }
        }

        // 4 rows x 2 tokens (8 YMM accumulators, 1x weight traffic)
        for (; m + 1 < M; m += 2) {
            const ActQ8 *x0 = x + static_cast<size_t>(m + 0) * nb;
            const ActQ8 *x1 = x + static_cast<size_t>(m + 1) * nb;
            __m256 a00 = _mm256_setzero_ps(), a01 = _mm256_setzero_ps();
            __m256 a10 = _mm256_setzero_ps(), a11 = _mm256_setzero_ps();
            __m256 a20 = _mm256_setzero_ps(), a21 = _mm256_setzero_ps();
            __m256 a30 = _mm256_setzero_ps(), a31 = _mm256_setzero_ps();

            for (int b = 0; b < nb; ++b) {
                const BlockQ4_0_4x8 &blk = tileRow[b];
                const __m256i xq0 = _mm256_load_si256(reinterpret_cast<const __m256i *>(x0[b].qs));
                const __m256i b0 = biasLane0(x0[b].neg8_sum);
                const __m256i xq1 = _mm256_load_si256(reinterpret_cast<const __m256i *>(x1[b].qs));
                const __m256i b1 = biasLane0(x1[b].neg8_sum);

                const __m256i u0 = unpackQ4Unsigned(blk.qs[0], maskLo);
                const float wd0 = fp16ToF32Hw(blk.d[0]);
                a00 = fmaQ4Block(u0, xq0, b0, ones16, wd0 * x0[b].d, a00);
                a01 = fmaQ4Block(u0, xq1, b1, ones16, wd0 * x1[b].d, a01);

                const __m256i u1 = unpackQ4Unsigned(blk.qs[1], maskLo);
                const float wd1 = fp16ToF32Hw(blk.d[1]);
                a10 = fmaQ4Block(u1, xq0, b0, ones16, wd1 * x0[b].d, a10);
                a11 = fmaQ4Block(u1, xq1, b1, ones16, wd1 * x1[b].d, a11);

                const __m256i u2 = unpackQ4Unsigned(blk.qs[2], maskLo);
                const float wd2 = fp16ToF32Hw(blk.d[2]);
                a20 = fmaQ4Block(u2, xq0, b0, ones16, wd2 * x0[b].d, a20);
                a21 = fmaQ4Block(u2, xq1, b1, ones16, wd2 * x1[b].d, a21);

                const __m256i u3 = unpackQ4Unsigned(blk.qs[3], maskLo);
                const float wd3 = fp16ToF32Hw(blk.d[3]);
                a30 = fmaQ4Block(u3, xq0, b0, ones16, wd3 * x0[b].d, a30);
                a31 = fmaQ4Block(u3, xq1, b1, ones16, wd3 * x1[b].d, a31);
            }

            float *y0 = y + static_cast<size_t>(m + 0) * totalRows + rBase;
            float *y1 = y + static_cast<size_t>(m + 1) * totalRows + rBase;
            y0[0] = hsum256(a00);
            y0[1] = hsum256(a10);
            y0[2] = hsum256(a20);
            y0[3] = hsum256(a30);
            y1[0] = hsum256(a01);
            y1[1] = hsum256(a11);
            y1[2] = hsum256(a21);
            y1[3] = hsum256(a31);
        }

        // 4 rows x 1 token (GEMV fast path)
        for (; m < M; ++m) {
            const ActQ8 *x0 = x + static_cast<size_t>(m) * nb;
            __m256 a0 = _mm256_setzero_ps(), a1 = _mm256_setzero_ps();
            __m256 a2 = _mm256_setzero_ps(), a3 = _mm256_setzero_ps();

            for (int b = 0; b < nb; ++b) {
                const BlockQ4_0_4x8 &blk = tileRow[b];
                const __m256i xq = _mm256_load_si256(reinterpret_cast<const __m256i *>(x0[b].qs));
                const __m256i b0 = biasLane0(x0[b].neg8_sum);
                const float xd = x0[b].d;

                a0 = fmaQ4Block(unpackQ4Unsigned(blk.qs[0], maskLo), xq, b0, ones16, fp16ToF32Hw(blk.d[0]) * xd, a0);
                a1 = fmaQ4Block(unpackQ4Unsigned(blk.qs[1], maskLo), xq, b0, ones16, fp16ToF32Hw(blk.d[1]) * xd, a1);
                a2 = fmaQ4Block(unpackQ4Unsigned(blk.qs[2], maskLo), xq, b0, ones16, fp16ToF32Hw(blk.d[2]) * xd, a2);
                a3 = fmaQ4Block(unpackQ4Unsigned(blk.qs[3], maskLo), xq, b0, ones16, fp16ToF32Hw(blk.d[3]) * xd, a3);
            }

            float *y0 = y + static_cast<size_t>(m) * totalRows + rBase;
            y0[0] = hsum256(a0);
            y0[1] = hsum256(a1);
            y0[2] = hsum256(a2);
            y0[3] = hsum256(a3);
        }
    }
}

inline __m256 fmaQ8Block(__m256i wq, __m256i aw, __m256i xq, __m256i ones16, float scale, __m256 acc) {
    const __m256i sy = _mm256_sign_epi8(xq, wq);
    const __m256i p16 = _mm256_maddubs_epi16(aw, sy);
    const __m256i p32 = _mm256_madd_epi16(p16, ones16);
    return _mm256_fmadd_ps(_mm256_cvtepi32_ps(p32), _mm256_set1_ps(scale), acc);
}

void gemmQ8_0Avx2(const BlockQ8_0 *w, const ActQ8 *x, float *y, int rBegin, int rEnd,
                  int totalRows, int nb, int M) {
    const __m256i ones16 = _mm256_set1_epi16(1);
    int r = rBegin;

    // 2 rows at a time x 8/4/1 tokens
    for (; r + 1 < rEnd; r += 2) {
        const BlockQ8_0 *w0 = w + static_cast<size_t>(r + 0) * nb;
        const BlockQ8_0 *w1 = w + static_cast<size_t>(r + 1) * nb;
        int m = 0;

        for (; m + 7 < M; m += 8) {
            const ActQ8 *xm[8] = {
                x + static_cast<size_t>(m + 0) * nb, x + static_cast<size_t>(m + 1) * nb,
                x + static_cast<size_t>(m + 2) * nb, x + static_cast<size_t>(m + 3) * nb,
                x + static_cast<size_t>(m + 4) * nb, x + static_cast<size_t>(m + 5) * nb,
                x + static_cast<size_t>(m + 6) * nb, x + static_cast<size_t>(m + 7) * nb,
            };
            for (int rr = 0; rr < 2; ++rr) {
                const BlockQ8_0 *wr = (rr == 0) ? w0 : w1;
                __m256 a0 = _mm256_setzero_ps(), a1 = _mm256_setzero_ps();
                __m256 a2 = _mm256_setzero_ps(), a3 = _mm256_setzero_ps();
                __m256 a4 = _mm256_setzero_ps(), a5 = _mm256_setzero_ps();
                __m256 a6 = _mm256_setzero_ps(), a7 = _mm256_setzero_ps();
                for (int b = 0; b < nb; ++b) {
                    const __m256i wq = _mm256_loadu_si256(reinterpret_cast<const __m256i *>(wr[b].qs));
                    const __m256i aw = _mm256_sign_epi8(wq, wq);
                    const float wd = fp16ToF32Hw(wr[b].d);
                    a0 = fmaQ8Block(wq, aw, _mm256_load_si256(reinterpret_cast<const __m256i *>(xm[0][b].qs)), ones16, wd * xm[0][b].d, a0);
                    a1 = fmaQ8Block(wq, aw, _mm256_load_si256(reinterpret_cast<const __m256i *>(xm[1][b].qs)), ones16, wd * xm[1][b].d, a1);
                    a2 = fmaQ8Block(wq, aw, _mm256_load_si256(reinterpret_cast<const __m256i *>(xm[2][b].qs)), ones16, wd * xm[2][b].d, a2);
                    a3 = fmaQ8Block(wq, aw, _mm256_load_si256(reinterpret_cast<const __m256i *>(xm[3][b].qs)), ones16, wd * xm[3][b].d, a3);
                    a4 = fmaQ8Block(wq, aw, _mm256_load_si256(reinterpret_cast<const __m256i *>(xm[4][b].qs)), ones16, wd * xm[4][b].d, a4);
                    a5 = fmaQ8Block(wq, aw, _mm256_load_si256(reinterpret_cast<const __m256i *>(xm[5][b].qs)), ones16, wd * xm[5][b].d, a5);
                    a6 = fmaQ8Block(wq, aw, _mm256_load_si256(reinterpret_cast<const __m256i *>(xm[6][b].qs)), ones16, wd * xm[6][b].d, a6);
                    a7 = fmaQ8Block(wq, aw, _mm256_load_si256(reinterpret_cast<const __m256i *>(xm[7][b].qs)), ones16, wd * xm[7][b].d, a7);
                }
                const int row = r + rr;
                y[static_cast<size_t>(m + 0) * totalRows + row] = hsum256(a0);
                y[static_cast<size_t>(m + 1) * totalRows + row] = hsum256(a1);
                y[static_cast<size_t>(m + 2) * totalRows + row] = hsum256(a2);
                y[static_cast<size_t>(m + 3) * totalRows + row] = hsum256(a3);
                y[static_cast<size_t>(m + 4) * totalRows + row] = hsum256(a4);
                y[static_cast<size_t>(m + 5) * totalRows + row] = hsum256(a5);
                y[static_cast<size_t>(m + 6) * totalRows + row] = hsum256(a6);
                y[static_cast<size_t>(m + 7) * totalRows + row] = hsum256(a7);
            }
        }

        for (; m + 3 < M; m += 4) {
            const ActQ8 *x0 = x + static_cast<size_t>(m + 0) * nb;
            const ActQ8 *x1 = x + static_cast<size_t>(m + 1) * nb;
            const ActQ8 *x2 = x + static_cast<size_t>(m + 2) * nb;
            const ActQ8 *x3 = x + static_cast<size_t>(m + 3) * nb;
            __m256 a00 = _mm256_setzero_ps(), a01 = _mm256_setzero_ps();
            __m256 a02 = _mm256_setzero_ps(), a03 = _mm256_setzero_ps();
            __m256 a10 = _mm256_setzero_ps(), a11 = _mm256_setzero_ps();
            __m256 a12 = _mm256_setzero_ps(), a13 = _mm256_setzero_ps();

            for (int b = 0; b < nb; ++b) {
                const __m256i wq0 = _mm256_loadu_si256(reinterpret_cast<const __m256i *>(w0[b].qs));
                const __m256i aw0 = _mm256_sign_epi8(wq0, wq0);
                const float wd0 = fp16ToF32Hw(w0[b].d);

                const __m256i wq1 = _mm256_loadu_si256(reinterpret_cast<const __m256i *>(w1[b].qs));
                const __m256i aw1 = _mm256_sign_epi8(wq1, wq1);
                const float wd1 = fp16ToF32Hw(w1[b].d);

                const __m256i xq0 = _mm256_load_si256(reinterpret_cast<const __m256i *>(x0[b].qs));
                a00 = fmaQ8Block(wq0, aw0, xq0, ones16, wd0 * x0[b].d, a00);
                a10 = fmaQ8Block(wq1, aw1, xq0, ones16, wd1 * x0[b].d, a10);

                const __m256i xq1 = _mm256_load_si256(reinterpret_cast<const __m256i *>(x1[b].qs));
                a01 = fmaQ8Block(wq0, aw0, xq1, ones16, wd0 * x1[b].d, a01);
                a11 = fmaQ8Block(wq1, aw1, xq1, ones16, wd1 * x1[b].d, a11);

                const __m256i xq2 = _mm256_load_si256(reinterpret_cast<const __m256i *>(x2[b].qs));
                a02 = fmaQ8Block(wq0, aw0, xq2, ones16, wd0 * x2[b].d, a02);
                a12 = fmaQ8Block(wq1, aw1, xq2, ones16, wd1 * x2[b].d, a12);

                const __m256i xq3 = _mm256_load_si256(reinterpret_cast<const __m256i *>(x3[b].qs));
                a03 = fmaQ8Block(wq0, aw0, xq3, ones16, wd0 * x3[b].d, a03);
                a13 = fmaQ8Block(wq1, aw1, xq3, ones16, wd1 * x3[b].d, a13);
            }
            y[static_cast<size_t>(m + 0) * totalRows + r + 0] = hsum256(a00);
            y[static_cast<size_t>(m + 1) * totalRows + r + 0] = hsum256(a01);
            y[static_cast<size_t>(m + 2) * totalRows + r + 0] = hsum256(a02);
            y[static_cast<size_t>(m + 3) * totalRows + r + 0] = hsum256(a03);
            y[static_cast<size_t>(m + 0) * totalRows + r + 1] = hsum256(a10);
            y[static_cast<size_t>(m + 1) * totalRows + r + 1] = hsum256(a11);
            y[static_cast<size_t>(m + 2) * totalRows + r + 1] = hsum256(a12);
            y[static_cast<size_t>(m + 3) * totalRows + r + 1] = hsum256(a13);
        }

        for (; m < M; ++m) {
            const ActQ8 *x0 = x + static_cast<size_t>(m) * nb;
            __m256 a0 = _mm256_setzero_ps(), a1 = _mm256_setzero_ps();
            for (int b = 0; b < nb; ++b) {
                const __m256i xq = _mm256_load_si256(reinterpret_cast<const __m256i *>(x0[b].qs));
                const float xd = x0[b].d;

                const __m256i wq0 = _mm256_loadu_si256(reinterpret_cast<const __m256i *>(w0[b].qs));
                a0 = fmaQ8Block(wq0, _mm256_sign_epi8(wq0, wq0), xq, ones16, fp16ToF32Hw(w0[b].d) * xd, a0);

                const __m256i wq1 = _mm256_loadu_si256(reinterpret_cast<const __m256i *>(w1[b].qs));
                a1 = fmaQ8Block(wq1, _mm256_sign_epi8(wq1, wq1), xq, ones16, fp16ToF32Hw(w1[b].d) * xd, a1);
            }
            y[static_cast<size_t>(m) * totalRows + r + 0] = hsum256(a0);
            y[static_cast<size_t>(m) * totalRows + r + 1] = hsum256(a1);
        }
    }

    // Odd trailing row (e.g. vocab_size = 6081)
    for (; r < rEnd; ++r) {
        const BlockQ8_0 *w0 = w + static_cast<size_t>(r) * nb;
        for (int m = 0; m < M; ++m) {
            const ActQ8 *x0 = x + static_cast<size_t>(m) * nb;
            __m256 a0 = _mm256_setzero_ps();
            for (int b = 0; b < nb; ++b) {
                const __m256i wq0 = _mm256_loadu_si256(reinterpret_cast<const __m256i *>(w0[b].qs));
                const __m256i xq = _mm256_load_si256(reinterpret_cast<const __m256i *>(x0[b].qs));
                a0 = fmaQ8Block(wq0, _mm256_sign_epi8(wq0, wq0), xq, ones16, fp16ToF32Hw(w0[b].d) * x0[b].d, a0);
            }
            y[static_cast<size_t>(m) * totalRows + r] = hsum256(a0);
        }
    }
}

void dequantQ8_0RowAvx2(const BlockQ8_0 *w, float *out, int nb) {
    for (int b = 0; b < nb; ++b) {
        const __m256 vd = _mm256_set1_ps(fp16ToF32Hw(w[b].d));
        const int8_t *qs = w[b].qs;
        float *dst = out + b * kQuantGroup;
        for (int k = 0; k < 32; k += 8) {
            const __m128i q8 = _mm_loadl_epi64(reinterpret_cast<const __m128i *>(qs + k));
            const __m256i q32 = _mm256_cvtepi8_epi32(q8);
            _mm256_storeu_ps(dst + k, _mm256_mul_ps(_mm256_cvtepi32_ps(q32), vd));
        }
    }
}

void dequantQ4_0RowAvx2(const BlockQ4_0 *w, float *out, int nb) {
    const __m128i maskLo = _mm_set1_epi8(0x0F);
    const __m128i off8 = _mm_set1_epi8(8);
    for (int b = 0; b < nb; ++b) {
        const __m256 vd = _mm256_set1_ps(fp16ToF32Hw(w[b].d));
        const __m128i packed = _mm_loadu_si128(reinterpret_cast<const __m128i *>(w[b].qs));
        const __m128i lo = _mm_sub_epi8(_mm_and_si128(packed, maskLo), off8);
        const __m128i hi = _mm_sub_epi8(_mm_and_si128(_mm_srli_epi16(packed, 4), maskLo), off8);
        float *dst = out + b * kQuantGroup;
        _mm256_storeu_ps(dst + 0, _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(lo)), vd));
        _mm256_storeu_ps(dst + 8, _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_srli_si128(lo, 8))), vd));
        _mm256_storeu_ps(dst + 16, _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(hi)), vd));
        _mm256_storeu_ps(dst + 24, _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_srli_si128(hi, 8))), vd));
    }
}

void rmsNormAvx2(const float *x, const float *weight, float *out, int n, float eps) {
    __m256 acc = _mm256_setzero_ps();
    int i = 0;
    for (; i + 7 < n; i += 8) {
        const __m256 v = _mm256_loadu_ps(x + i);
        acc = _mm256_fmadd_ps(v, v, acc);
    }
    float ss = hsum256(acc);
    for (; i < n; ++i) ss += x[i] * x[i];
    const float invRms = 1.0f / std::sqrt(ss / static_cast<float>(n) + eps);
    const __m256 vInv = _mm256_set1_ps(invRms);
    i = 0;
    for (; i + 7 < n; i += 8) {
        const __m256 v = _mm256_loadu_ps(x + i);
        const __m256 w = _mm256_loadu_ps(weight + i);
        _mm256_storeu_ps(out + i, _mm256_mul_ps(_mm256_mul_ps(v, vInv), w));
    }
    for (; i < n; ++i) out[i] = x[i] * invRms * weight[i];
}

float dotF32F16Avx2(const float *a, const uint16_t *b, int n) {
    __m256 acc = _mm256_setzero_ps();
    int i = 0;
    for (; i + 7 < n; i += 8) {
        const __m256 va = _mm256_loadu_ps(a + i);
        const __m256 vb = _mm256_cvtph_ps(_mm_loadu_si128(reinterpret_cast<const __m128i *>(b + i)));
        acc = _mm256_fmadd_ps(va, vb, acc);
    }
    float sum = hsum256(acc);
    for (; i < n; ++i) sum += a[i] * fp16ToF32Hw(b[i]);
    return sum;
}

void axpyF32F16Avx2(float *out, const uint16_t *v, float scale, int n) {
    const __m256 vs = _mm256_set1_ps(scale);
    int i = 0;
    for (; i + 7 < n; i += 8) {
        const __m256 vo = _mm256_loadu_ps(out + i);
        const __m256 vv = _mm256_cvtph_ps(_mm_loadu_si128(reinterpret_cast<const __m128i *>(v + i)));
        _mm256_storeu_ps(out + i, _mm256_fmadd_ps(vs, vv, vo));
    }
    for (; i < n; ++i) out[i] += scale * fp16ToF32Hw(v[i]);
}

void f32ToFp16RowAvx2(const float *src, uint16_t *dst, int n) {
    int i = 0;
    for (; i + 7 < n; i += 8) {
        const __m128i h = _mm256_cvtps_ph(_mm256_loadu_ps(src + i), _MM_FROUND_TO_NEAREST_INT);
        _mm_storeu_si128(reinterpret_cast<__m128i *>(dst + i), h);
    }
    for (; i < n; ++i) dst[i] = f32ToFp16Scalar(src[i]);
}

constexpr float kCanonFp16Threshold = 32768.0f;

float f32ToScaledFp16RowAvx2(const float *src, uint16_t *dst, int n) {
    const __m256 signMask = _mm256_set1_ps(-0.0f);
    __m256 vmax = _mm256_setzero_ps();
    int i = 0;
    for (; i + 7 < n; i += 8) {
        const __m256 a = _mm256_andnot_ps(signMask, _mm256_loadu_ps(src + i));
        vmax = _mm256_max_ps(vmax, a);
    }
    const __m128 hi = _mm256_extractf128_ps(vmax, 1);
    __m128 m4 = _mm_max_ps(_mm256_castps256_ps128(vmax), hi);
    m4 = _mm_max_ps(m4, _mm_movehl_ps(m4, m4));
    m4 = _mm_max_ss(m4, _mm_shuffle_ps(m4, m4, 1));
    float maxAbs = _mm_cvtss_f32(m4);
    for (; i < n; ++i) {
        const float a = std::fabs(src[i]);
        if (a > maxAbs) maxAbs = a;
    }
    if (!std::isfinite(maxAbs) || maxAbs <= kCanonFp16Threshold) {
        f32ToFp16RowAvx2(src, dst, n);
        return 1.0f;
    }
    int exp = 0;
    std::frexp(maxAbs / kCanonFp16Threshold, &exp);
    const float scale = std::ldexp(1.0f, exp);  // exact power of two -> zero mantissa rounding on scale/unscale
    const float invScale = std::ldexp(1.0f, -exp);
    const __m256 vInv = _mm256_set1_ps(invScale);
    i = 0;
    for (; i + 7 < n; i += 8) {
        const __m256 scaled = _mm256_mul_ps(_mm256_loadu_ps(src + i), vInv);
        const __m128i h = _mm256_cvtps_ph(scaled, _MM_FROUND_TO_NEAREST_INT);
        _mm_storeu_si128(reinterpret_cast<__m128i *>(dst + i), h);
    }
    for (; i < n; ++i) dst[i] = f32ToFp16Scalar(src[i] * invScale);
    return scale;
}

void canonConvAddAvx2(float *xm, const uint16_t *x1, float s1, const uint16_t *x2, float s2,
                      const uint16_t *x3, float s3,
                      const float *w0, const float *w1, const float *w2, const float *w3, int n) {
    const __m256 vs1 = _mm256_set1_ps(s1);
    const __m256 vs2 = _mm256_set1_ps(s2);
    const __m256 vs3 = _mm256_set1_ps(s3);
    int d = 0;
    for (; d + 7 < n; d += 8) {
        const __m256 vx = _mm256_loadu_ps(xm + d);
        __m256 vy = _mm256_mul_ps(_mm256_loadu_ps(w3 + d), vx);
        if (x1) {
            const __m256 v1 = _mm256_mul_ps(_mm256_cvtph_ps(_mm_loadu_si128(reinterpret_cast<const __m128i *>(x1 + d))), vs1);
            vy = _mm256_fmadd_ps(_mm256_loadu_ps(w2 + d), v1, vy);
        }
        if (x2) {
            const __m256 v2 = _mm256_mul_ps(_mm256_cvtph_ps(_mm_loadu_si128(reinterpret_cast<const __m128i *>(x2 + d))), vs2);
            vy = _mm256_fmadd_ps(_mm256_loadu_ps(w1 + d), v2, vy);
        }
        if (x3) {
            const __m256 v3 = _mm256_mul_ps(_mm256_cvtph_ps(_mm_loadu_si128(reinterpret_cast<const __m128i *>(x3 + d))), vs3);
            vy = _mm256_fmadd_ps(_mm256_loadu_ps(w0 + d), v3, vy);
        }
        _mm256_storeu_ps(xm + d, _mm256_add_ps(vx, vy));
    }
    for (; d < n; ++d) {
        float y = w3[d] * xm[d];
        if (x1) y += w2[d] * (fp16ToF32Hw(x1[d]) * s1);
        if (x2) y += w1[d] * (fp16ToF32Hw(x2[d]) * s2);
        if (x3) y += w0[d] * (fp16ToF32Hw(x3[d]) * s3);
        xm[d] += y;
    }
}

void matvecF32Avx2(const float *w, const float *x, float *y, int rows, int cols) {
    int r = 0;
    for (; r + 3 < rows; r += 4) {
        const float *w0 = w + static_cast<size_t>(r + 0) * cols;
        const float *w1 = w + static_cast<size_t>(r + 1) * cols;
        const float *w2 = w + static_cast<size_t>(r + 2) * cols;
        const float *w3 = w + static_cast<size_t>(r + 3) * cols;
        __m256 a0 = _mm256_setzero_ps();
        __m256 a1 = _mm256_setzero_ps();
        __m256 a2 = _mm256_setzero_ps();
        __m256 a3 = _mm256_setzero_ps();
        int k = 0;
        for (; k + 7 < cols; k += 8) {
            const __m256 vx = _mm256_loadu_ps(x + k);
            a0 = _mm256_fmadd_ps(_mm256_loadu_ps(w0 + k), vx, a0);
            a1 = _mm256_fmadd_ps(_mm256_loadu_ps(w1 + k), vx, a1);
            a2 = _mm256_fmadd_ps(_mm256_loadu_ps(w2 + k), vx, a2);
            a3 = _mm256_fmadd_ps(_mm256_loadu_ps(w3 + k), vx, a3);
        }
        float s0 = hsum256(a0), s1 = hsum256(a1), s2 = hsum256(a2), s3 = hsum256(a3);
        for (; k < cols; ++k) {
            const float xv = x[k];
            s0 += w0[k] * xv;
            s1 += w1[k] * xv;
            s2 += w2[k] * xv;
            s3 += w3[k] * xv;
        }
        y[r + 0] = s0;
        y[r + 1] = s1;
        y[r + 2] = s2;
        y[r + 3] = s3;
    }
    for (; r < rows; ++r) {
        const float *w0 = w + static_cast<size_t>(r) * cols;
        __m256 a0 = _mm256_setzero_ps();
        int k = 0;
        for (; k + 7 < cols; k += 8) {
            a0 = _mm256_fmadd_ps(_mm256_loadu_ps(w0 + k), _mm256_loadu_ps(x + k), a0);
        }
        float s0 = hsum256(a0);
        for (; k < cols; ++k) s0 += w0[k] * x[k];
        y[r] = s0;
    }
}

}  // namespace

const KernelOps &avx2Kernels() {
    static const KernelOps kOps = {
        "avx2+fma+f16c",
        quantizeRowQ8Avx2,
        gemmQ4_0_4x8Avx2,
        gemmQ8_0Avx2,
        dequantQ8_0RowAvx2,
        dequantQ4_0RowAvx2,
        rmsNormAvx2,
        dotF32F16Avx2,
        axpyF32F16Avx2,
        f32ToFp16RowAvx2,
        f32ToScaledFp16RowAvx2,
        canonConvAddAvx2,
        matvecF32Avx2,
    };
    return kOps;
}

}  // namespace sblm

#endif  // defined(__x86_64__) || defined(_M_X64)
