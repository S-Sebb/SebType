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

inline int32_t sdot32(int8x16_t wLo, int8x16_t wHi, int8x16_t xLo, int8x16_t xHi) {
    int32x4_t acc = vdupq_n_s32(0);
    acc = vdotq_s32(acc, wLo, xLo);
    acc = vdotq_s32(acc, wHi, xHi);
    return vaddvq_s32(acc);
}

void gemmQ4_0_4x8Dotprod(const BlockQ4_0_4x8 *w, const ActQ8 *x, float *y, int gBegin, int gEnd,
                         int totalRows, int nb, int M) {
    const uint8x16_t mask0f = vdupq_n_u8(0x0F);
    const int8x16_t v8 = vdupq_n_s8(8);

    for (int g = gBegin; g < gEnd; ++g) {
        const BlockQ4_0_4x8 *tileRow = w + static_cast<size_t>(g) * nb;
        const int rBase = g * 4;
        int m = 0;

        // 4 rows x 4 tokens (ARM64 has 32 NEON registers -> 16 accumulators with zero spills!)
        for (; m + 3 < M; m += 4) {
            const ActQ8 *xm[4] = {
                x + static_cast<size_t>(m + 0) * nb,
                x + static_cast<size_t>(m + 1) * nb,
                x + static_cast<size_t>(m + 2) * nb,
                x + static_cast<size_t>(m + 3) * nb,
            };
            float acc[4][4] = {};
            for (int b = 0; b < nb; ++b) {
                const BlockQ4_0_4x8 &blk = tileRow[b];
                int8x16_t xLo[4], xHi[4];
                float xd[4];
                for (int k = 0; k < 4; ++k) {
                    xLo[k] = vld1q_s8(xm[k][b].qs);
                    xHi[k] = vld1q_s8(xm[k][b].qs + 16);
                    xd[k] = xm[k][b].d;
                }
                float wd[4];
                vst1q_f32(wd, vcvt_f32_f16(vreinterpret_f16_u16(vld1_u16(blk.d))));
                for (int r = 0; r < 4; ++r) {
                    const uint8x16_t packed = vld1q_u8(blk.qs[r]);
                    const int8x16_t wLo = vsubq_s8(vreinterpretq_s8_u8(vandq_u8(packed, mask0f)), v8);
                    const int8x16_t wHi = vsubq_s8(vreinterpretq_s8_u8(vshrq_n_u8(packed, 4)), v8);
                    const float wdr = wd[r];
                    for (int k = 0; k < 4; ++k) {
                        acc[r][k] += static_cast<float>(sdot32(wLo, wHi, xLo[k], xHi[k])) * (wdr * xd[k]);
                    }
                }
            }
            for (int k = 0; k < 4; ++k) {
                float *yk = y + static_cast<size_t>(m + k) * totalRows + rBase;
                yk[0] = acc[0][k];
                yk[1] = acc[1][k];
                yk[2] = acc[2][k];
                yk[3] = acc[3][k];
            }
        }

        // Remaining tokens (1..3): 4 rows x 1 token
        for (; m < M; ++m) {
            const ActQ8 *xm = x + static_cast<size_t>(m) * nb;
            float acc[4] = {0.0f, 0.0f, 0.0f, 0.0f};
            for (int b = 0; b < nb; ++b) {
                const BlockQ4_0_4x8 &blk = tileRow[b];
                const int8x16_t xLo = vld1q_s8(xm[b].qs);
                const int8x16_t xHi = vld1q_s8(xm[b].qs + 16);
                const float xd = xm[b].d;
                float wd[4];
                vst1q_f32(wd, vcvt_f32_f16(vreinterpret_f16_u16(vld1_u16(blk.d))));
                for (int r = 0; r < 4; ++r) {
                    const uint8x16_t packed = vld1q_u8(blk.qs[r]);
                    const int8x16_t wLo = vsubq_s8(vreinterpretq_s8_u8(vandq_u8(packed, mask0f)), v8);
                    const int8x16_t wHi = vsubq_s8(vreinterpretq_s8_u8(vshrq_n_u8(packed, 4)), v8);
                    acc[r] += static_cast<float>(sdot32(wLo, wHi, xLo, xHi)) * (wd[r] * xd);
                }
            }
            float *ym = y + static_cast<size_t>(m) * totalRows + rBase;
            ym[0] = acc[0];
            ym[1] = acc[1];
            ym[2] = acc[2];
            ym[3] = acc[3];
        }
    }
}

void gemmQ8_0Dotprod(const BlockQ8_0 *w, const ActQ8 *x, float *y, int rBegin, int rEnd,
                     int totalRows, int nb, int M) {
    int r = rBegin;
    for (; r + 1 < rEnd; r += 2) {
        const BlockQ8_0 *w0 = w + static_cast<size_t>(r + 0) * nb;
        const BlockQ8_0 *w1 = w + static_cast<size_t>(r + 1) * nb;
        int m = 0;
        for (; m + 3 < M; m += 4) {
            const ActQ8 *xm[4] = {
                x + static_cast<size_t>(m + 0) * nb,
                x + static_cast<size_t>(m + 1) * nb,
                x + static_cast<size_t>(m + 2) * nb,
                x + static_cast<size_t>(m + 3) * nb,
            };
            float a0[4] = {}, a1[4] = {};
            for (int b = 0; b < nb; ++b) {
                const int8x16_t w0Lo = vld1q_s8(w0[b].qs);
                const int8x16_t w0Hi = vld1q_s8(w0[b].qs + 16);
                const float wd0 = fp16ToF32Arm(w0[b].d);
                const int8x16_t w1Lo = vld1q_s8(w1[b].qs);
                const int8x16_t w1Hi = vld1q_s8(w1[b].qs + 16);
                const float wd1 = fp16ToF32Arm(w1[b].d);
                for (int k = 0; k < 4; ++k) {
                    const int8x16_t xLo = vld1q_s8(xm[k][b].qs);
                    const int8x16_t xHi = vld1q_s8(xm[k][b].qs + 16);
                    const float xd = xm[k][b].d;
                    a0[k] += static_cast<float>(sdot32(w0Lo, w0Hi, xLo, xHi)) * (wd0 * xd);
                    a1[k] += static_cast<float>(sdot32(w1Lo, w1Hi, xLo, xHi)) * (wd1 * xd);
                }
            }
            for (int k = 0; k < 4; ++k) {
                y[static_cast<size_t>(m + k) * totalRows + r + 0] = a0[k];
                y[static_cast<size_t>(m + k) * totalRows + r + 1] = a1[k];
            }
        }
        for (; m < M; ++m) {
            const ActQ8 *xm = x + static_cast<size_t>(m) * nb;
            float a0 = 0.0f, a1 = 0.0f;
            for (int b = 0; b < nb; ++b) {
                const int8x16_t xLo = vld1q_s8(xm[b].qs);
                const int8x16_t xHi = vld1q_s8(xm[b].qs + 16);
                const float xd = xm[b].d;
                a0 += static_cast<float>(sdot32(vld1q_s8(w0[b].qs), vld1q_s8(w0[b].qs + 16), xLo, xHi)) *
                      (fp16ToF32Arm(w0[b].d) * xd);
                a1 += static_cast<float>(sdot32(vld1q_s8(w1[b].qs), vld1q_s8(w1[b].qs + 16), xLo, xHi)) *
                      (fp16ToF32Arm(w1[b].d) * xd);
            }
            y[static_cast<size_t>(m) * totalRows + r + 0] = a0;
            y[static_cast<size_t>(m) * totalRows + r + 1] = a1;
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
