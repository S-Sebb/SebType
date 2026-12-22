// SebType zero-dependency inference runtime (sebtype-rt): mmap .sblm Model & KV-tree Session.
// Apache-2.0, SebType.
#pragma once

#include <cstdint>
#include <string>
#include <vector>

#include "sblm_format.h"
#include "sblm_kernels.h"
#include "sblm_threadpool.h"
#include "sblm_tokenizer.h"

namespace sblm {

struct LayerWeights {
    const float *canon = nullptr;   // [conv_kernel, d_model] F32 (if has_canon_conv)
    const float *norm1 = nullptr;   // [d_model] F32
    const BlockQ4_0_4x8 *wq = nullptr;      // [d_model, d_model] Q4_0_4x8
    const BlockQ4_0_4x8 *wk = nullptr;      // [kv_dim, d_model] Q4_0_4x8
    const BlockQ4_0_4x8 *wv = nullptr;      // [kv_dim, d_model] Q4_0_4x8
    const BlockQ4_0_4x8 *wo = nullptr;      // [d_model, d_model] Q4_0_4x8
    const float *qNorm = nullptr;   // [head_dim] F32 (if has_qk_norm)
    const float *kNorm = nullptr;   // [head_dim] F32 (if has_qk_norm)
    const float *norm2 = nullptr;   // [d_model] F32
    const BlockQ4_0_4x8 *wGate = nullptr;   // [ffn_dim, d_model] Q4_0_4x8
    const BlockQ4_0_4x8 *wUp = nullptr;     // [ffn_dim, d_model] Q4_0_4x8
    const BlockQ4_0_4x8 *wDown = nullptr;   // [d_model, ffn_dim] Q4_0_4x8
};

// Read-only mmapped .sblm model. Zero load-time weight repacking RAM.
class Model {
public:
    Model() = default;
    ~Model();
    Model(const Model &) = delete;
    Model &operator=(const Model &) = delete;

    // Memory-map a standalone .sblm file, or an uncompressed slice inside an Android APK (offset/length).
    bool openFile(const std::string &path, int64_t offset = 0, int64_t length = 0);
    // Load from an owned byte buffer (useful for unit tests).
    bool openBuffer(std::vector<uint8_t> bytes);
    void close();

    bool isValid() const { return mValid; }
    const SblmHeader &header() const { return mHeader; }
    const Tokenizer &tokenizer() const { return mTokenizer; }

    bool hasQkNorm() const { return (mHeader.flags & kFlagHasQkNorm) != 0; }
    bool hasCanonConv() const { return (mHeader.flags & kFlagHasCanonConv) != 0; }
    bool hasNgram() const { return (mHeader.flags & kFlagHasNgram) != 0; }
    bool ngramIsQ4() const { return (mHeader.flags & kFlagNgramQ4) != 0; }
    bool hasBoundaryHead() const { return (mHeader.flags & kFlagHasBoundaryHead) != 0; }

    const BlockQ8_0 *tokEmb() const { return mTokEmb; }
    const float *finalNorm() const { return mFinalNorm; }
    const LayerWeights &layer(int idx) const { return mLayers[static_cast<size_t>(idx)]; }

    const BlockQ4_0 *ngramTableQ4() const { return mNgramTableQ4; }
    const BlockQ8_0 *ngramTableQ8() const { return mNgramTableQ8; }
    const float *ngramProj() const { return mNgramProj; }
    const float *ngramNorm() const { return mNgramNorm; }
    float ngramGate() const { return mNgramGate; }

    const float *ropeCos(int pos) const { return mRopeCos.data() + static_cast<size_t>(pos) * (mHeader.head_dim / 2); }
    const float *ropeSin(int pos) const { return mRopeSin.data() + static_cast<size_t>(pos) * (mHeader.head_dim / 2); }

private:
    bool parseMapped(const uint8_t *base, size_t size);

    bool mValid = false;
    SblmHeader mHeader{};
    Tokenizer mTokenizer;

    const BlockQ8_0 *mTokEmb = nullptr;
    const float *mFinalNorm = nullptr;
    std::vector<LayerWeights> mLayers;

    const BlockQ4_0 *mNgramTableQ4 = nullptr;
    const BlockQ8_0 *mNgramTableQ8 = nullptr;
    const float *mNgramProj = nullptr;
    const float *mNgramNorm = nullptr;
    float mNgramGate = 0.0f;

    std::vector<float> mRopeCos;
    std::vector<float> mRopeSin;

