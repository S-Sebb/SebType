// SebType zero-dependency inference runtime (sebtype-rt): comprehensive unit tests.
// Zero external test framework deps so it runs everywhere (Linux, Android, Windows, standalone CTest).
// Apache-2.0, SebType.
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <random>
#include <string>
#include <vector>

#include "ja_lm.h"
#include "sblm_format.h"
#include "sblm_kernels.h"
#include "sblm_model.h"
#include "sblm_threadpool.h"
#include "sebtype_lm.h"
#include "zh_lm.h"

namespace {

int gFailures = 0;

#define CHECK(cond, msg)                                                                           \
    do {                                                                                           \
        if (!(cond)) {                                                                             \
            std::fprintf(stderr, "FAIL [%s:%d]: %s\n", __FILE__, __LINE__, (msg));                 \
            ++gFailures;                                                                           \
        }                                                                                          \
    } while (0)

size_t align64(size_t n) { return (n + 63u) & ~size_t(63u); }

void appendBytes(std::vector<uint8_t> &buf, const void *ptr, size_t n) {
    const auto *p = static_cast<const uint8_t *>(ptr);
    buf.insert(buf.end(), p, p + n);
}

void padTo(std::vector<uint8_t> &buf, size_t target) {
    if (buf.size() < target) buf.resize(target, 0);
}

// Build a valid synthetic in-memory .sblm v1 model (char-level or BPE) for self-contained tests.
std::vector<uint8_t> makeSyntheticSblm(bool isBpe, bool useConv, bool useNgram, bool useQkNorm,
                                       uint32_t seed = 1337, uint32_t maxCtx = 128) {
    std::mt19937 rng(seed);
    std::normal_distribution<float> dist(0.0f, 0.08f);

    const uint32_t nLayers = 2;
    const uint32_t D = 64;
    const uint32_t F = 128;
    const uint32_t nHeads = 4;
    const uint32_t nKv = 2;
    const uint32_t headDim = D / nHeads;
    const uint32_t kvDim = nKv * headDim;
    const uint32_t ngBuckets = useNgram ? 256 : 0;
    const uint32_t ngDim = useNgram ? 32 : 0;
    const uint32_t convK = useConv ? 4 : 0;

    // Build vocabulary covering special tokens, ASCII a-z, apostrophe, spaces, Han/Ja chars, and <0x00>..<0xFF>
    struct PieceSpec {
        std::string raw;
        sblm::PieceType type;
        float score;
    };
    std::vector<PieceSpec> vocab;
    vocab.push_back({"<unk>", sblm::PieceType::Unknown, 0.0f});     // 0
    vocab.push_back({"<s>", sblm::PieceType::Control, 0.0f});       // 1
    vocab.push_back({"</s>", sblm::PieceType::Control, 0.0f});      // 2
    vocab.push_back({"<T>", isBpe ? sblm::PieceType::Control : sblm::PieceType::UserDefined, 0.0f});  // 3
    vocab.push_back({"<S>", isBpe ? sblm::PieceType::Control : sblm::PieceType::UserDefined, 0.0f});  // 4
    vocab.push_back({"<E>", isBpe ? sblm::PieceType::Control : sblm::PieceType::UserDefined, 0.0f});  // 5
    vocab.push_back({"<B>", isBpe ? sblm::PieceType::Control : sblm::PieceType::UserDefined, 0.0f});  // 6
    vocab.push_back({"\xE2\x96\x81", sblm::PieceType::Normal, -1.0f});  // 7 = "▁"
    for (char c = 'a'; c <= 'z'; ++c) {
        vocab.push_back({std::string(1, c), sblm::PieceType::Normal, -2.0f});
    }
    vocab.push_back({"'", sblm::PieceType::Normal, -2.0f});
    if (isBpe) {
        // Add some BPE merges and word-start pieces
        vocab.push_back({"\xE2\x96\x81h", sblm::PieceType::Normal, -0.5f});
        vocab.push_back({"\xE2\x96\x81he", sblm::PieceType::Normal, -0.4f});
        vocab.push_back({"\xE2\x96\x81hel", sblm::PieceType::Normal, -0.3f});
        vocab.push_back({"\xE2\x96\x81hell", sblm::PieceType::Normal, -0.2f});
        vocab.push_back({"\xE2\x96\x81hello", sblm::PieceType::Normal, -0.1f});
        vocab.push_back({"\xE2\x96\x81world", sblm::PieceType::Normal, -0.1f});
        vocab.push_back({"\xE2\x96\x81the", sblm::PieceType::Normal, -0.1f});
        vocab.push_back({"\xE2\x96\x81" "don", sblm::PieceType::Normal, -0.1f});
        vocab.push_back({"\xE2\x96\x81" "i", sblm::PieceType::Normal, -0.1f});
        vocab.push_back({"\xE2\x96\x81" "wo", sblm::PieceType::Normal, -0.5f});
        vocab.push_back({"\xE2\x96\x81" "wor", sblm::PieceType::Normal, -0.4f});
        vocab.push_back({"\xE2\x96\x81" "worl", sblm::PieceType::Normal, -0.3f});
        vocab.push_back({"\xE2\x96\x81" "t", sblm::PieceType::Normal, -0.6f});
        vocab.push_back({"\xE2\x96\x81" "th", sblm::PieceType::Normal, -0.5f});
        vocab.push_back({"\xE2\x96\x81" "d", sblm::PieceType::Normal, -0.6f});
        vocab.push_back({"\xE2\x96\x81" "do", sblm::PieceType::Normal, -0.5f});
        vocab.push_back({"W", sblm::PieceType::Normal, -2.0f});
        vocab.push_back({"\xE2\x96\x81W", sblm::PieceType::Normal, -0.6f});
        vocab.push_back({"\xE2\x96\x81Wo", sblm::PieceType::Normal, -0.5f});
        vocab.push_back({"\xE2\x96\x81Wor", sblm::PieceType::Normal, -0.4f});
        vocab.push_back({"\xE2\x96\x81Worl", sblm::PieceType::Normal, -0.3f});
        vocab.push_back({"\xE2\x96\x81World", sblm::PieceType::Normal, -0.1f});
        vocab.push_back({"ll", sblm::PieceType::Normal, -0.4f});
    } else {
        // Add Chinese + Japanese characters and punctuation
        const char *cjk[] = {"你", "好", "我", "们", "今", "天", "中", "国", "は", "が", "の", "を", "東", "京", "あ", "い",
                             "。", "！", "？", "，", "、", "…", "!", "?", "."};
        for (const char *s : cjk) vocab.push_back({s, sblm::PieceType::Normal, 0.0f});
    }
    // Byte fallback <0x00>..<0xFF>
    for (int b = 0; b < 256; ++b) {
        char buf[8];
        std::snprintf(buf, sizeof(buf), "<0x%02X>", b);
        vocab.push_back({buf, sblm::PieceType::Byte, 0.0f});
    }
    const uint32_t V = static_cast<uint32_t>(vocab.size());

    // Build vocab blob
    std::vector<uint8_t> vocabBlob;
    std::vector<uint8_t> strPool;
    for (const auto &p : vocab) {
        sblm::SblmVocabEntry e{};
        e.str_offset = static_cast<uint32_t>(strPool.size());
        e.str_len = static_cast<uint16_t>(p.raw.size());
        e.type = static_cast<uint8_t>(p.type);
        e.reserved = 0;
        e.score = p.score;
        appendBytes(vocabBlob, &e, sizeof(e));
        appendBytes(strPool, p.raw.data(), p.raw.size());
    }
    vocabBlob.insert(vocabBlob.end(), strPool.begin(), strPool.end());

    struct TensorSpec {
        std::string name;
        sblm::Dtype dtype;
        uint32_t nDims;
        uint32_t d0, d1;
        std::vector<uint8_t> data;
    };
    std::vector<TensorSpec> tensors;

    auto makeF32 = [&](const std::string &name, uint32_t d0, uint32_t d1, bool ones = false) {
        std::vector<float> vals(static_cast<size_t>(d0) * d1);
        for (float &v : vals) v = ones ? (0.9f + 0.2f * std::fabs(dist(rng))) : dist(rng);
        std::vector<uint8_t> bytes(vals.size() * 4);
        std::memcpy(bytes.data(), vals.data(), bytes.size());
        tensors.push_back({name, sblm::Dtype::F32, d1 == 1 ? 1u : 2u, d0, d1, std::move(bytes)});
    };

    auto makeQ8 = [&](const std::string &name, uint32_t r, uint32_t c) {
        const uint32_t nb = c / 32;
        std::vector<sblm::BlockQ8_0> blks(static_cast<size_t>(r) * nb);
        for (auto &b : blks) {
            b.d = sblm::f32ToFp16Scalar(0.015f);
            for (int j = 0; j < 32; ++j) {
                b.qs[j] = static_cast<int8_t>(std::clamp<int>(static_cast<int>(dist(rng) * 800.0f), -127, 127));
            }
        }
        std::vector<uint8_t> bytes(blks.size() * sizeof(sblm::BlockQ8_0));
        std::memcpy(bytes.data(), blks.data(), bytes.size());
        tensors.push_back({name, sblm::Dtype::Q8_0, 2, r, c, std::move(bytes)});
    };

    auto makeQ4 = [&](const std::string &name, uint32_t r, uint32_t c) {
        const uint32_t nb = c / 32;
        std::vector<sblm::BlockQ4_0> blks(static_cast<size_t>(r) * nb);
        for (auto &b : blks) {
            b.d = sblm::f32ToFp16Scalar(0.02f);
            for (int j = 0; j < 16; ++j) b.qs[j] = static_cast<uint8_t>(rng() & 0xFFu);
        }
        std::vector<uint8_t> bytes(blks.size() * sizeof(sblm::BlockQ4_0));
        std::memcpy(bytes.data(), blks.data(), bytes.size());
        tensors.push_back({name, sblm::Dtype::Q4_0, 2, r, c, std::move(bytes)});
    };

    auto makeQ4_4x8 = [&](const std::string &name, uint32_t r, uint32_t c) {
        const uint32_t ng = r / 4;
        const uint32_t nb = c / 32;
        std::vector<sblm::BlockQ4_0_4x8> blks(static_cast<size_t>(ng) * nb);
        for (auto &b : blks) {
            for (int k = 0; k < 4; ++k) {
                b.d[k] = sblm::f32ToFp16Scalar(0.018f);
                for (int j = 0; j < 16; ++j) b.qs[k][j] = static_cast<uint8_t>(rng() & 0xFFu);
            }
        }
        std::vector<uint8_t> bytes(blks.size() * sizeof(sblm::BlockQ4_0_4x8));
        std::memcpy(bytes.data(), blks.data(), bytes.size());
        tensors.push_back({name, sblm::Dtype::Q4_0_4x8, 2, r, c, std::move(bytes)});
    };

    makeQ8("tok_emb", V, D);
    makeF32("final_norm", D, 1, true);
    if (useNgram) {
        makeQ4("ngram.table", ngBuckets, ngDim);
        makeF32("ngram.proj", D, 3 * ngDim, false);
        makeF32("ngram.norm", D, 1, true);
        float g = 0.25f;
        std::vector<uint8_t> gb(4);
        std::memcpy(gb.data(), &g, 4);
        tensors.push_back({"ngram.gate", sblm::Dtype::F32, 1, 1, 1, std::move(gb)});
    }
    for (uint32_t l = 0; l < nLayers; ++l) {
        const std::string p = "blk." + std::to_string(l) + ".";
        if (useConv) makeF32(p + "canon", convK, D, false);
        makeF32(p + "norm1", D, 1, true);
        makeQ4_4x8(p + "wq", D, D);
        makeQ4_4x8(p + "wk", kvDim, D);
        makeQ4_4x8(p + "wv", kvDim, D);
        makeQ4_4x8(p + "wo", D, D);
        if (useQkNorm) {
            makeF32(p + "q_norm", headDim, 1, true);
            makeF32(p + "k_norm", headDim, 1, true);
        }
        makeF32(p + "norm2", D, 1, true);
        makeQ4_4x8(p + "w_gate", F, D);
        makeQ4_4x8(p + "w_up", F, D);
        makeQ4_4x8(p + "w_down", D, F);
    }

    const size_t vocabOff = align64(sizeof(sblm::SblmHeader));
    const size_t tensorsOff = align64(vocabOff + vocabBlob.size());
    const size_t dataOff = align64(tensorsOff + tensors.size() * sizeof(sblm::SblmTensorDesc));

    size_t cur = dataOff;
    std::vector<sblm::SblmTensorDesc> descs;
    for (const auto &t : tensors) {
        cur = align64(cur);
        sblm::SblmTensorDesc d{};
        std::strncpy(d.name, t.name.c_str(), sizeof(d.name) - 1);
        d.dtype = static_cast<uint32_t>(t.dtype);
        d.n_dims = t.nDims;
        d.dims[0] = t.d0;
        d.dims[1] = t.d1;
        d.offset = cur;
        d.n_bytes = t.data.size();
        descs.push_back(d);
        cur += t.data.size();
    }
    const size_t totalSize = align64(cur);

    sblm::SblmHeader hdr{};
    std::memcpy(hdr.magic, sblm::kSblmMagic, 4);
    hdr.version = sblm::kSblmVersion;
    hdr.flags = sblm::kFlagLinearQ4_4x8;
    if (useQkNorm) hdr.flags |= sblm::kFlagHasQkNorm;
    if (useConv) hdr.flags |= sblm::kFlagHasCanonConv;
    if (useNgram) hdr.flags |= sblm::kFlagHasNgram | sblm::kFlagNgramQ4;
    if (!isBpe) hdr.flags |= sblm::kFlagHasBoundaryHead;
    if (isBpe) hdr.flags |= sblm::kFlagTokenizerBpe | sblm::kFlagAddDummyPrefix;
    hdr.vocab_size = V;
    hdr.n_layers = nLayers;
    hdr.d_model = D;
    hdr.ffn_dim = F;
    hdr.n_heads = nHeads;
    hdr.n_kv_heads = nKv;
    hdr.head_dim = headDim;
    hdr.max_ctx = maxCtx;
    hdr.rope_theta = 10000.0f;
    hdr.rms_norm_eps = 1e-6f;
    hdr.ngram_buckets = ngBuckets;
    hdr.ngram_dim = ngDim;
    hdr.conv_kernel = convK;
    hdr.bos_id = 1;
    hdr.eos_id = 2;
    hdr.unk_id = 0;
    hdr.tok_t_id = 3;
    hdr.tok_s_id = 4;
    hdr.tok_e_id = isBpe ? -1 : 5;
    hdr.tok_b_id = isBpe ? -1 : 6;
    hdr.n_tensors = static_cast<uint32_t>(tensors.size());
    hdr.vocab_offset = vocabOff;
    hdr.vocab_bytes = vocabBlob.size();
    hdr.tensors_offset = tensorsOff;
    hdr.data_offset = dataOff;

    std::vector<uint8_t> out;
    out.reserve(totalSize);
    appendBytes(out, &hdr, sizeof(hdr));
    padTo(out, vocabOff);
    out.insert(out.end(), vocabBlob.begin(), vocabBlob.end());
    padTo(out, tensorsOff);
    appendBytes(out, descs.data(), descs.size() * sizeof(sblm::SblmTensorDesc));
    for (size_t i = 0; i < tensors.size(); ++i) {
        padTo(out, static_cast<size_t>(descs[i].offset));
        out.insert(out.end(), tensors[i].data.begin(), tensors[i].data.end());
    }
    padTo(out, totalSize);
    return out;
}

void testFp16Roundtrip() {
    const float vals[] = {0.0f, -0.0f, 1.0f, -1.0f, 0.5f, 0.0001f, 65504.0f, -12.375f, 1e-5f};
    for (float v : vals) {
        const uint16_t h = sblm::f32ToFp16Scalar(v);
        const float r = sblm::fp16ToF32Scalar(h);
        const float tol = std::max(1e-4f, std::fabs(v) * 2e-3f);
        CHECK(std::fabs(r - v) <= tol, "fp16 roundtrip error");
    }
    // Verify IEEE-754 subnormal round-to-nearest-even matches hardware F16C/NEON bit-for-bit.
    const float subnormals[8] = {
        std::ldexp(1.0f, -25),                  // exact midpoint 0..min_subnormal -> 0 (even)
        std::ldexp(1.0f, -25) * 1.0001f,        // just above midpoint -> 1
        std::ldexp(3.0f, -25),                  // midpoint 1..2 -> 2 (even)
        std::ldexp(5.0f, -25),                  // midpoint 2..3 -> 2 (even)
        std::ldexp(1.0f, -14) - std::ldexp(1.0f, -25),  // rounds up to smallest normal 2^-14
        -std::ldexp(3.0f, -25),                 // negative midpoint -> -2 (even)
        std::ldexp(1.0f, -26),                  // underflows to +0
        -std::ldexp(1.0f, -26),                 // underflows to -0
    };
    uint16_t hwOut[8] = {};
    sblm::detectKernels().f32ToFp16(subnormals, hwOut, 8);
    for (int i = 0; i < 8; ++i) {
        const uint16_t sc = sblm::f32ToFp16Scalar(subnormals[i]);
        CHECK(sc == hwOut[i], "f32ToFp16Scalar subnormal rounding differs from hardware SIMD");
    }
    std::printf("[PASS] testFp16Roundtrip\n");
}

void testScaledFp16AndCanonKernels() {
    const auto &sc = sblm::scalarKernels();
    const auto &hw = sblm::detectKernels();

    // 1. Normal range (maxAbs <= 32768): scale must be exactly 1.0f with full 10-bit FP16 precision.
    const int N = 37;  // non-multiple-of-8 to exercise scalar tails
    std::vector<float> normalSrc(static_cast<size_t>(N));
    std::mt19937 rng(2026);
    std::uniform_real_distribution<float> ndist(-1000.0f, 1000.0f);
    for (int i = 0; i < N; ++i) normalSrc[static_cast<size_t>(i)] = ndist(rng);
    normalSrc[0] = 0.0f;
    normalSrc[1] = -0.0f;
    normalSrc[2] = 32768.0f;
    std::vector<uint16_t> hSc(static_cast<size_t>(N)), hHw(static_cast<size_t>(N));
    const float sSc = sc.f32ToScaledFp16(normalSrc.data(), hSc.data(), N);
    const float sHw = hw.f32ToScaledFp16(normalSrc.data(), hHw.data(), N);
    CHECK(sSc == 1.0f && sHw == 1.0f, "scaled FP16 uses scale=1.0 when maxAbs <= 32768");
    for (int i = 0; i < N; ++i) {
        CHECK(hSc[static_cast<size_t>(i)] == hHw[static_cast<size_t>(i)], "f32ToScaledFp16 normal scalar vs SIMD");
        const float r = sblm::fp16ToF32Scalar(hHw[static_cast<size_t>(i)]) * sHw;
        const float tol = std::max(1e-4f, std::fabs(normalSrc[static_cast<size_t>(i)]) * 1e-3f);
        CHECK(std::fabs(r - normalSrc[static_cast<size_t>(i)]) <= tol, "scaled FP16 normal 10-bit accuracy");
    }

    // 2. Large-range activations (> 32768, up to 1e30): power-of-two scale prevents FP16 overflow across FP32 range.
    std::vector<float> bigSrc(static_cast<size_t>(N));
    std::uniform_real_distribution<float> bdist(-1e6f, 1e6f);
    for (int i = 0; i < N; ++i) bigSrc[static_cast<size_t>(i)] = bdist(rng);
    bigSrc[0] = 2.5e12f;
    bigSrc[1] = -1.25e12f;
    const float bsSc = sc.f32ToScaledFp16(bigSrc.data(), hSc.data(), N);
    const float bsHw = hw.f32ToScaledFp16(bigSrc.data(), hHw.data(), N);
    int pow2Exp = 0;
    const float pow2Mant = std::frexp(bsHw, &pow2Exp);
    CHECK(bsSc > 1.0f && bsSc == bsHw && pow2Mant == 0.5f, "scaled FP16 uses exact power-of-two scale for >32768");
    for (int i = 0; i < N; ++i) {
        CHECK(hSc[static_cast<size_t>(i)] == hHw[static_cast<size_t>(i)], "f32ToScaledFp16 scaled scalar vs SIMD");
        const float r = sblm::fp16ToF32Scalar(hHw[static_cast<size_t>(i)]) * bsHw;
        CHECK(std::isfinite(r), "scaled FP16 large activation stays finite");
    }
    CHECK(std::fabs(sblm::fp16ToF32Scalar(hHw[0]) * bsHw - bigSrc[0]) <= std::fabs(bigSrc[0]) * 2e-3f,
          "scaled FP16 preserves peak large value");

    // 3. SIMD canonConvAdd on mixed unscaled & scaled FP16 inputs matches scalar (including tail).
    std::vector<float> xmSc(static_cast<size_t>(N)), xmHw(static_cast<size_t>(N));
    std::vector<float> w0(static_cast<size_t>(N)), w1(static_cast<size_t>(N)), w2(static_cast<size_t>(N)), w3(static_cast<size_t>(N));
    std::vector<uint16_t> c1(static_cast<size_t>(N)), c2(static_cast<size_t>(N)), c3(static_cast<size_t>(N));
    for (int i = 0; i < N; ++i) {
        xmSc[static_cast<size_t>(i)] = xmHw[static_cast<size_t>(i)] = ndist(rng);
        w0[static_cast<size_t>(i)] = ndist(rng) * 1e-4f;
        w1[static_cast<size_t>(i)] = ndist(rng) * 1e-4f;
        w2[static_cast<size_t>(i)] = ndist(rng) * 1e-4f;
        w3[static_cast<size_t>(i)] = ndist(rng) * 1e-4f;
    }
    const float s1 = hw.f32ToScaledFp16(normalSrc.data(), c1.data(), N);
    const float s2 = hw.f32ToScaledFp16(bigSrc.data(), c2.data(), N);
    const float s3 = hw.f32ToScaledFp16(normalSrc.data(), c3.data(), N);
    sc.canonConvAdd(xmSc.data(), c1.data(), s1, c2.data(), s2, c3.data(), s3, w0.data(), w1.data(), w2.data(), w3.data(), N);
    hw.canonConvAdd(xmHw.data(), c1.data(), s1, c2.data(), s2, c3.data(), s3, w0.data(), w1.data(), w2.data(), w3.data(), N);
    for (int i = 0; i < N; ++i) {
        const float tol = std::max(1e-3f, std::fabs(xmSc[static_cast<size_t>(i)]) * 1e-5f);
        CHECK(std::isfinite(xmHw[static_cast<size_t>(i)]) &&
                  std::fabs(xmSc[static_cast<size_t>(i)] - xmHw[static_cast<size_t>(i)]) <= tol,
              "canonConvAdd scaled FP16 scalar vs SIMD mismatch");
    }
    std::printf("[PASS] testScaledFp16AndCanonKernels\n");
}

void testThreadPool() {
    for (bool polling : {false, true}) {
        for (int threads : {1, 2, 4}) {
            sblm::ThreadPool pool(threads, polling);
            std::vector<int> out(1024, 0);
            pool.parallelFor(1024, 16, [&](int b, int e) {
                for (int i = b; i < e; ++i) out[static_cast<size_t>(i)] = i * 3 + 7;
            });
            for (int i = 0; i < 1024; ++i) {
                CHECK(out[static_cast<size_t>(i)] == i * 3 + 7, "threadpool parallelFor mismatch");
            }
            // Stress varying partial-worker partition counts inside and outside ScopedBatch
            const int sizes[] = {1, 2, 3, 4, 5, 8, 12, 64};
            for (int iter = 0; iter < 500; ++iter) {
                if (iter % 10 == 0) {
                    sblm::ThreadPool::ScopedBatch guard(pool);
                    for (int sz : sizes) {
                        std::vector<int> v(static_cast<size_t>(sz), 0);
                        pool.parallelFor(sz, 2, [&](int b, int e) {
                            for (int i = b; i < e; ++i) v[static_cast<size_t>(i)] = i + iter;
                        });
                        for (int i = 0; i < sz; ++i) CHECK(v[static_cast<size_t>(i)] == i + iter, "pool stress");
                    }
                } else {
                    const int sz = sizes[iter % 8];
                    std::vector<int> v(static_cast<size_t>(sz), 0);
                    pool.parallelFor(sz, 2, [&](int b, int e) {
                        for (int i = b; i < e; ++i) v[static_cast<size_t>(i)] = i + iter;
                    });
                    for (int i = 0; i < sz; ++i) CHECK(v[static_cast<size_t>(i)] == i + iter, "pool stress2");
                }
            }
        }
    }
    std::printf("[PASS] testThreadPool\n");
}

void testSimdVsScalarKernels() {
    const auto &sc = sblm::scalarKernels();
    const auto &hw = sblm::detectKernels();
    std::printf("[INFO] Active SIMD kernel backend: %s\n", hw.name);

    std::mt19937 rng(42);
    std::normal_distribution<float> dist(0.0f, 1.0f);

    const int K = 128;
    const int nb = K / 32;
    const int rowsQ4 = 24;   // 6 groups of 4
    const int rowsQ8 = 25;   // odd row count (tests trailing odd row)

    std::vector<sblm::BlockQ4_0_4x8> w4(static_cast<size_t>(rowsQ4 / 4) * nb);
    for (auto &b : w4) {
        for (int r = 0; r < 4; ++r) {
            b.d[r] = sblm::f32ToFp16Scalar(0.03f * (r + 1));
            for (int j = 0; j < 16; ++j) b.qs[r][j] = static_cast<uint8_t>(rng() & 0xFFu);
        }
    }
    std::vector<sblm::BlockQ8_0> w8(static_cast<size_t>(rowsQ8) * nb);
    for (auto &b : w8) {
        b.d = sblm::f32ToFp16Scalar(0.02f);
        for (int j = 0; j < 32; ++j) b.qs[j] = static_cast<int8_t>(static_cast<int>(rng() % 255) - 127);
    }

    for (int M : {1, 2, 3, 4, 5, 6, 11, 24}) {
        std::vector<float> xf(static_cast<size_t>(M) * K);
        for (float &v : xf) v = dist(rng);

        std::vector<sblm::ActQ8> aSc(static_cast<size_t>(M) * nb);
        std::vector<sblm::ActQ8> aHw(static_cast<size_t>(M) * nb);
        for (int m = 0; m < M; ++m) {
            sc.quantizeRowQ8(xf.data() + static_cast<size_t>(m) * K, aSc.data() + static_cast<size_t>(m) * nb, K);
            hw.quantizeRowQ8(xf.data() + static_cast<size_t>(m) * K, aHw.data() + static_cast<size_t>(m) * nb, K);
        }
        for (size_t i = 0; i < aSc.size(); ++i) {
            CHECK(std::fabs(aSc[i].d - aHw[i].d) < 1e-6f, "quantizeRowQ8 scale mismatch");
            CHECK(aSc[i].neg8_sum == aHw[i].neg8_sum, "quantizeRowQ8 neg8_sum mismatch");
            CHECK(std::memcmp(aSc[i].qs, aHw[i].qs, 32) == 0, "quantizeRowQ8 qs mismatch");
        }

        std::vector<float> y4Sc(static_cast<size_t>(M) * rowsQ4), y4Hw(static_cast<size_t>(M) * rowsQ4);
        sc.gemmQ4_0_4x8(w4.data(), aSc.data(), y4Sc.data(), 0, rowsQ4 / 4, rowsQ4, nb, M);
        hw.gemmQ4_0_4x8(w4.data(), aHw.data(), y4Hw.data(), 0, rowsQ4 / 4, rowsQ4, nb, M);
        for (size_t i = 0; i < y4Sc.size(); ++i) {
            CHECK(std::fabs(y4Sc[i] - y4Hw[i]) < 1e-3f, "gemmQ4_0_4x8 scalar vs SIMD mismatch");
        }

        std::vector<float> y8Sc(static_cast<size_t>(M) * rowsQ8), y8Hw(static_cast<size_t>(M) * rowsQ8);
        sc.gemmQ8_0(w8.data(), aSc.data(), y8Sc.data(), 0, rowsQ8, rowsQ8, nb, M);
        hw.gemmQ8_0(w8.data(), aHw.data(), y8Hw.data(), 0, rowsQ8, rowsQ8, nb, M);
        for (size_t i = 0; i < y8Sc.size(); ++i) {
            CHECK(std::fabs(y8Sc[i] - y8Hw[i]) < 1e-3f, "gemmQ8_0 scalar vs SIMD mismatch");
        }
    }

    // Test dequant, rmsNorm, dotF32F16, axpyF32F16
    std::vector<float> dqSc(K), dqHw(K);
    sc.dequantQ8_0Row(w8.data(), dqSc.data(), nb);
    hw.dequantQ8_0Row(w8.data(), dqHw.data(), nb);
    for (int i = 0; i < K; ++i) CHECK(std::fabs(dqSc[i] - dqHw[i]) < 1e-6f, "dequantQ8_0 mismatch");

    std::vector<sblm::BlockQ4_0> r4(nb);
    for (auto &b : r4) {
        b.d = sblm::f32ToFp16Scalar(0.05f);
        for (int j = 0; j < 16; ++j) b.qs[j] = static_cast<uint8_t>(rng() & 0xFFu);
    }
    sc.dequantQ4_0Row(r4.data(), dqSc.data(), nb);
    hw.dequantQ4_0Row(r4.data(), dqHw.data(), nb);
    for (int i = 0; i < K; ++i) CHECK(std::fabs(dqSc[i] - dqHw[i]) < 1e-6f, "dequantQ4_0 mismatch");

    std::vector<float> x(K), wn(K), nSc(K), nHw(K);
    std::vector<uint16_t> f16(K);
    for (int i = 0; i < K; ++i) {
        x[i] = dist(rng);
        wn[i] = 0.5f + std::fabs(dist(rng));
        f16[i] = sblm::f32ToFp16Scalar(dist(rng));
    }
    sc.rmsNorm(x.data(), wn.data(), nSc.data(), K, 1e-6f);
    hw.rmsNorm(x.data(), wn.data(), nHw.data(), K, 1e-6f);
    for (int i = 0; i < K; ++i) CHECK(std::fabs(nSc[i] - nHw[i]) < 1e-5f, "rmsNorm mismatch");

    const float dSc = sc.dotF32F16(x.data(), f16.data(), K);
    const float dHw = hw.dotF32F16(x.data(), f16.data(), K);
    CHECK(std::fabs(dSc - dHw) < 1e-4f, "dotF32F16 mismatch");

    std::vector<float> aScOut(K, 0.25f), aHwOut(K, 0.25f);
    sc.axpyF32F16(aScOut.data(), f16.data(), 0.7f, K);
    hw.axpyF32F16(aHwOut.data(), f16.data(), 0.7f, K);
    for (int i = 0; i < K; ++i) CHECK(std::fabs(aScOut[i] - aHwOut[i]) < 1e-5f, "axpyF32F16 mismatch");

    std::printf("[PASS] testSimdVsScalarKernels\n");
}

void testTreeKvCacheAndCanonAndNgramParity() {
    auto bytes = makeSyntheticSblm(/*isBpe=*/false, /*useConv=*/true, /*useNgram=*/true, /*useQkNorm=*/true);
    sblm::Model model;
    CHECK(model.openBuffer(bytes), "openBuffer failed");
    const int V = model.tokenizer().vocabSize();

    // Two diverging sequences sharing prefix [1, 8, 9, 10, 11] (with bos=1, and a mid-sequence bos=1 test!)
    const std::vector<int> prefix = {1, 8, 9, 10, 11};
    const std::vector<int> branchA = {12, 13, 14, 15};
    const std::vector<int> branchB = {12, 1, 16, 17};  // tests bos_id mid-sequence N-gram boundary reset!

    auto evalSequential = [&](const std::vector<int> &seq, const sblm::KernelOps *ops) {
        sblm::Session sess(model, 1, false, 64, ops);
        std::vector<float> allLogits(seq.size() * static_cast<size_t>(V));
        int32_t parent = -1;
        for (size_t i = 0; i < seq.size(); ++i) {
            const int32_t c = sess.allocCell(seq[i], parent);
            sblm::Session::BatchItem item{c, true};
            std::vector<float> l;
            CHECK(sess.evalBatch(&item, 1, l) == 1, "seq evalBatch");
            std::memcpy(allLogits.data() + i * static_cast<size_t>(V), l.data(), static_cast<size_t>(V) * 4);
            parent = c;
        }
        return allLogits;
    };

    std::vector<int> seqA = prefix;
    seqA.insert(seqA.end(), branchA.begin(), branchA.end());
    std::vector<int> seqB = prefix;
    seqB.insert(seqB.end(), branchB.begin(), branchB.end());

    const auto refAScalar = evalSequential(seqA, &sblm::scalarKernels());
    const auto refAHw = evalSequential(seqA, &sblm::detectKernels());
    const auto refBHw = evalSequential(seqB, &sblm::detectKernels());

    // Scalar vs SIMD full-model end-to-end parity
    float maxSimdDiff = 0.0f;
    for (size_t i = 0; i < refAScalar.size(); ++i) {
        maxSimdDiff = std::max(maxSimdDiff, std::fabs(refAScalar[i] - refAHw[i]));
    }
    CHECK(maxSimdDiff < 5e-3f, "full model scalar vs SIMD mismatch");

    // Batched tree evaluation on 2 threads (sharing prefix + shared token 12 + diverging tails)
    sblm::Session treeSess(model, 2, false, 64);
    std::vector<sblm::Session::BatchItem> pBatch;
    int32_t pCell = -1;
    for (int t : prefix) {
        pCell = treeSess.allocCell(t, pCell);
        pBatch.push_back({pCell, false});
    }
    std::vector<float> dummy;
    CHECK(treeSess.evalBatch(pBatch.data(), static_cast<int>(pBatch.size()), dummy) == 0, "prefix batch");

    // Shared first child (token 12) + A tail (13,14,15) + B tail (1,16,17) in ONE tree batch!
    const int32_t c12 = treeSess.allocCell(12, pCell);
    const int32_t a13 = treeSess.allocCell(13, c12);
    const int32_t a14 = treeSess.allocCell(14, a13);
    const int32_t a15 = treeSess.allocCell(15, a14);
    const int32_t b1 = treeSess.allocCell(1, c12);
    const int32_t b16 = treeSess.allocCell(16, b1);
    const int32_t b17 = treeSess.allocCell(17, b16);

    const sblm::Session::BatchItem treeItems[] = {
        {c12, true}, {a13, true}, {a14, true}, {a15, true}, {b1, true}, {b16, true}, {b17, true},
    };
    std::vector<float> treeLogits;
    CHECK(treeSess.evalBatch(treeItems, 7, treeLogits) == 7, "tree evalBatch");

    float maxTreeDiff = 0.0f;
    for (int step = 0; step < 4; ++step) {
        const float *got = treeLogits.data() + static_cast<size_t>(step) * V;
        const float *ref = refAHw.data() + (prefix.size() + static_cast<size_t>(step)) * V;
        for (int v = 0; v < V; ++v) maxTreeDiff = std::max(maxTreeDiff, std::fabs(got[v] - ref[v]));
    }
    for (int step = 1; step < 4; ++step) {
        const float *got = treeLogits.data() + static_cast<size_t>(3 + step) * V;
        const float *ref = refBHw.data() + (prefix.size() + static_cast<size_t>(step)) * V;
        for (int v = 0; v < V; ++v) maxTreeDiff = std::max(maxTreeDiff, std::fabs(got[v] - ref[v]));
    }
    CHECK(maxTreeDiff < 1e-4f, "tree KV-cache vs sequential mismatch");

    // Verify freeing branch cells returns usedCells to exact prefix length
    treeSess.freeCells({c12, a13, a14, a15, b1, b16, b17});
    CHECK(treeSess.usedCells() == static_cast<int>(prefix.size()), "freeCells leak");

    // Verify ancestor chain guard rejects orphaned/freed/reused parent cells cleanly
    {
        sblm::Session guardSess(model, 1, false, 16);
        const int32_t c0 = guardSess.allocCell(1, -1);
        const int32_t c1 = guardSess.allocCell(8, c0);
        const int32_t c2 = guardSess.allocCell(9, c1);
        std::vector<float> tmp;
        const sblm::Session::BatchItem okBatch[] = {{c0, false}, {c1, false}, {c2, true}};
        CHECK(guardSess.evalBatch(okBatch, 3, tmp) == 1, "valid chain eval");
        // Free parent c1 -> c2's ancestor chain is now broken (dead cell)
        guardSess.freeCell(c1);
        const sblm::Session::BatchItem badDead[] = {{c2, true}};
        CHECK(guardSess.evalBatch(badDead, 1, tmp) == -1, "dead ancestor must fail");
        // Reallocate c1 as a root (pos=0) -> c2 (pos=2) now points to pos=0 (!= 1), must still fail!
        const int32_t reused = guardSess.allocCell(10, -1);
        CHECK(reused == c1, "expected slot reuse");
        CHECK(guardSess.evalBatch(badDead, 1, tmp) == -1, "reused ancestor with mismatched pos must fail");
        // Free and reallocate c1 at the SAME position (pos=1) under the SAME root c0 -> generation guard catches it!
        guardSess.freeCell(reused);
        const int32_t reusedSamePos = guardSess.allocCell(11, c0);
        CHECK(reusedSamePos == c1, "expected same-position slot reuse");
        CHECK(guardSess.evalBatch(badDead, 1, tmp) == -1, "reused ancestor at same pos must fail via gen check");
    }

    std::printf("[PASS] testTreeKvCacheAndCanonAndNgramParity (maxSimdDiff=%.2e, maxTreeDiff=%.2e)\n",
                maxSimdDiff, maxTreeDiff);
}

void testLoaderValidationHardening() {
    const auto good = makeSyntheticSblm(/*isBpe=*/false, /*useConv=*/true, /*useNgram=*/true, /*useQkNorm=*/true, 777);

    // 1. Truncated header and truncated payload
    {
        sblm::Model m;
        CHECK(!m.openBuffer(std::vector<uint8_t>(good.begin(), good.begin() + 64)), "truncated header must fail");
        CHECK(!m.openBuffer(std::vector<uint8_t>(good.begin(), good.end() - 128)), "truncated payload must fail");
    }

    // 2. Overflowing n_heads * head_dim (wraps in 32-bit unsigned multiplication to d_model=64)
    {
        auto buf = good;
        sblm::SblmHeader hdr{};
        std::memcpy(&hdr, buf.data(), sizeof(hdr));
        hdr.n_heads = 0x10001u;
        hdr.head_dim = 0x10000u;
        std::memcpy(buf.data(), &hdr, sizeof(hdr));
        sblm::Model m;
        CHECK(!m.openBuffer(buf), "overflowing n_heads*head_dim must fail");
    }

    // 3. Out-of-range special token IDs (tok_b_id == vocab_size, bos_id == -2, unk_id == -1)
    for (int mode = 0; mode < 3; ++mode) {
        auto buf = good;
        sblm::SblmHeader hdr{};
        std::memcpy(&hdr, buf.data(), sizeof(hdr));
        if (mode == 0) hdr.tok_b_id = static_cast<int32_t>(hdr.vocab_size);
        else if (mode == 1) hdr.bos_id = -2;
        else hdr.unk_id = -1;
        std::memcpy(buf.data(), &hdr, sizeof(hdr));
        sblm::Model m;
        CHECK(!m.openBuffer(buf), "out-of-range special token ID must fail");
    }

    // 4. Misaligned F32 tensor (non-4-byte-aligned APK slice offset)
    {
        const std::string misFile = (std::filesystem::temp_directory_path() / "sblm_test_misaligned.apk").string();
        {
            std::ofstream f(misFile, std::ios::binary);
            std::vector<char> pad(4097, 0);  // offset 4097 is not 4-byte aligned!
            f.write(pad.data(), static_cast<std::streamsize>(pad.size()));
            f.write(reinterpret_cast<const char *>(good.data()), static_cast<std::streamsize>(good.size()));
        }
        sblm::Model m;
        CHECK(!m.openFile(misFile, 4097, static_cast<int64_t>(good.size())), "misaligned APK F32 offset must fail");
        std::remove(misFile.c_str());
    }

    // 5. Model::close() clears tokenizer state (no dangling string_views)
    {
        sblm::Model m;
        CHECK(m.openBuffer(good), "good model must open");
        CHECK(m.tokenizer().vocabSize() > 0, "tokenizer populated");
        m.close();
        CHECK(!m.isValid(), "model invalid after close");
        CHECK(m.tokenizer().vocabSize() == 0, "tokenizer cleared on close");
    }

    std::printf("[PASS] testLoaderValidationHardening\n");
}

void testMmapOffsetAndWrappers() {
    // Write a fake APK container: 4096-byte zero padding + .sblm + 512-byte trailing bytes
    auto zhBytes = makeSyntheticSblm(/*isBpe=*/false, /*useConv=*/true, /*useNgram=*/true, /*useQkNorm=*/true, 101);
    auto enBytes = makeSyntheticSblm(/*isBpe=*/true, /*useConv=*/true, /*useNgram=*/true, /*useQkNorm=*/true, 202);

    const auto tmpDir = std::filesystem::temp_directory_path();
    const std::string zhApk = (tmpDir / "sblm_test_zh.apk").string();
    const std::string enFile = (tmpDir / "sblm_test_en.sblm").string();
    const int64_t apkOffset = 4096;
    {
        std::ofstream f(zhApk, std::ios::binary);
        std::vector<char> pad(static_cast<size_t>(apkOffset), 0x5A);
        f.write(pad.data(), static_cast<std::streamsize>(pad.size()));
        f.write(reinterpret_cast<const char *>(zhBytes.data()), static_cast<std::streamsize>(zhBytes.size()));
        std::vector<char> tail(512, 0x3C);
        f.write(tail.data(), static_cast<std::streamsize>(tail.size()));
    }
    {
        std::ofstream f(enFile, std::ios::binary);
        f.write(reinterpret_cast<const char *>(enBytes.data()), static_cast<std::streamsize>(enBytes.size()));
    }

    // Test corrupt file rejection
    sblm::Model bad;
    CHECK(!bad.openBuffer({0, 1, 2, 3}), "corrupt buffer should fail");

    // Test ZH wrapper with APK offset/length
    {
        zh_lm::Model zh(zhApk, 2, false, apkOffset, static_cast<int64_t>(zhBytes.size()));
        zh.prime("你好");
        const auto sc1 = zh.score("你好", "women", {"我们", "今天"});
        CHECK(sc1.size() == 2 && std::isfinite(sc1[0]) && std::isfinite(sc1[1]), "zh score finite");
        const auto gen = zh.generate("你好", "women", 2, 3);
        CHECK(!gen.empty(), "zh generate non-empty");
        const auto pl = zh.plain("你好", {"我们", "今天"});
        CHECK(pl.size() == 2 && std::isfinite(pl[0]), "zh plain finite");
        // Verify score() after plain() (aside cache safety!) gives identical scores
        const auto sc2 = zh.score("你好", "women", {"我们", "今天"});
        CHECK(std::fabs(sc1[0] - sc2[0]) < 1e-4f && std::fabs(sc1[1] - sc2[1]) < 1e-4f,
              "zh score after plain aside mismatch");
        const auto nw = zh.nextWords("你好", 3);
        CHECK(!nw.empty() && nw.size() <= 3, "zh nextWords");
    }

    // Test JA wrapper with APK offset/length
    {
        ja_lm::Model ja(zhApk, 2, false, apkOffset, static_cast<int64_t>(zhBytes.size()));
        ja.prime("東京");
        const auto sc = ja.score("東京", "あい", {"あい", "東京"});
        const auto scFast = ja.scoreFast("東京", "あい", {"あい", "東京"});
        CHECK(sc.size() == 2 && scFast.size() == 2, "ja score sizes");
        // Relative difference between candidates must match between score() and scoreFast()!
        CHECK(std::fabs((sc[0] - sc[1]) - (scFast[0] - scFast[1])) < 1e-4f, "ja score vs scoreFast diff");
        const auto gen = ja.generate("東京", "あい", 2, 3);
        CHECK(!gen.empty(), "ja generate");
        const auto pl = ja.plain("東京", {"あい"});
        CHECK(pl.size() == 1 && std::isfinite(pl[0]), "ja plain");
        const auto nw = ja.nextWords("東京", 3);
        CHECK(!nw.empty(), "ja nextWords");
        const auto nwf = ja.nextWordsFast("東京", {"あい", "東京"}, 3);
        CHECK(!nwf.empty(), "ja nextWordsFast");
    }

    // Test EN BPE wrapper
    {
        sebtype_lm::Model en(enFile, 2, false);
        const auto sc = en.score("hello", "helo", {"hello", "world", "helo"}, false);
        CHECK(sc.size() == 3 && std::isfinite(sc[0]) && std::isfinite(sc[1]) && std::isfinite(sc[2]), "en score");
        const auto ic = en.scoreInContext("hello", {"world", "the"});
        CHECK(ic.size() == 2 && std::isfinite(ic[0]) && std::isfinite(ic[1]), "en scoreInContext");
        const auto nw = en.nextWords("hello", 3);
        CHECK(!nw.empty(), "en nextWords");
        const auto ranked = sebtype_lm::rank(en, "hello", "helo", {{"hello", 1.0f}, {"world", 0.5f}}, false);
        CHECK(!ranked.committed.empty(), "en rank");
    }

    std::remove(zhApk.c_str());
    std::remove(enFile.c_str());
    std::printf("[PASS] testMmapOffsetAndWrappers\n");
}

size_t utf8Len(const std::string &s) {
    size_t n = 0;
    for (unsigned char c : s) {
        if ((c & 0xc0u) != 0x80u) ++n;
    }
    return n;
}

void testDeepContextWindowNormalizationAndArena() {
    auto cjkBytes = makeSyntheticSblm(/*isBpe=*/false, /*useConv=*/true, /*useNgram=*/true, /*useQkNorm=*/true,
                                      /*seed=*/303, /*maxCtx=*/512);
    auto enBytes = makeSyntheticSblm(/*isBpe=*/true, /*useConv=*/true, /*useNgram=*/true, /*useQkNorm=*/true,
                                     /*seed=*/404, /*maxCtx=*/512);
    const auto tmpDir = std::filesystem::temp_directory_path();
    const std::string cjkFile = (tmpDir / "sblm_test_deep_cjk.sblm").string();
    const std::string enFile = (tmpDir / "sblm_test_deep_en.sblm").string();
    {
        std::ofstream f(cjkFile, std::ios::binary);
        f.write(reinterpret_cast<const char *>(cjkBytes.data()), static_cast<std::streamsize>(cjkBytes.size()));
    }
    {
        std::ofstream f(enFile, std::ios::binary);
        f.write(reinterpret_cast<const char *>(enBytes.data()), static_cast<std::streamsize>(enBytes.size()));
    }

    // 1. ZH: multi-line normalization, hysteresis KV-cache reuse, setContextBudget, and 768-cell arena stress
    {
        zh_lm::Model zh(cjkFile, 2, false);
        CHECK(zh.session().maxCells() == 768, "zh_lm arena must be 768 cells");

        // Multi-line normalization
        CHECK(zh.window("你好\n我们") == "你好。我们", "zh internal newline -> 。");
        CHECK(zh.window("你好\r\n\r\n我们") == "你好。我们", "zh CRLF run -> single 。");
        CHECK(zh.window("你好\n   \n我们") == "你好。我们", "zh blank line -> single 。");
        CHECK(zh.window("你好。\n我们") == "你好。我们", "zh no double 。。");
        CHECK(zh.window("你好！\n我们") == "你好！我们", "zh no 。 after ！");
        CHECK(zh.window("你好？\n我们") == "你好？我们", "zh no 。 after ？");
        CHECK(zh.window("你好，\n我们") == "你好，我们", "zh no 。 after ，");
        CHECK(zh.window("你好…\n我们") == "你好…我们", "zh no 。 after …");
        CHECK(zh.window("你好!\n我们") == "你好!我们", "zh no 。 after !");
        CHECK(zh.window("你好\n\r\n") == "你好。", "zh trailing newlines -> 。");
        CHECK(zh.window("\n\n你好\n") == "你好。", "zh strip leading & trailing newline -> 。");
        CHECK(zh.window("你好   \n") == "你好。", "zh trim trailing ws before trailing newline -> 。");
        CHECK(zh.window("你好。\n") == "你好。", "zh no double 。 on trailing newline");
        CHECK(zh.window("你好！\r\n") == "你好！", "zh no 。 after ！ on trailing newline");
        CHECK(zh.window("\n\r\n").empty(), "zh newline-only -> empty");

        // Hysteresis window KV-cache reuse past 64 chars and trimming past 256 chars
        const char *pool[] = {"你", "好", "我", "们", "今", "天", "中", "国"};
        std::string ctx;
        for (int i = 0; i < 80; ++i) ctx += pool[i % 8];
        zh.prime(ctx);
        for (int step = 0; step < 5; ++step) {
            ctx += pool[(80 + step) % 8];
            zh.profile = {};
            zh.prime(ctx);
            CHECK(zh.profile.tokens == 1, "zh incremental KV reuse past 64 chars (1 new token)");
        }
        // Grow past 256 chars -> trims cleanly back to minChars = 128
        while (utf8Len(ctx) < 256) ctx += pool[utf8Len(ctx) % 8];
        zh.prime(ctx);
        CHECK(utf8Len(zh.window(ctx)) == 256, "zh 256 chars fits within default maxChars");
        ctx += "你";  // 257 chars -> trim to 128
        zh.prime(ctx);
        CHECK(utf8Len(zh.window(ctx)) == 128, "zh trims back to 128 chars past maxChars");
        // Subsequent commits extend incrementally from 128 without cold prefill
        for (int step = 0; step < 5; ++step) {
            ctx += pool[step % 8];
            zh.profile = {};
            zh.prime(ctx);
            CHECK(zh.profile.tokens == 1, "zh incremental KV reuse after hysteresis trim");
            CHECK(utf8Len(zh.window(ctx)) == static_cast<size_t>(129 + step), "zh window grows incrementally");
        }

        // 768-cell arena stress: 256-char context + 32-letter typed + 6x40-char (240-node) candidate tree + generate + plain
        std::string ctx256;
        for (int i = 0; i < 256; ++i) ctx256 += pool[i % 8];
        std::vector<std::string> bigTexts;
        for (int t = 0; t < 6; ++t) {
            std::string s;
            for (int c = 0; c < 40; ++c) s += pool[(t * 3 + c) % 8];
            bigTexts.push_back(s);
        }
        zh.prime(ctx256);
        const std::string longTyped = "womenjintianzhongguonihaowomenji";  // 32 letters
        const auto scBefore = zh.score(ctx256, longTyped, bigTexts);
        CHECK(scBefore.size() == 6 && std::isfinite(scBefore[0]) && std::isfinite(scBefore[5]),
              "zh 768-cell arena handles 256 ctx + 32 letters + 240 tree nodes");
        const auto gen = zh.generate(ctx256, longTyped, 4, 8);
        CHECK(!gen.empty(), "zh generate succeeds on 256-char ctx");
        const auto pl = zh.plain(ctx256, {"我们", "今天"});
        CHECK(pl.size() == 2 && std::isfinite(pl[0]), "zh plain aside succeeds on 256-char ctx");
        const auto scAfter = zh.score(ctx256, longTyped, bigTexts);
        CHECK(std::fabs(scBefore[0] - scAfter[0]) < 1e-4f, "zh plain aside preserves score on 256-char ctx");

        // Oversized candidate exceeding max_ctx - prefix.size() (while <= TREE_MAX=240) returns -inf
        // without throwing and leaves valid siblings intact!
        {
            std::string oversized;
            for (int c = 0; c < 205; ++c) oversized += pool[c % 8];  // 257+66+205 = 528 > 512, <= 240 TREE_MAX
            const std::string maxTyped(64, 'a');
            const auto scAlone = zh.score(ctx256, maxTyped, {"我们"});
            const auto scMixed = zh.score(ctx256, maxTyped, {oversized, "我们"});
            CHECK(scMixed.size() == 2 && std::isinf(scMixed[0]) && scMixed[0] < 0.0f &&
                      std::isfinite(scMixed[1]) && std::fabs(scMixed[1] - scAlone[0]) < 1e-4f,
                  "zh oversized candidate returns -inf while sibling scores cleanly");
        }

        // setContextBudget validation/clamping against model's actual token cap (383 on 512-ctx)
        std::string ctx450;
        for (int i = 0; i < 450; ++i) ctx450 += pool[i % 8];
        zh.setContextBudget(100, 9999);
        CHECK(utf8Len(zh.window(ctx450)) <= 383, "zh setContextBudget clamps maxChars to model token cap");

        // Whole-UTF-8-character trimming on multi-byte fallback emojis (4 byte tokens each, 110*4 = 440 > 383)
        {
            zh.setContextBudget(128, 256);
            std::string emojis;
            for (int i = 0; i < 110; ++i) emojis += "\xF0\x9F\x98\x80";  // 😀 (4 bytes -> 4 byte tokens)
            zh.prime(emojis);
            // Must fit within 384 total tokens (1 BOS + 95 whole emojis * 4 = 381 <= 384) without splitting a char!
            CHECK(zh.session().usedCells() == 1 + 95 * 4, "zh byte-fallback emoji trimmed on whole UTF-8 char boundary");
        }

        zh.setContextBudget(32, 64);
        CHECK(utf8Len(zh.window(ctx256)) == 32, "zh setContextBudget(32, 64) trims to 32");
        zh.setContextBudget(80, 40);  // min > max clamped safely to 40..40
        CHECK(utf8Len(zh.window(ctx256)) == 40, "zh setContextBudget clamps min <= max");
        zh.setContextBudget(0, 0);
        CHECK(zh.window(ctx256).empty(), "zh setContextBudget(0, 0) yields empty window");
    }

    // 2. JA: multi-line normalization, hysteresis KV-cache reuse, and 768-cell arena stress
    {
        ja_lm::Model ja(cjkFile, 2, false);
        CHECK(ja.session().maxCells() == 768, "ja_lm arena must be 768 cells");
        CHECK(ja.window("東京\nあい") == "東京。あい", "ja internal newline -> 。");
        CHECK(ja.window("東京。\nあい") == "東京。あい", "ja no double 。。");
        CHECK(ja.window("東京！\r\nあい\n") == "東京！あい。", "ja no 。 after ！ and trailing newline -> 。");
        CHECK(ja.window("東京！\n") == "東京！", "ja no 。 after ！ on trailing newline");

        const char *jpool[] = {"東", "京", "あ", "い", "は", "が", "の", "を"};
        std::string ctx;
        for (int i = 0; i < 256; ++i) ctx += jpool[i % 8];
        ja.prime(ctx);
        CHECK(utf8Len(ja.window(ctx)) == 256, "ja 256 chars fits within default maxChars");
        ctx += "東";  // 257 -> trims to 128
        ja.prime(ctx);
        CHECK(utf8Len(ja.window(ctx)) == 128, "ja trims back to 128 chars past maxChars");
        ctx += "京";
        ja.profile = {};
        ja.prime(ctx);
        CHECK(ja.profile.tokens == 1, "ja incremental KV reuse after trim");
        CHECK(utf8Len(ja.window(ctx)) == 129, "ja window grows incrementally");

        // 768-cell arena stress: 256-char ctx + 240-node tree + generate + plain
        std::string ctx256;
        for (int i = 0; i < 256; ++i) ctx256 += jpool[i % 8];
        std::vector<std::string> bigTexts;
        for (int t = 0; t < 6; ++t) {
            std::string s;
            for (int c = 0; c < 40; ++c) s += jpool[(t * 3 + c) % 8];
            bigTexts.push_back(s);
        }
        const auto sc = ja.score(ctx256, "あいあいあいあい", bigTexts);
        CHECK(sc.size() == 6 && std::isfinite(sc[0]) && std::isfinite(sc[5]),
              "ja 768-cell arena handles 256 ctx + 240 tree nodes");
        const auto gen = ja.generate(ctx256, "あいあいあいあい", 4, 8);
        CHECK(!gen.empty(), "ja generate succeeds on 256-char ctx");
        const auto pl = ja.plain(ctx256, {"東京", "あい"});
        CHECK(pl.size() == 2 && std::isfinite(pl[0]), "ja plain succeeds on 256-char ctx");

        // Oversized candidate in both score() and scoreFast() returns -inf without throwing while sibling scores cleanly
        {
            std::string oversized;
            for (int c = 0; c < 205; ++c) oversized += jpool[c % 8];
            const std::string maxTyped(64, 'a');
            const auto scAlone = ja.score(ctx256, maxTyped, {"東京"});
            const auto scMixed = ja.score(ctx256, maxTyped, {oversized, "東京"});
            const auto sfMixed = ja.scoreFast(ctx256, maxTyped, {oversized, "東京"});
            CHECK(scMixed.size() == 2 && std::isinf(scMixed[0]) && scMixed[0] < 0.0f &&
                      std::isfinite(scMixed[1]) && std::fabs(scMixed[1] - scAlone[0]) < 1e-4f,
                  "ja score() oversized candidate returns -inf while sibling scores cleanly");
            CHECK(sfMixed.size() == 2 && std::isinf(sfMixed[0]) && sfMixed[0] < 0.0f &&
                      std::isfinite(sfMixed[1]) && std::fabs(sfMixed[1] - scAlone[0]) < 1e-4f,
                  "ja scoreFast() oversized candidate returns -inf while sibling scores cleanly");
        }

        // Whole-UTF-8-character trimming on byte-fallback emojis + setContextBudget upper clamp
        {
            std::string emojis;
            for (int i = 0; i < 110; ++i) emojis += "\xF0\x9F\x98\x80";
            ja.prime(emojis);
            CHECK(ja.session().usedCells() == 1 + 95 * 4, "ja byte-fallback emoji trimmed on whole UTF-8 char boundary");
            ja.setContextBudget(100, 9999);
            std::string ctx450;
            for (int i = 0; i < 450; ++i) ctx450 += jpool[i % 8];
            CHECK(utf8Len(ja.window(ctx450)) <= 383, "ja setContextBudget clamps maxChars to model token cap");
        }
    }

    // 3. EN: multi-line normalization, trailing-\n auto-cap preservation, 450..900 budget, token-count safety guard
    {
        sebtype_lm::Model en(enFile, 2, false);
        CHECK(en.session().maxCells() == 768, "sebtype_lm arena must be 768 cells");

        // Multi-line normalization (joins turns with ". " / "." unless already punctuated)
        CHECK(en.window("hello\nworld") == "hello. world", "en internal newline -> '. '");
        CHECK(en.window("hello\r\n\r\nworld") == "hello. world", "en CRLF run -> single '. '");
        CHECK(en.window("hello \n world") == "hello. world", "en trims space before period, avoids double spaces");
        CHECK(en.window("hello.\nworld") == "hello. world", "en no double period after '.'");
        CHECK(en.window("hello?\nworld") == "hello? world", "en no period after '?'");
        CHECK(en.window("Hi,\nworld") == "Hi, world", "en no period after ','");
        CHECK(en.window("hello\n") == "hello.", "en trailing newline ends unpunctuated turn with '.'");
        CHECK(en.window("hello.\n") == "hello.", "en trailing newline after '.' avoids '..'");
        CHECK(en.window("\nhello") == "hello", "en strips leading newline without leading '.'");

        // Fixed-budget word-boundary snap (minChars == maxChars)
        en.setContextBudget(5, 5);
        CHECK(en.window("x hello") == "hello", "en setContextBudget(5, 5) snaps to word boundary");
        CHECK(en.window("x helloo") == "", "en setContextBudget(5, 5) skips word longer than budget");
        en.setContextBudget(450, 900);

        // CRITICAL: trailing \n still triggers sentence-start capitalization in score()!
        sebtype_lm::PieceScores psNewline{}, psMidline{};
        (void)en.score("hello\n", "world", {"world"}, false, nullptr, false, nullptr, &psNewline);
        (void)en.score("hello\nworld ", "the", {"the"}, false, nullptr, false, nullptr, &psMidline);
        const int capWorldTok = en.rawModel().tokenizer().findPiece("\xE2\x96\x81World");
        const int lowTheTok = en.rawModel().tokenizer().findPiece("\xE2\x96\x81the");
        CHECK(!psNewline.pieces.empty() && !psNewline.pieces[0].empty() && psNewline.pieces[0][0] == capWorldTok,
              "en score() auto-capitalizes after trailing newline");
        CHECK(!psMidline.pieces.empty() && !psMidline.pieces[0].empty() && psMidline.pieces[0][0] == lowTheTok,
              "en score() keeps lowercase mid-line after internal newline");

        // Default 450..900 hysteresis window
        std::string prose;
        while (prose.size() < 1200) prose += "hello world the ";
        const std::string w0 = en.window(prose);
        CHECK(w0.size() >= 450 && w0.size() <= 900, "en default window in [450..900]");
        (void)en.nextWords(prose, 3);
        const std::string w1 = en.window(prose + "hello world");
        CHECK(w1 == w0 + " hello world", "en hysteresis extends incrementally");

        // setContextBudget()
        en.setContextBudget(150, 300);
        const std::string wSmall = en.window(prose);
        CHECK(wSmall.size() >= 150 && wSmall.size() <= 300, "en setContextBudget(150, 300) respected");

        // Adversarial short-word token-count safety guard (<= max_ctx - 96 = 416 tokens)
        en.setContextBudget(450, 900);
        std::string adv;
        for (int i = 0; i < 450; ++i) adv += "a ";  // 900 chars -> ~451 tokens (> 416)
        sebtype_lm::PieceScores psAdv{};
        const auto scAdv = en.score(adv, "hello", {"hello", "world"}, false, nullptr, false, nullptr, &psAdv);
        CHECK(scAdv.size() == 2 && std::isfinite(scAdv[0]), "en adversarial 900-char short-word context succeeds");
        // prompt includes context + <T> + 5 letters + <S>, so context alone was <= 416 tokens (prompt <= 423)
        CHECK(psAdv.prompt.size() <= 512 - 96 + 7, "en token-count safety guard keeps context <= max_ctx - 96");

        // Oversized typed hint (>64 letters) and oversized candidate exceeding max_ctx in score() & scoreInContext()
        {
            const std::string hugeTyped(120, 'a');
            const std::string hugeCand(250, 'q');  // 250 single-letter tokens -> pushes depth past max_ctx=512 in both score() & scoreInContext()
            const auto scHuge = en.score(adv, hugeTyped, {hugeCand, "hello", "world"}, false);
            CHECK(scHuge.size() == 3 && std::isinf(scHuge[0]) && scHuge[0] < 0.0f &&
                      std::isfinite(scHuge[1]) && std::isfinite(scHuge[2]),
                  "en score() caps huge hint & skips oversized candidate while scoring siblings");
            const auto icHuge = en.scoreInContext(adv, {hugeCand, "hello"});
            CHECK(icHuge.size() == 2 && std::isinf(icHuge[0]) && icHuge[0] < 0.0f && std::isfinite(icHuge[1]),
                  "en scoreInContext() skips oversized candidate while scoring siblings");
        }
    }

    std::remove(cjkFile.c_str());
    std::remove(enFile.c_str());
    std::printf("[PASS] testDeepContextWindowNormalizationAndArena\n");
}

}  // namespace

int main() {
    testFp16Roundtrip();
    testScaledFp16AndCanonKernels();
    testThreadPool();
    testSimdVsScalarKernels();
    testTreeKvCacheAndCanonAndNgramParity();
    testLoaderValidationHardening();
    testMmapOffsetAndWrappers();
    testDeepContextWindowNormalizationAndArena();
    if (gFailures > 0) {
        std::fprintf(stderr, "FAILED: %d check(s) failed\n", gFailures);
        return 1;
    }
    std::printf("ALL sebtype-rt unit tests passed!\n");
    return 0;
}
