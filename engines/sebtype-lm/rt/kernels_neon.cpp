// SebType zero-dependency inference runtime (sebtype-rt): ARM64 baseline NEON (ARMv8.0-A) kernels.
// Runs cleanly on every ARM64 CPU without requiring ARMv8.2+ dotprod extensions.
// Apache-2.0, SebType.
#if defined(__aarch64__) || defined(_M_ARM64)

#include "sblm_kernels.h"

#include <arm_neon.h>

#include <algorithm>
#include <cmath>
#include <cstdint>

namespace sblm {
namespace {

inline float fp16ToF32Arm(uint16_t h) {
    return fp16ToF32Scalar(h);
}

inline int32_t dotS8x16Baseline(int8x16_t a, int8x16_t b) {
    const int16x8_t pLo = vmull_s8(vget_low_s8(a), vget_low_s8(b));
    const int16x8_t pHi = vmull_s8(vget_high_s8(a), vget_high_s8(b));
    const int32x4_t s = vpadalq_s16(vpaddlq_s16(pLo), pHi);
    return vaddvq_s32(s);
}

void quantizeRowQ8Neon(const float *x, ActQ8 *out, int cols) {
    const int nb = cols / kQuantGroup;
    for (int b = 0; b < nb; ++b) {
        const float *xb = x + b * kQuantGroup;
        float32x4_t vmax = vdupq_n_f32(0.0f);
        for (int j = 0; j < kQuantGroup; j += 4) {
            vmax = vmaxq_f32(vmax, vabsq_f32(vld1q_f32(xb + j)));
        }
        const float maxAbs = vmaxvq_f32(vmax);
        const float d = maxAbs / 127.0f;
        const float invD = (d > 0.0f) ? (1.0f / d) : 0.0f;
        out[b].d = d;
        const float32x4_t vInv = vdupq_n_f32(invD);
        const int32x4_t cMin = vdupq_n_s32(-127);
        const int32x4_t cMax = vdupq_n_s32(127);
        int32_t sum = 0;
        for (int j = 0; j < kQuantGroup; j += 8) {
            const int32x4_t i0 = vminq_s32(vmaxq_s32(vcvtnq_s32_f32(vmulq_f32(vld1q_f32(xb + j), vInv)), cMin), cMax);
            const int32x4_t i1 = vminq_s32(vmaxq_s32(vcvtnq_s32_f32(vmulq_f32(vld1q_f32(xb + j + 4), vInv)), cMin), cMax);
            sum += vaddvq_s32(i0) + vaddvq_s32(i1);
            const int16x8_t p16 = vcombine_s16(vmovn_s32(i0), vmovn_s32(i1));
            vst1_s8(out[b].qs + j, vmovn_s16(p16));
        }
        out[b].neg8_sum = -8 * sum;
    }
}

void gemmQ4_0_4x8Neon(const BlockQ4_0_4x8 *w, const ActQ8 *x, float *y, int gBegin, int gEnd,
                      int totalRows, int nb, int M) {
    const uint8x16_t mask0f = vdupq_n_u8(0x0F);
    const int8x16_t v8 = vdupq_n_s8(8);

    for (int g = gBegin; g < gEnd; ++g) {
        const BlockQ4_0_4x8 *tileRow = w + static_cast<size_t>(g) * nb;
        const int rBase = g * 4;
        for (int m = 0; m < M; ++m) {
            const ActQ8 *xm = x + static_cast<size_t>(m) * nb;
            float acc[4] = {0.0f, 0.0f, 0.0f, 0.0f};
            for (int b = 0; b < nb; ++b) {
                const BlockQ4_0_4x8 &blk = tileRow[b];
                const int8x16_t xLo = vld1q_s8(xm[b].qs);
                const int8x16_t xHi = vld1q_s8(xm[b].qs + 16);
                const float xd = xm[b].d;
                for (int r = 0; r < 4; ++r) {
                    const uint8x16_t packed = vld1q_u8(blk.qs[r]);
                    const int8x16_t wLo = vsubq_s8(vreinterpretq_s8_u8(vandq_u8(packed, mask0f)), v8);
                    const int8x16_t wHi = vsubq_s8(vreinterpretq_s8_u8(vshrq_n_u8(packed, 4)), v8);
                    const int32_t isum = dotS8x16Baseline(wLo, xLo) + dotS8x16Baseline(wHi, xHi);
                    acc[r] += static_cast<float>(isum) * (fp16ToF32Arm(blk.d[r]) * xd);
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

void gemmQ8_0Neon(const BlockQ8_0 *w, const ActQ8 *x, float *y, int rBegin, int rEnd,
                  int totalRows, int nb, int M) {
    for (int r = rBegin; r < rEnd; ++r) {
        const BlockQ8_0 *wRow = w + static_cast<size_t>(r) * nb;
        for (int m = 0; m < M; ++m) {
            const ActQ8 *xm = x + static_cast<size_t>(m) * nb;
            float acc = 0.0f;
            for (int b = 0; b < nb; ++b) {
                const int8x16_t wLo = vld1q_s8(wRow[b].qs);
                const int8x16_t wHi = vld1q_s8(wRow[b].qs + 16);
                const int8x16_t xLo = vld1q_s8(xm[b].qs);
                const int8x16_t xHi = vld1q_s8(xm[b].qs + 16);
                const int32_t isum = dotS8x16Baseline(wLo, xLo) + dotS8x16Baseline(wHi, xHi);
                acc += static_cast<float>(isum) * (fp16ToF32Arm(wRow[b].d) * xm[b].d);
            }
            y[static_cast<size_t>(m) * totalRows + r] = acc;
        }
    }
}

void dequantQ8_0RowNeon(const BlockQ8_0 *w, float *out, int nb) {
    for (int b = 0; b < nb; ++b) {
        const float32x4_t vd = vdupq_n_f32(fp16ToF32Arm(w[b].d));
        float *dst = out + b * kQuantGroup;
        for (int k = 0; k < 32; k += 8) {
            const int16x8_t q16 = vmovl_s8(vld1_s8(w[b].qs + k));
            vst1q_f32(dst + k + 0, vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(q16))), vd));
            vst1q_f32(dst + k + 4, vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_high_s16(q16))), vd));
        }
    }
}

void dequantQ4_0RowNeon(const BlockQ4_0 *w, float *out, int nb) {
    const uint8x16_t mask0f = vdupq_n_u8(0x0F);
    const int8x16_t v8 = vdupq_n_s8(8);
    for (int b = 0; b < nb; ++b) {
        const float32x4_t vd = vdupq_n_f32(fp16ToF32Arm(w[b].d));
        const uint8x16_t packed = vld1q_u8(w[b].qs);
        const int8x16_t lo = vsubq_s8(vreinterpretq_s8_u8(vandq_u8(packed, mask0f)), v8);
        const int8x16_t hi = vsubq_s8(vreinterpretq_s8_u8(vshrq_n_u8(packed, 4)), v8);
        float *dst = out + b * kQuantGroup;
        auto store16 = [&](int8x16_t q, float *p) {
            const int16x8_t qLo = vmovl_s8(vget_low_s8(q));
            const int16x8_t qHi = vmovl_s8(vget_high_s8(q));
            vst1q_f32(p + 0, vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(qLo))), vd));
            vst1q_f32(p + 4, vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_high_s16(qLo))), vd));
            vst1q_f32(p + 8, vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_low_s16(qHi))), vd));
            vst1q_f32(p + 12, vmulq_f32(vcvtq_f32_s32(vmovl_s16(vget_high_s16(qHi))), vd));
        };
        store16(lo, dst);
        store16(hi, dst + 16);
    }
}