    // Backing storage (either mmap or owned buffer)
    std::vector<uint8_t> mOwned;
    void *mMapBase = nullptr;
    size_t mMapSize = 0;
#ifdef _WIN32
    void *mFileHandle = nullptr;
    void *mMapHandle = nullptr;
#endif
};

// Fixed-capacity tree KV-cache arena + execution scratchpad for a single Model.
// Supports arbitrary branching trees, O(1) backspace rollback, aside trees, 3-hop Canon Conv1d(k=4),
// and 2/3/4-gram hash lookups via explicit parent[cell] pointers. Not thread-safe (one caller at a time).
class Session {
public:
    struct Cell {
        int32_t token = -1;
        int32_t parent = -1;
        int32_t pos = 0;
        bool alive = false;
        uint64_t gen = 0;
        uint64_t parentGen = 0;
    };

    struct BatchItem {
        int32_t cell = -1;
        bool needLogits = false;
    };

    explicit Session(const Model &model, int threads = 1, bool polling = false, int maxCells = 512,
                     const KernelOps *kernels = nullptr);

    const Model &model() const { return mModel; }
    const KernelOps &kernels() const { return mKernels; }
    int maxCells() const { return mMaxCells; }
    int usedCells() const { return mUsedCells; }

    // Allocate a cell as a child of parent (-1 for root at pos=0). Returns -1 if arena is full or pos >= max_ctx.
    int32_t allocCell(int32_t token, int32_t parent);
    void freeCell(int32_t cell);
    void freeCells(const std::vector<int32_t> &cells);
    void reset();
    // Advises the OS to reclaim unused tail pages of the KV/Canon arenas and shrinks large scratch buffers.
    void trim();

    const Cell &cell(int32_t id) const { return mCells[static_cast<size_t>(id)]; }

    // Evaluates items[0..count-1] in a single batched forward pass.
    // Every item's parent must either have been evaluated in an earlier call or appear earlier in items[].
    // Writes one contiguous float[vocab_size] row per item with needLogits==true into logitsOut (in order).
    // Returns the number of logit rows written (or -1 on error).
    int evalBatch(const BatchItem *items, int count, std::vector<float> &logitsOut);

private:
    void computeNgram(int32_t cellId, float *dst);
    void applyRope(float *vec, int nHeads, int headDim, int pos) const;

    // Demand-paged zero-initialized arena: anonymous mmap on POSIX so untouched cell pages consume
    // zero physical RSS/PSS and unused tail pages can be returned via madvise(MADV_DONTNEED).
    template <typename T>
    class LazyArena {
    public:
        LazyArena() = default;
        ~LazyArena();
        LazyArena(const LazyArena &) = delete;
        LazyArena &operator=(const LazyArena &) = delete;

        void allocate(size_t count);
        void release();
        void resetPages();
        void discardRange(size_t byteOffset, size_t byteLen);

        T *data() { return mData; }
        const T *data() const { return mData; }
        size_t size() const { return mCount; }

    private:
        T *mData = nullptr;
        size_t mCount = 0;
        std::vector<T> mVec;
#ifndef _WIN32
        void *mMapBase = nullptr;
        size_t mMapBytes = 0;
#endif
    };

    const Model &mModel;
    const KernelOps &mKernels;
    ThreadPool mPool;
    int mMaxCells = 512;
    int mUsedCells = 0;
    uint64_t mNextGen = 1;

    std::vector<Cell> mCells;
    std::vector<uint64_t> mFreeBits;

    // KV cache: [n_layers][maxCells][kv_dim] stored in IEEE-754 FP16 (demand-paged)
    LazyArena<uint16_t> mKCache;
    LazyArena<uint16_t> mVCache;
    // Canon conv pre-conv input cache: [n_layers][maxCells][d_model] stored in scaled IEEE-754 FP16
    // with one power-of-two FP32 scale per (layer, cell) in mCanonScale ([n_layers][maxCells]).
    // When maxAbs <= 32768, scale == 1.0f (exact 10-bit FP16); otherwise scale = 2^k prevents FP16
    // overflow across the full FP32 ±3.4e38 range with zero mantissa rounding on scale/unscale.
    LazyArena<uint16_t> mCanonCache;
    LazyArena<float> mCanonScale;

    // Reusable per-batch scratch buffers (grow lazily up to max batch size, zero per-call churn)
    std::vector<int32_t> mChainBuf;
    std::vector<size_t> mChainOff;
    std::vector<int> mChainLen;
    std::vector<float> mX;
    std::vector<float> mNormBuf;
    std::vector<ActQ8> mActQ8;
    std::vector<float> mQ;
    std::vector<float> mK;
    std::vector<float> mV;
    std::vector<float> mAttnOut;
    std::vector<float> mAttnScores;
    std::vector<float> mGate;
    std::vector<float> mUp;
    std::vector<float> mTmp;
    std::vector<float> mNgramCat;
    std::vector<float> mNgramProjBuf;
    std::vector<float> mNgramNormBuf;
};

}  // namespace sblm
