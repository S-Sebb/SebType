// SebType zero-dependency inference runtime (sebtype-rt): .sblm v1 binary format and quantization blocks.
// Apache-2.0, SebType.
#pragma once

#include <bit>
#include <cmath>
#include <cstddef>
#include <cstdint>

namespace sblm {

constexpr char kSblmMagic[4] = {'S', 'B', 'L', 'M'};
constexpr uint32_t kSblmVersion = 1;
constexpr int kQuantGroup = 32;

// Header flags (must match tools/sebtype-lm/export_sblm.py)
constexpr uint32_t kFlagHasQkNorm = 1u << 0;
constexpr uint32_t kFlagHasCanonConv = 1u << 1;
constexpr uint32_t kFlagHasNgram = 1u << 2;
constexpr uint32_t kFlagHasBoundaryHead = 1u << 3;
constexpr uint32_t kFlagTokenizerBpe = 1u << 4;
constexpr uint32_t kFlagAddDummyPrefix = 1u << 5;
constexpr uint32_t kFlagLinearQ4_4x8 = 1u << 6;
constexpr uint32_t kFlagNgramQ4 = 1u << 7;

enum class Dtype : uint32_t {
    F32 = 0,
    F16 = 1,
    Q8_0 = 2,
    Q4_0 = 3,
    Q4_0_4x8 = 4,
};

enum class PieceType : uint8_t {
    Normal = 1,
    Unknown = 2,
    Control = 3,
    UserDefined = 4,
    Unused = 5,
    Byte = 6,
};

struct SblmHeader {
    char magic[4];
    uint32_t version;
    uint32_t flags;
    uint32_t vocab_size;
    uint32_t n_layers;
    uint32_t d_model;
    uint32_t ffn_dim;
    uint32_t n_heads;
    uint32_t n_kv_heads;
    uint32_t head_dim;
    uint32_t max_ctx;
    float rope_theta;
    float rms_norm_eps;
    uint32_t ngram_buckets;
    uint32_t ngram_dim;
    uint32_t conv_kernel;