void rmsNormNeon(const float *x, const float *weight, float *out, int n, float eps) {
    float32x4_t acc = vdupq_n_f32(0.0f);
    int i = 0;
    for (; i + 3 < n; i += 4) {
        const float32x4_t v = vld1q_f32(x + i);
        acc = vfmaq_f32(acc, v, v);
    }
    float ss = vaddvq_f32(acc);
    for (; i < n; ++i) ss += x[i] * x[i];
    const float invRms = 1.0f / std::sqrt(ss / static_cast<float>(n) + eps);
    const float32x4_t vInv = vdupq_n_f32(invRms);
    i = 0;
    for (; i + 3 < n; i += 4) {
        const float32x4_t v = vld1q_f32(x + i);
        const float32x4_t w = vld1q_f32(weight + i);
        vst1q_f32(out + i, vmulq_f32(vmulq_f32(v, vInv), w));
    }
    for (; i < n; ++i) out[i] = x[i] * invRms * weight[i];
}

float dotF32F16Neon(const float *a, const uint16_t *b, int n) {
    float32x4_t acc = vdupq_n_f32(0.0f);
    int i = 0;
    for (; i + 3 < n; i += 4) {
        const float32x4_t va = vld1q_f32(a + i);
        const float16x4_t h = vreinterpret_f16_u16(vld1_u16(b + i));
        acc = vfmaq_f32(acc, va, vcvt_f32_f16(h));
    }
    float sum = vaddvq_f32(acc);
    for (; i < n; ++i) sum += a[i] * fp16ToF32Arm(b[i]);
    return sum;
}

