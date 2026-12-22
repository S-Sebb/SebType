// SebType zero-dependency inference runtime (sebtype-rt): SIMD kernel dispatch interface.
// Apache-2.0, SebType.
#pragma once

#include <cstdint>

#include "sblm_format.h"

namespace sblm {

struct KernelOps {
    const char *name;

    // Quantize one float32 activation row [cols] (cols % 32 == 0) into nb = cols/32 ActQ8 blocks.
    void (*quantizeRowQ8)(const float *x, ActQ8 *out, int cols);

    // GEMM / GEMV over a contiguous slice of row groups [gBegin, gEnd) of a Q4_0_4x8 matrix:
    //   y[m * totalRows + r] = dot(W[r], X[m])   for r in [4*gBegin, 4*gEnd), m in [0, M)
    // X has layout X[m * nb + b], where nb = cols / 32.
    void (*gemmQ4_0_4x8)(const BlockQ4_0_4x8 *w, const ActQ8 *x, float *y, int gBegin, int gEnd,
                         int totalRows, int nb, int M);

    // GEMM / GEMV over a contiguous slice of rows [rBegin, rEnd) of a row-major Q8_0 matrix:
    //   y[m * totalRows + r] = dot(W[r], X[m])   for r in [rBegin, rEnd), m in [0, M)
    void (*gemmQ8_0)(const BlockQ8_0 *w, const ActQ8 *x, float *y, int rBegin, int rEnd,
                     int totalRows, int nb, int M);

    // Dequantize one Q8_0 row (nb blocks) to float32 [nb * 32].
    void (*dequantQ8_0Row)(const BlockQ8_0 *w, float *out, int nb);

    // Dequantize one Q4_0 row (nb blocks) to float32 [nb * 32].
    void (*dequantQ4_0Row)(const BlockQ4_0 *w, float *out, int nb);

    // RMSNorm: out[i] = x[i] * weight[i] / sqrt(mean(x^2) + eps).
    void (*rmsNorm)(const float *x, const float *weight, float *out, int n, float eps);

    // Attention inner primitives: dot(f32, f16) and out += scale * f16.
    float (*dotF32F16)(const float *a, const uint16_t *b, int n);
    void (*axpyF32F16)(float *out, const uint16_t *v, float scale, int n);

    // Vectorized FP32 -> FP16 (KV cache), power-of-2 scaled FP32 -> FP16 (Canon cache: scale=1 when
    // maxAbs<=32768 else smallest power of two >= maxAbs/32768), and scaled-FP16 Canon Conv1d(k=4).
    void (*f32ToFp16)(const float *src, uint16_t *dst, int n);
    float (*f32ToScaledFp16)(const float *src, uint16_t *dst, int n);
    void (*canonConvAdd)(float *xm, const uint16_t *x1, float s1, const uint16_t *x2, float s2,
                         const uint16_t *x3, float s3,
                         const float *w0, const float *w1, const float *w2, const float *w3, int n);

    // Dense FP32 matrix-vector multiply: y[r] = dot(w[r * cols .. (r+1) * cols), x[0 .. cols)).
    void (*matvecF32)(const float *w, const float *x, float *y, int rows, int cols);
};

// Always available portable scalar reference kernels.
const KernelOps &scalarKernels();

// Returns the fastest kernel table supported by the current CPU (cached via runtime dispatch).
const KernelOps &detectKernels();

// Platform-specific kernel tables (compiled in dedicated TUs with appropriate ISA flags).
#if defined(__x86_64__) || defined(_M_X64)
const KernelOps &avx2Kernels();
bool cpuSupportsAvx2FmaF16c();
#endif

#if defined(__aarch64__) || defined(_M_ARM64)
const KernelOps &neonKernels();
#if defined(SBLM_ENABLE_ARM_DOTPROD)
const KernelOps &neonDotprodKernels();
#endif
bool cpuSupportsArmDotprod();
#endif

}  // namespace sblm
