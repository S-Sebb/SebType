// SebType zero-dependency inference runtime (sebtype-rt): ARM64 NEON + sdot (ARMv8.2-A+dotprod) kernels.
// Compiled in an isolated TU with -march=armv8.2-a+dotprod and dispatched at runtime via getauxval(AT_HWCAP).
// Apache-2.0, SebType.
#if (defined(__aarch64__) || defined(_M_ARM64)) && defined(SBLM_ENABLE_ARM_DOTPROD)

#include "sblm_kernels.h"

#include <arm_neon.h>

#include <cstdint>

namespace sblm {
namespace {

inline float fp16ToF32Arm(uint16_t h) {
    return vgetq_lane_f32(vcvt_f32_f16(vreinterpret_f16_u16(vdup_n_u16(h))), 0);
}

inline int32x4_t sdot32Vec(int8x16_t wLo, int8x16_t wHi, int8x16_t xLo, int8x16_t xHi) {
    int32x4_t acc = vdotq_s32(vdupq_n_s32(0), wLo, xLo);
    return vdotq_s32(acc, wHi, xHi);
}

inline int32_t sdot32(int8x16_t wLo, int8x16_t wHi, int8x16_t xLo, int8x16_t xHi) {
    return vaddvq_s32(sdot32Vec(wLo, wHi, xLo, xHi));
}

void gemmQ4_0_4x8Dotprod(const BlockQ4_0_4x8 *w, const ActQ8 *x, float *y, int gBegin, int gEnd,
                         int totalRows, int nb, int M) {
    const uint8x16_t mask0f = vdupq_n_u8(0x0F);

    for (int g = gBegin; g < gEnd; ++g) {
        const BlockQ4_0_4x8 *tileRow = w + static_cast<size_t>(g) * nb;
        const int rBase = g * 4;
        int m = 0;

        // 4 rows x 4 tokens: unpack unsigned nibbles [0..15] once per block (valid positive signed int8),
        // fold the -8 offset via ActQ8::neg8_sum, and accumulate all 4 rows in one float32x4_t per token.
        for (; m + 3 < M; m += 4) {
            const ActQ8 *xm[4] = {
                x + static_cast<size_t>(m + 0) * nb,
                x + static_cast<size_t>(m + 1) * nb,
                x + static_cast<size_t>(m + 2) * nb,
                x + static_cast<size_t>(m + 3) * nb,
            };
            float32x4_t acc[4] = {vdupq_n_f32(0.0f), vdupq_n_f32(0.0f), vdupq_n_f32(0.0f), vdupq_n_f32(0.0f)};
            for (int b = 0; b < nb; ++b) {
                const BlockQ4_0_4x8 &blk = tileRow[b];
                const float32x4_t vwd = vcvt_f32_f16(vreinterpret_f16_u16(vld1_u16(blk.d)));
                int8x16_t wLo[4], wHi[4];
                for (int r = 0; r < 4; ++r) {
                    const uint8x16_t packed = vld1q_u8(blk.qs[r]);
                    wLo[r] = vreinterpretq_s8_u8(vandq_u8(packed, mask0f));
                    wHi[r] = vreinterpretq_s8_u8(vshrq_n_u8(packed, 4));
                }
                for (int k = 0; k < 4; ++k) {
                    const int8x16_t xLo = vld1q_s8(xm[k][b].qs);
                    const int8x16_t xHi = vld1q_s8(xm[k][b].qs + 16);
                    const int32x4_t d0 = sdot32Vec(wLo[0], wHi[0], xLo, xHi);
                    const int32x4_t d1 = sdot32Vec(wLo[1], wHi[1], xLo, xHi);
                    const int32x4_t d2 = sdot32Vec(wLo[2], wHi[2], xLo, xHi);
                    const int32x4_t d3 = sdot32Vec(wLo[3], wHi[3], xLo, xHi);
                    const int32x4_t sum4 = vaddq_s32(vpaddq_s32(vpaddq_s32(d0, d1), vpaddq_s32(d2, d3)),
                                                     vdupq_n_s32(xm[k][b].neg8_sum));
                    acc[k] = vfmaq_f32(acc[k], vcvtq_f32_s32(sum4), vmulq_f32(vwd, vdupq_n_f32(xm[k][b].d)));
                }
            }
            for (int k = 0; k < 4; ++k) {
                vst1q_f32(y + static_cast<size_t>(m + k) * totalRows + rBase, acc[k]);
            }
        }

        // Remaining tokens (1..3): 4 rows x 1 token (vectorized across 4 rows)
        for (; m < M; ++m) {
            const ActQ8 *xm = x + static_cast<size_t>(m) * nb;
            float32x4_t acc = vdupq_n_f32(0.0f);
            for (int b = 0; b < nb; ++b) {
                const BlockQ4_0_4x8 &blk = tileRow[b];
                const int8x16_t xLo = vld1q_s8(xm[b].qs);
                const int8x16_t xHi = vld1q_s8(xm[b].qs + 16);
                const float32x4_t vwd = vcvt_f32_f16(vreinterpret_f16_u16(vld1_u16(blk.d)));
                int32x4_t d[4];
                for (int r = 0; r < 4; ++r) {
                    const uint8x16_t packed = vld1q_u8(blk.qs[r]);
                    const int8x16_t wLo = vreinterpretq_s8_u8(vandq_u8(packed, mask0f));
                    const int8x16_t wHi = vreinterpretq_s8_u8(vshrq_n_u8(packed, 4));
                    d[r] = sdot32Vec(wLo, wHi, xLo, xHi);
                }
                const int32x4_t sum4 = vaddq_s32(vpaddq_s32(vpaddq_s32(d[0], d[1]), vpaddq_s32(d[2], d[3])),
                                                 vdupq_n_s32(xm[b].neg8_sum));
                acc = vfmaq_f32(acc, vcvtq_f32_s32(sum4), vmulq_f32(vwd, vdupq_n_f32(xm[b].d)));
            }
            vst1q_f32(y + static_cast<size_t>(m) * totalRows + rBase, acc);
        }
    }
}

void gemmQ8_0Dotprod(const BlockQ8_0 *w, const ActQ8 *x, float *y, int rBegin, int rEnd,
                     int totalRows, int nb, int M) {
    int r = rBegin;
    // 4 rows x 4 tokens (halves activation loads vs 2-row blocking and eliminates scalar vaddvq_s32 stalls)
    for (; r + 3 < rEnd; r += 4) {
        const BlockQ8_0 *w0 = w + static_cast<size_t>(r + 0) * nb;
        const BlockQ8_0 *w1 = w + static_cast<size_t>(r + 1) * nb;
        const BlockQ8_0 *w2 = w + static_cast<size_t>(r + 2) * nb;
        const BlockQ8_0 *w3 = w + static_cast<size_t>(r + 3) * nb;
        int m = 0;
        for (; m + 3 < M; m += 4) {
            const ActQ8 *xm[4] = {
                x + static_cast<size_t>(m + 0) * nb,
                x + static_cast<size_t>(m + 1) * nb,
                x + static_cast<size_t>(m + 2) * nb,
                x + static_cast<size_t>(m + 3) * nb,
            };
            float32x4_t acc[4] = {vdupq_n_f32(0.0f), vdupq_n_f32(0.0f), vdupq_n_f32(0.0f), vdupq_n_f32(0.0f)};
            for (int b = 0; b < nb; ++b) {
                const uint16_t rawD[4] = {w0[b].d, w1[b].d, w2[b].d, w3[b].d};
                const float32x4_t vwd = vcvt_f32_f16(vreinterpret_f16_u16(vld1_u16(rawD)));
                const int8x16_t w0Lo = vld1q_s8(w0[b].qs), w0Hi = vld1q_s8(w0[b].qs + 16);
                const int8x16_t w1Lo = vld1q_s8(w1[b].qs), w1Hi = vld1q_s8(w1[b].qs + 16);
                const int8x16_t w2Lo = vld1q_s8(w2[b].qs), w2Hi = vld1q_s8(w2[b].qs + 16);
                const int8x16_t w3Lo = vld1q_s8(w3[b].qs), w3Hi = vld1q_s8(w3[b].qs + 16);
                for (int k = 0; k < 4; ++k) {
                    const int8x16_t xLo = vld1q_s8(xm[k][b].qs);
                    const int8x16_t xHi = vld1q_s8(xm[k][b].qs + 16);
                    const int32x4_t d0 = sdot32Vec(w0Lo, w0Hi, xLo, xHi);
                    const int32x4_t d1 = sdot32Vec(w1Lo, w1Hi, xLo, xHi);
                    const int32x4_t d2 = sdot32Vec(w2Lo, w2Hi, xLo, xHi);
                    const int32x4_t d3 = sdot32Vec(w3Lo, w3Hi, xLo, xHi);
                    const int32x4_t sum4 = vpaddq_s32(vpaddq_s32(d0, d1), vpaddq_s32(d2, d3));
                    acc[k] = vfmaq_f32(acc[k], vcvtq_f32_s32(sum4), vmulq_f32(vwd, vdupq_n_f32(xm[k][b].d)));
                }
            }
            for (int k = 0; k < 4; ++k) {
                vst1q_f32(y + static_cast<size_t>(m + k) * totalRows + r, acc[k]);
            }
        }
        for (; m < M; ++m) {
            const ActQ8 *xm = x + static_cast<size_t>(m) * nb;
            float32x4_t acc = vdupq_n_f32(0.0f);
            for (int b = 0; b < nb; ++b) {
                const uint16_t rawD[4] = {w0[b].d, w1[b].d, w2[b].d, w3[b].d};
                const float32x4_t vwd = vcvt_f32_f16(vreinterpret_f16_u16(vld1_u16(rawD)));
                const int8x16_t xLo = vld1q_s8(xm[b].qs);
                const int8x16_t xHi = vld1q_s8(xm[b].qs + 16);
                const int32x4_t d0 = sdot32Vec(vld1q_s8(w0[b].qs), vld1q_s8(w0[b].qs + 16), xLo, xHi);
                const int32x4_t d1 = sdot32Vec(vld1q_s8(w1[b].qs), vld1q_s8(w1[b].qs + 16), xLo, xHi);
                const int32x4_t d2 = sdot32Vec(vld1q_s8(w2[b].qs), vld1q_s8(w2[b].qs + 16), xLo, xHi);
                const int32x4_t d3 = sdot32Vec(vld1q_s8(w3[b].qs), vld1q_s8(w3[b].qs + 16), xLo, xHi);
                const int32x4_t sum4 = vpaddq_s32(vpaddq_s32(d0, d1), vpaddq_s32(d2, d3));
                acc = vfmaq_f32(acc, vcvtq_f32_s32(sum4), vmulq_f32(vwd, vdupq_n_f32(xm[b].d)));
            }
            vst1q_f32(y + static_cast<size_t>(m) * totalRows + r, acc);
        }
    }
    for (; r < rEnd; ++r) {
        const BlockQ8_0 *w0 = w + static_cast<size_t>(r) * nb;
        for (int m = 0; m < M; ++m) {
            const ActQ8 *xm = x + static_cast<size_t>(m) * nb;
            float a0 = 0.0f;
            for (int b = 0; b < nb; ++b) {
                a0 += static_cast<float>(sdot32(vld1q_s8(w0[b].qs), vld1q_s8(w0[b].qs + 16),
                                                vld1q_s8(xm[b].qs), vld1q_s8(xm[b].qs + 16))) *
                      (fp16ToF32Arm(w0[b].d) * xm[b].d);
            }
            y[static_cast<size_t>(m) * totalRows + r] = a0;
        }
    }
}

}  // namespace

const KernelOps &neonDotprodKernels() {
    static const KernelOps kOps = [] {
        KernelOps ops = neonKernels();
        ops.name = "arm64-neon+sdot";
        ops.gemmQ4_0_4x8 = gemmQ4_0_4x8Dotprod;
        ops.gemmQ8_0 = gemmQ8_0Dotprod;
        return ops;
    }();
    return kOps;
}

}  // namespace sblm

#endif  // (defined(__aarch64__) || defined(_M_ARM64)) && defined(SBLM_ENABLE_ARM_DOTPROD)
