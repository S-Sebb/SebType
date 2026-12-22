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
    return vgetq_lane_f32(vcvt_f32_f16(vreinterpret_f16_u16(vdup_n_u16(h))), 0);
}

inline int32x4_t dotS8x32VecBaseline(int8x16_t aLo, int8x16_t aHi, int8x16_t bLo, int8x16_t bHi) {
    const int16x8_t p0 = vmull_s8(vget_low_s8(aLo), vget_low_s8(bLo));
    const int16x8_t p1 = vmull_s8(vget_high_s8(aLo), vget_high_s8(bLo));
    const int16x8_t p2 = vmull_s8(vget_low_s8(aHi), vget_low_s8(bHi));
    const int16x8_t p3 = vmull_s8(vget_high_s8(aHi), vget_high_s8(bHi));
    const int32x4_t s0 = vpadalq_s16(vpaddlq_s16(p0), p1);
    const int32x4_t s1 = vpadalq_s16(vpaddlq_s16(p2), p3);
    return vaddq_s32(s0, s1);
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

    for (int g = gBegin; g < gEnd; ++g) {
        const BlockQ4_0_4x8 *tileRow = w + static_cast<size_t>(g) * nb;
        const int rBase = g * 4;
        int m = 0;

        // 4 rows x 2 tokens: unpack weights once per block and use neg8_sum + 4-row vpaddq_s32 + vfmaq_f32.
        for (; m + 1 < M; m += 2) {
            const ActQ8 *x0 = x + static_cast<size_t>(m + 0) * nb;
            const ActQ8 *x1 = x + static_cast<size_t>(m + 1) * nb;
            float32x4_t acc0 = vdupq_n_f32(0.0f);
            float32x4_t acc1 = vdupq_n_f32(0.0f);
            for (int b = 0; b < nb; ++b) {
                const BlockQ4_0_4x8 &blk = tileRow[b];
                const float32x4_t vwd = vcvt_f32_f16(vreinterpret_f16_u16(vld1_u16(blk.d)));
                int8x16_t wLo[4], wHi[4];
                for (int r = 0; r < 4; ++r) {
                    const uint8x16_t packed = vld1q_u8(blk.qs[r]);
                    wLo[r] = vreinterpretq_s8_u8(vandq_u8(packed, mask0f));
                    wHi[r] = vreinterpretq_s8_u8(vshrq_n_u8(packed, 4));
                }
                {
                    const int8x16_t xl = vld1q_s8(x0[b].qs);
                    const int8x16_t xh = vld1q_s8(x0[b].qs + 16);
                    const int32x4_t d0 = dotS8x32VecBaseline(wLo[0], wHi[0], xl, xh);
                    const int32x4_t d1 = dotS8x32VecBaseline(wLo[1], wHi[1], xl, xh);
                    const int32x4_t d2 = dotS8x32VecBaseline(wLo[2], wHi[2], xl, xh);
                    const int32x4_t d3 = dotS8x32VecBaseline(wLo[3], wHi[3], xl, xh);
                    const int32x4_t sum4 = vaddq_s32(vpaddq_s32(vpaddq_s32(d0, d1), vpaddq_s32(d2, d3)),
                                                     vdupq_n_s32(x0[b].neg8_sum));
                    acc0 = vfmaq_f32(acc0, vcvtq_f32_s32(sum4), vmulq_f32(vwd, vdupq_n_f32(x0[b].d)));
                }
                {
                    const int8x16_t xl = vld1q_s8(x1[b].qs);
                    const int8x16_t xh = vld1q_s8(x1[b].qs + 16);
                    const int32x4_t d0 = dotS8x32VecBaseline(wLo[0], wHi[0], xl, xh);
                    const int32x4_t d1 = dotS8x32VecBaseline(wLo[1], wHi[1], xl, xh);
                    const int32x4_t d2 = dotS8x32VecBaseline(wLo[2], wHi[2], xl, xh);
                    const int32x4_t d3 = dotS8x32VecBaseline(wLo[3], wHi[3], xl, xh);
                    const int32x4_t sum4 = vaddq_s32(vpaddq_s32(vpaddq_s32(d0, d1), vpaddq_s32(d2, d3)),
                                                     vdupq_n_s32(x1[b].neg8_sum));
                    acc1 = vfmaq_f32(acc1, vcvtq_f32_s32(sum4), vmulq_f32(vwd, vdupq_n_f32(x1[b].d)));
                }
            }
            vst1q_f32(y + static_cast<size_t>(m + 0) * totalRows + rBase, acc0);
            vst1q_f32(y + static_cast<size_t>(m + 1) * totalRows + rBase, acc1);
        }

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
                    d[r] = dotS8x32VecBaseline(wLo, wHi, xLo, xHi);
                }
                const int32x4_t sum4 = vaddq_s32(vpaddq_s32(vpaddq_s32(d[0], d[1]), vpaddq_s32(d[2], d[3])),
                                                 vdupq_n_s32(xm[b].neg8_sum));
                acc = vfmaq_f32(acc, vcvtq_f32_s32(sum4), vmulq_f32(vwd, vdupq_n_f32(xm[b].d)));
            }
            vst1q_f32(y + static_cast<size_t>(m) * totalRows + rBase, acc);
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

constexpr float kCanonFp16Threshold = 32768.0f;