    int32_t bos_id;
    int32_t eos_id;
    int32_t unk_id;
    int32_t tok_t_id;
    int32_t tok_s_id;
    int32_t tok_e_id;
    int32_t tok_b_id;
    uint32_t n_tensors;
    uint64_t vocab_offset;
    uint64_t vocab_bytes;
    uint64_t tensors_offset;
    uint64_t data_offset;
};
static_assert(sizeof(SblmHeader) == 128, "SblmHeader must be 128 bytes");

#pragma pack(push, 1)
struct SblmVocabEntry {
    uint32_t str_offset;
    uint16_t str_len;
    uint8_t type;
    uint8_t reserved;
    float score;
};
#pragma pack(pop)
static_assert(sizeof(SblmVocabEntry) == 12, "SblmVocabEntry must be 12 bytes");

struct SblmTensorDesc {
    char name[32];
    uint32_t dtype;
    uint32_t n_dims;
    uint32_t dims[2];
    uint64_t offset;
    uint64_t n_bytes;
};
static_assert(sizeof(SblmTensorDesc) == 64, "SblmTensorDesc must be 64 bytes");

// Quantized weight blocks (exact match to tools/sebtype-lm/export_sblm.py)
#pragma pack(push, 1)
struct BlockQ8_0 {
    uint16_t d;  // IEEE-754 binary16 scale
    int8_t qs[kQuantGroup];
};
static_assert(sizeof(BlockQ8_0) == 34, "BlockQ8_0 must be 34 bytes");

struct BlockQ4_0 {
    uint16_t d;  // IEEE-754 binary16 scale
    uint8_t qs[kQuantGroup / 2];  // split-16: lo = q[0..15]+8, hi = q[16..31]+8
};
static_assert(sizeof(BlockQ4_0) == 18, "BlockQ4_0 must be 18 bytes");

struct BlockQ4_0_4x8 {
    uint16_t d[4];  // IEEE-754 binary16 scales for rows 0..3
    uint8_t qs[4][kQuantGroup / 2];  // split-16 packed nibbles for rows 0..3
};
static_assert(sizeof(BlockQ4_0_4x8) == 72, "BlockQ4_0_4x8 must be 72 bytes");
#pragma pack(pop)

// Runtime quantized activation block (32-byte aligned for AVX2 / NEON loads).
// Stores neg8_sum = -8 * sum(qs[0..31]) so AVX2 Q4_0 can use unsigned*signed maddubs directly.
struct alignas(32) ActQ8 {
    int8_t qs[kQuantGroup];
    float d;
    int32_t neg8_sum;
    uint32_t _pad[6];
};
static_assert(sizeof(ActQ8) == 64, "ActQ8 must be 64 bytes");

// Portable IEEE-754 binary16 <-> binary32 conversion (zero UB, zero external deps).
// Internal linkage (static inline) so per-ISA TUs never leak weak/COMDAT symbols into scalar paths.
static inline float fp16ToF32Scalar(uint16_t h) {
    const uint32_t sign = static_cast<uint32_t>(h & 0x8000u) << 16;
    const uint32_t exp = (h >> 10) & 0x1Fu;
    const uint32_t mant = h & 0x03FFu;
    uint32_t bits = 0;
    if (exp == 0) {
        if (mant == 0) {
            bits = sign;
        } else {
            // Subnormal binary16 -> normal binary32
            uint32_t m = mant;
            int32_t e = -14;
            while ((m & 0x0400u) == 0) {
                m <<= 1;
                --e;
            }
            m &= 0x03FFu;
            bits = sign | (static_cast<uint32_t>(e + 127) << 23) | (m << 13);
        }
    } else if (exp == 31) {
        bits = sign | 0x7F800000u | (mant << 13);
    } else {
        bits = sign | ((exp + (127 - 15)) << 23) | (mant << 13);
    }
    return std::bit_cast<float>(bits);
}

static inline uint16_t f32ToFp16Scalar(float f) {
    const uint32_t bits = std::bit_cast<uint32_t>(f);
    const uint32_t sign = (bits >> 16) & 0x8000u;
    const int32_t exp = static_cast<int32_t>((bits >> 23) & 0xFFu) - 127 + 15;
    const uint32_t mant = bits & 0x007FFFFFu;
    if (exp <= 0) {
        if (exp < -10) return static_cast<uint16_t>(sign);
        // Subnormal binary16 with IEEE-754 round-to-nearest-even (matches hardware F16C).
        const uint32_t sig = mant | 0x00800000u;
        const int shift = 14 - exp;  // in [14, 24]
        uint32_t m = sig >> shift;
        const uint32_t mask = (1u << shift) - 1u;
        const uint32_t rem = sig & mask;
        const uint32_t half = 1u << (shift - 1);
        if (rem > half || (rem == half && (m & 1u))) {
            ++m;
        }
        return static_cast<uint16_t>(sign | m);
    }
    if (exp >= 31) {
        if (((bits >> 23) & 0xFFu) == 0xFFu && mant != 0) {
            return static_cast<uint16_t>(sign | 0x7E00u | (mant >> 13));  // NaN
        }
        return static_cast<uint16_t>(sign | 0x7C00u);  // Inf
    }
    // Round to nearest even
    uint32_t out = sign | (static_cast<uint32_t>(exp) << 10) | (mant >> 13);
    const uint32_t rem = mant & 0x1FFFu;
    if (rem > 0x1000u || (rem == 0x1000u && (out & 1u))) {
        ++out;
    }
    return static_cast<uint16_t>(out);
}

// Portable IEEE-754 bfloat16 <-> binary32 conversion (round-to-nearest-even, preserves full FP32 exponent range).
// Internal linkage (static inline) so per-ISA TUs never leak weak/COMDAT symbols into scalar paths.
static inline float bf16ToF32Scalar(uint16_t h) {
    const uint32_t bits = static_cast<uint32_t>(h) << 16;
    return std::bit_cast<float>(bits);
}

static inline uint16_t f32ToBf16Scalar(float f) {
    const uint32_t bits = std::bit_cast<uint32_t>(f);
    if ((bits & 0x7FFFFFFFu) > 0x7F800000u) {
        return static_cast<uint16_t>((bits >> 16) | 0x0040u);  // Preserve NaN as quiet NaN
    }
    const uint32_t roundingBias = 0x00007FFFu + ((bits >> 16) & 1u);
    return static_cast<uint16_t>((bits + roundingBias) >> 16);
}

}  // namespace sblm
