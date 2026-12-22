// SebType zero-dependency inference runtime (sebtype-rt): portable scalar kernels & runtime CPU dispatch.
// Apache-2.0, SebType.
#include "sblm_kernels.h"

#include <algorithm>
#include <cmath>
#include <mutex>

#if defined(__x86_64__) || defined(_M_X64)
#if defined(_MSC_VER)
#include <intrin.h>
#else
#include <cpuid.h>
#endif
#endif

#if (defined(__aarch64__) || defined(_M_ARM64)) && (defined(__linux__) || defined(__ANDROID__))
#include <sys/auxv.h>
#ifndef HWCAP_ASIMDDP
#define HWCAP_ASIMDDP (1UL << 20)
#endif
#endif

namespace sblm {
namespace {

void quantizeRowQ8Scalar(const float *x, ActQ8 *out, int cols) {
    const int nb = cols / kQuantGroup;
    for (int b = 0; b < nb; ++b) {
        const float *xb = x + b * kQuantGroup;
        float maxAbs = 0.0f;
        for (int j = 0; j < kQuantGroup; ++j) {
            const float a = std::fabs(xb[j]);
            if (a > maxAbs) maxAbs = a;
        }
        const float d = maxAbs / 127.0f;
        const float invD = (d > 0.0f) ? (1.0f / d) : 0.0f;
        out[b].d = d;
        int32_t sum = 0;
        for (int j = 0; j < kQuantGroup; ++j) {
            int q = static_cast<int>(std::lrintf(xb[j] * invD));
            q = std::clamp(q, -127, 127);
            out[b].qs[j] = static_cast<int8_t>(q);
            sum += q;
        }
        out[b].neg8_sum = -8 * sum;
    }
}

void gemmQ4_0_4x8Scalar(const BlockQ4_0_4x8 *w, const ActQ8 *x, float *y, int gBegin, int gEnd,
                        int totalRows, int nb, int M) {
    for (int g = gBegin; g < gEnd; ++g) {
        const BlockQ4_0_4x8 *tileRow = w + static_cast<size_t>(g) * nb;
        const int rBase = g * 4;
        for (int m = 0; m < M; ++m) {
            const ActQ8 *xm = x + static_cast<size_t>(m) * nb;
            float acc[4] = {0.0f, 0.0f, 0.0f, 0.0f};
            for (int b = 0; b < nb; ++b) {
                const BlockQ4_0_4x8 &blk = tileRow[b];
                const ActQ8 &xb = xm[b];
                for (int r = 0; r < 4; ++r) {
                    int32_t isum = 0;
                    for (int j = 0; j < 16; ++j) {
                        const uint8_t packed = blk.qs[r][j];
                        const int32_t w0 = static_cast<int32_t>(packed & 0x0Fu) - 8;
                        const int32_t w1 = static_cast<int32_t>(packed >> 4) - 8;
                        isum += w0 * static_cast<int32_t>(xb.qs[j]);
                        isum += w1 * static_cast<int32_t>(xb.qs[j + 16]);
                    }
                    acc[r] += static_cast<float>(isum) * (fp16ToF32Scalar(blk.d[r]) * xb.d);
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

void gemmQ8_0Scalar(const BlockQ8_0 *w, const ActQ8 *x, float *y, int rBegin, int rEnd,
                    int totalRows, int nb, int M) {
    for (int r = rBegin; r < rEnd; ++r) {
        const BlockQ8_0 *wRow = w + static_cast<size_t>(r) * nb;
        for (int m = 0; m < M; ++m) {
            const ActQ8 *xm = x + static_cast<size_t>(m) * nb;
            float acc = 0.0f;
            for (int b = 0; b < nb; ++b) {
                const BlockQ8_0 &wb = wRow[b];
                const ActQ8 &xb = xm[b];
                int32_t isum = 0;
                for (int j = 0; j < kQuantGroup; ++j) {
                    isum += static_cast<int32_t>(wb.qs[j]) * static_cast<int32_t>(xb.qs[j]);
                }
                acc += static_cast<float>(isum) * (fp16ToF32Scalar(wb.d) * xb.d);
            }
            y[static_cast<size_t>(m) * totalRows + r] = acc;
        }
    }
}

void dequantQ8_0RowScalar(const BlockQ8_0 *w, float *out, int nb) {
    for (int b = 0; b < nb; ++b) {
        const float d = fp16ToF32Scalar(w[b].d);
        float *dst = out + b * kQuantGroup;
        for (int j = 0; j < kQuantGroup; ++j) {
            dst[j] = static_cast<float>(w[b].qs[j]) * d;
        }
    }
}

void dequantQ4_0RowScalar(const BlockQ4_0 *w, float *out, int nb) {
    for (int b = 0; b < nb; ++b) {
        const float d = fp16ToF32Scalar(w[b].d);
        float *dst = out + b * kQuantGroup;
        for (int j = 0; j < 16; ++j) {
            const uint8_t packed = w[b].qs[j];
            dst[j] = static_cast<float>(static_cast<int>(packed & 0x0Fu) - 8) * d;
            dst[j + 16] = static_cast<float>(static_cast<int>(packed >> 4) - 8) * d;
        }
    }
}

void rmsNormScalar(const float *x, const float *weight, float *out, int n, float eps) {
    float ss = 0.0f;
    for (int i = 0; i < n; ++i) {
        ss += x[i] * x[i];
    }
    const float invRms = 1.0f / std::sqrt(ss / static_cast<float>(n) + eps);
    for (int i = 0; i < n; ++i) {
        out[i] = x[i] * invRms * weight[i];
    }
}

float dotF32F16Scalar(const float *a, const uint16_t *b, int n) {
    float sum = 0.0f;
    for (int i = 0; i < n; ++i) {
        sum += a[i] * fp16ToF32Scalar(b[i]);
    }
    return sum;
}

void axpyF32F16Scalar(float *out, const uint16_t *v, float scale, int n) {
    for (int i = 0; i < n; ++i) {
        out[i] += scale * fp16ToF32Scalar(v[i]);
    }
}

void f32ToFp16RowScalar(const float *src, uint16_t *dst, int n) {
    for (int i = 0; i < n; ++i) {
        dst[i] = f32ToFp16Scalar(src[i]);
    }
}

constexpr float kCanonFp16Threshold = 32768.0f;

float f32ToScaledFp16RowScalar(const float *src, uint16_t *dst, int n) {
    float maxAbs = 0.0f;
    for (int i = 0; i < n; ++i) {
        const float a = std::fabs(src[i]);
        if (a > maxAbs) maxAbs = a;
    }
    if (!std::isfinite(maxAbs) || maxAbs <= kCanonFp16Threshold) {
        f32ToFp16RowScalar(src, dst, n);
        return 1.0f;
    }
    int exp = 0;
    std::frexp(maxAbs / kCanonFp16Threshold, &exp);
    const float scale = std::ldexp(1.0f, exp);  // exact power of two -> zero mantissa rounding on scale/unscale
    const float invScale = std::ldexp(1.0f, -exp);
    for (int i = 0; i < n; ++i) {
        dst[i] = f32ToFp16Scalar(src[i] * invScale);
    }
    return scale;
}

void canonConvAddScalar(float *xm, const uint16_t *x1, float s1, const uint16_t *x2, float s2,
                        const uint16_t *x3, float s3,
                        const float *w0, const float *w1, const float *w2, const float *w3, int n) {
    for (int d = 0; d < n; ++d) {
        float y = w3[d] * xm[d];
        if (x1) y += w2[d] * (fp16ToF32Scalar(x1[d]) * s1);
        if (x2) y += w1[d] * (fp16ToF32Scalar(x2[d]) * s2);
        if (x3) y += w0[d] * (fp16ToF32Scalar(x3[d]) * s3);
        xm[d] += y;
    }
}

void matvecF32Scalar(const float *w, const float *x, float *y, int rows, int cols) {
    for (int r = 0; r < rows; ++r) {
        const float *wRow = w + static_cast<size_t>(r) * cols;
        float acc = 0.0f;
        for (int k = 0; k < cols; ++k) acc += wRow[k] * x[k];
        y[r] = acc;
    }
}

}  // namespace

const KernelOps &scalarKernels() {
    static const KernelOps kOps = {
        "scalar",
        quantizeRowQ8Scalar,
        gemmQ4_0_4x8Scalar,
        gemmQ8_0Scalar,
        dequantQ8_0RowScalar,
        dequantQ4_0RowScalar,
        rmsNormScalar,
        dotF32F16Scalar,
        axpyF32F16Scalar,
        f32ToFp16RowScalar,
        f32ToScaledFp16RowScalar,
        canonConvAddScalar,
        matvecF32Scalar,
    };
    return kOps;
}

#if defined(__x86_64__) || defined(_M_X64)
bool cpuSupportsAvx2FmaF16c() {
    uint32_t eax = 0, ebx = 0, ecx = 0, edx = 0;
#if defined(_MSC_VER)
    int info[4] = {};
    __cpuid(info, 0);
    const int maxLeaf = info[0];
    if (maxLeaf < 7) return false;
    __cpuid(info, 1);
    ecx = static_cast<uint32_t>(info[2]);
    // Check OSXSAVE (bit 27), AVX (bit 28), FMA (bit 12), F16C (bit 29)
    const uint32_t need1 = (1u << 27) | (1u << 28) | (1u << 12) | (1u << 29);
    if ((ecx & need1) != need1) return false;
    const uint64_t xcr0 = _xgetbv(0);
    if ((xcr0 & 0x6u) != 0x6u) return false;
    __cpuidex(info, 7, 0);
    ebx = static_cast<uint32_t>(info[1]);
    return (ebx & (1u << 5)) != 0;  // AVX2
#else
    const unsigned int maxLeaf = __get_cpuid_max(0, nullptr);
    if (maxLeaf < 7) return false;
    if (!__get_cpuid(1, &eax, &ebx, &ecx, &edx)) return false;
    // Check OSXSAVE (27), AVX (28), FMA (12), F16C (29)
    const uint32_t need1 = (1u << 27) | (1u << 28) | (1u << 12) | (1u << 29);
    if ((ecx & need1) != need1) return false;
    uint32_t xcr0Lo = 0, xcr0Hi = 0;
    __asm__ volatile("xgetbv" : "=a"(xcr0Lo), "=d"(xcr0Hi) : "c"(0));
    if ((xcr0Lo & 0x6u) != 0x6u) return false;
    if (!__get_cpuid_count(7, 0, &eax, &ebx, &ecx, &edx)) return false;
    return (ebx & (1u << 5)) != 0;  // AVX2
#endif
}
#endif

#if defined(__aarch64__) || defined(_M_ARM64)
bool cpuSupportsArmDotprod() {
#if defined(__linux__) || defined(__ANDROID__)
    return (getauxval(AT_HWCAP) & HWCAP_ASIMDDP) != 0;
#elif defined(__ARM_FEATURE_DOTPROD)
    return true;
#else
    return false;
#endif
}
#endif

const KernelOps &detectKernels() {
    static const KernelOps *selected = []() -> const KernelOps * {
#if defined(__x86_64__) || defined(_M_X64)
        if (cpuSupportsAvx2FmaF16c()) {
            return &avx2Kernels();
        }
        return &scalarKernels();
#elif defined(__aarch64__) || defined(_M_ARM64)
#if defined(SBLM_ENABLE_ARM_DOTPROD)
        if (cpuSupportsArmDotprod()) {
            return &neonDotprodKernels();
        }
#endif
        return &neonKernels();
#else
        return &scalarKernels();
#endif
    }();
    return *selected;
}

}  // namespace sblm