float f32ToScaledFp16RowNeon(const float *src, uint16_t *dst, int n) {
    float32x4_t vmax = vdupq_n_f32(0.0f);
    int i = 0;
    for (; i + 3 < n; i += 4) {
        vmax = vmaxq_f32(vmax, vabsq_f32(vld1q_f32(src + i)));
    }
    float maxAbs = vmaxvq_f32(vmax);
    for (; i < n; ++i) {
        const float a = std::fabs(src[i]);
        if (a > maxAbs) maxAbs = a;
    }
    if (!std::isfinite(maxAbs) || maxAbs <= kCanonFp16Threshold) {
        f32ToFp16RowNeon(src, dst, n);
        return 1.0f;
    }
    int exp = 0;
    std::frexp(maxAbs / kCanonFp16Threshold, &exp);
    const float scale = std::ldexp(1.0f, exp);  // exact power of two -> zero mantissa rounding on scale/unscale
    const float invScale = std::ldexp(1.0f, -exp);
    const float32x4_t vInv = vdupq_n_f32(invScale);
    i = 0;
    for (; i + 3 < n; i += 4) {
        const float16x4_t h = vcvt_f16_f32(vmulq_f32(vld1q_f32(src + i), vInv));
        vst1_u16(dst + i, vreinterpret_u16_f16(h));
    }
    for (; i < n; ++i) dst[i] = f32ToFp16Scalar(src[i] * invScale);
    return scale;
}

void canonConvAddNeon(float *xm, const uint16_t *x1, float s1, const uint16_t *x2, float s2,
                      const uint16_t *x3, float s3,
                      const float *w0, const float *w1, const float *w2, const float *w3, int n) {
    const float32x4_t vs1 = vdupq_n_f32(s1);
    const float32x4_t vs2 = vdupq_n_f32(s2);
    const float32x4_t vs3 = vdupq_n_f32(s3);
    int d = 0;
    for (; d + 3 < n; d += 4) {
        const float32x4_t vx = vld1q_f32(xm + d);
        float32x4_t vy = vmulq_f32(vld1q_f32(w3 + d), vx);
        if (x1) {
            const float32x4_t v1 = vmulq_f32(vcvt_f32_f16(vreinterpret_f16_u16(vld1_u16(x1 + d))), vs1);
            vy = vfmaq_f32(vy, vld1q_f32(w2 + d), v1);
        }
        if (x2) {
            const float32x4_t v2 = vmulq_f32(vcvt_f32_f16(vreinterpret_f16_u16(vld1_u16(x2 + d))), vs2);
            vy = vfmaq_f32(vy, vld1q_f32(w1 + d), v2);
        }
        if (x3) {
            const float32x4_t v3 = vmulq_f32(vcvt_f32_f16(vreinterpret_f16_u16(vld1_u16(x3 + d))), vs3);
            vy = vfmaq_f32(vy, vld1q_f32(w0 + d), v3);
        }
        vst1q_f32(xm + d, vaddq_f32(vx, vy));
    }
    for (; d < n; ++d) {
        float y = w3[d] * xm[d];
        if (x1) y += w2[d] * (fp16ToF32Arm(x1[d]) * s1);
        if (x2) y += w1[d] * (fp16ToF32Arm(x2[d]) * s2);
        if (x3) y += w0[d] * (fp16ToF32Arm(x3[d]) * s3);
        xm[d] += y;
    }
}

void matvecF32Neon(const float *w, const float *x, float *y, int rows, int cols) {
    int r = 0;
    for (; r + 3 < rows; r += 4) {
        const float *w0 = w + static_cast<size_t>(r + 0) * cols;
        const float *w1 = w + static_cast<size_t>(r + 1) * cols;
        const float *w2 = w + static_cast<size_t>(r + 2) * cols;
        const float *w3 = w + static_cast<size_t>(r + 3) * cols;
        float32x4_t a0 = vdupq_n_f32(0.0f);
        float32x4_t a1 = vdupq_n_f32(0.0f);
        float32x4_t a2 = vdupq_n_f32(0.0f);
        float32x4_t a3 = vdupq_n_f32(0.0f);
        int k = 0;
        for (; k + 3 < cols; k += 4) {
            const float32x4_t vx = vld1q_f32(x + k);
            a0 = vfmaq_f32(a0, vld1q_f32(w0 + k), vx);
            a1 = vfmaq_f32(a1, vld1q_f32(w1 + k), vx);
            a2 = vfmaq_f32(a2, vld1q_f32(w2 + k), vx);
            a3 = vfmaq_f32(a3, vld1q_f32(w3 + k), vx);
        }
        float32x4_t sums = vpaddq_f32(vpaddq_f32(a0, a1), vpaddq_f32(a2, a3));
        if (k < cols) {
            float s[4];
            vst1q_f32(s, sums);
            for (; k < cols; ++k) {
                const float xv = x[k];
                s[0] += w0[k] * xv;
                s[1] += w1[k] * xv;
                s[2] += w2[k] * xv;
                s[3] += w3[k] * xv;
            }
            y[r + 0] = s[0];
            y[r + 1] = s[1];
            y[r + 2] = s[2];
            y[r + 3] = s[3];
        } else {
            vst1q_f32(y + r, sums);
        }
    }
    for (; r < rows; ++r) {
        const float *w0 = w + static_cast<size_t>(r) * cols;
        float32x4_t a0 = vdupq_n_f32(0.0f);
        int k = 0;
        for (; k + 3 < cols; k += 4) {
            a0 = vfmaq_f32(a0, vld1q_f32(w0 + k), vld1q_f32(x + k));
        }
        float s0 = vaddvq_f32(a0);
        for (; k < cols; ++k) s0 += w0[k] * x[k];
        y[r] = s0;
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
        f32ToScaledFp16RowNeon,
        canonConvAddNeon,
        matvecF32Neon,
    };
    return kOps;
}

}  // namespace sblm

#endif  // defined(__aarch64__) || defined(_M_ARM64)