void axpyF32F16Neon(float *out, const uint16_t *v, float scale, int n) {
    const float32x4_t vs = vdupq_n_f32(scale);
    int i = 0;
    for (; i + 3 < n; i += 4) {
        const float32x4_t vo = vld1q_f32(out + i);
        const float16x4_t h = vreinterpret_f16_u16(vld1_u16(v + i));
        vst1q_f32(out + i, vfmaq_f32(vo, vs, vcvt_f32_f16(h)));
    }
    for (; i < n; ++i) out[i] += scale * fp16ToF32Arm(v[i]);
}

void f32ToFp16RowNeon(const float *src, uint16_t *dst, int n) {
    int i = 0;
    for (; i + 3 < n; i += 4) {
        const float16x4_t h = vcvt_f16_f32(vld1q_f32(src + i));
        vst1_u16(dst + i, vreinterpret_u16_f16(h));
    }
    for (; i < n; ++i) dst[i] = f32ToFp16Scalar(src[i]);
}

inline float32x4_t bf16x4ToF32Neon(const uint16_t *p) {
    const uint32x4_t u32 = vshlq_n_u32(vmovl_u16(vld1_u16(p)), 16);
    return vreinterpretq_f32_u32(u32);
}

void f32ToBf16RowNeon(const float *src, uint16_t *dst, int n) {
    const uint32x4_t c7fff = vdupq_n_u32(0x00007FFFu);
    const uint32x4_t c1 = vdupq_n_u32(1u);
    const uint32x4_t cAbsMask = vdupq_n_u32(0x7FFFFFFFu);
    const uint32x4_t cInf = vdupq_n_u32(0x7F800000u);
    const uint32x4_t cQnan = vdupq_n_u32(0x0040u);
    int i = 0;
    for (; i + 3 < n; i += 4) {
        const uint32x4_t bits = vreinterpretq_u32_f32(vld1q_f32(src + i));
        const uint32x4_t isNan = vcgtq_u32(vandq_u32(bits, cAbsMask), cInf);
        const uint32x4_t lsb = vandq_u32(vshrq_n_u32(bits, 16), c1);
        const uint32x4_t bias = vaddq_u32(c7fff, lsb);
        const uint32x4_t rounded = vshrq_n_u32(vaddq_u32(bits, bias), 16);
        const uint32x4_t nanVal = vorrq_u32(vshrq_n_u32(bits, 16), cQnan);
        const uint32x4_t res32 = vbslq_u32(isNan, nanVal, rounded);
        vst1_u16(dst + i, vmovn_u32(res32));
    }
    for (; i < n; ++i) dst[i] = f32ToBf16Scalar(src[i]);
}

void canonConvAddNeon(float *xm, const uint16_t *x1, const uint16_t *x2, const uint16_t *x3,
                      const float *w0, const float *w1, const float *w2, const float *w3, int n) {
    int d = 0;
    for (; d + 3 < n; d += 4) {
        const float32x4_t vx = vld1q_f32(xm + d);
        float32x4_t vy = vmulq_f32(vld1q_f32(w3 + d), vx);
        if (x1) vy = vfmaq_f32(vy, vld1q_f32(w2 + d), bf16x4ToF32Neon(x1 + d));
        if (x2) vy = vfmaq_f32(vy, vld1q_f32(w1 + d), bf16x4ToF32Neon(x2 + d));
        if (x3) vy = vfmaq_f32(vy, vld1q_f32(w0 + d), bf16x4ToF32Neon(x3 + d));
        vst1q_f32(xm + d, vaddq_f32(vx, vy));
    }
    for (; d < n; ++d) {
        float y = w3[d] * xm[d];
        if (x1) y += w2[d] * bf16ToF32Scalar(x1[d]);
        if (x2) y += w1[d] * bf16ToF32Scalar(x2[d]);
        if (x3) y += w0[d] * bf16ToF32Scalar(x3[d]);
        xm[d] += y;
    }
}

}  // namespace

const KernelOps &neonKernels() {
    static const KernelOps kOps = {
        "arm64-neon",
        quantizeRowQ8Neon,
        gemmQ4_0_4x8Neon,
        gemmQ8_0Neon,
        dequantQ8_0RowNeon,
        dequantQ4_0RowNeon,
        rmsNormNeon,
        dotF32F16Neon,
        axpyF32F16Neon,
        f32ToFp16RowNeon,
        f32ToBf16RowNeon,
        canonConvAddNeon,
    };
    return kOps;
}

}  // namespace sblm

#endif  // defined(__aarch64__) || defined(_M_ARM64)
