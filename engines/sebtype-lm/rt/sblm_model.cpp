// SebType zero-dependency inference runtime (sebtype-rt): mmap .sblm Model & KV-tree Session.
// Apache-2.0, SebType.
#include "sblm_model.h"

#include <algorithm>
#include <bit>
#include <cmath>
#include <cstring>
#include <unordered_map>

#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#else
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

namespace sblm {
namespace {

constexpr uint64_t kNgramP1 = 1000003ULL;
constexpr uint64_t kNgramP2 = 1000033ULL;
constexpr uint64_t kNgramP3 = 1000037ULL;
constexpr uint64_t kNgramP4 = 1000039ULL;

inline float silu(float x) {
    return x / (1.0f + std::exp(-x));
}

}  // namespace

Model::~Model() { close(); }

void Model::close() {
    mValid = false;
    mTokenizer.clear();
    mTokEmb = nullptr;
    mFinalNorm = nullptr;
    mLayers.clear();
    mNgramTableQ4 = nullptr;
    mNgramTableQ8 = nullptr;
    mNgramProj = nullptr;
    mNgramNorm = nullptr;
    mNgramGate = 0.0f;
    mRopeCos.clear();
    mRopeSin.clear();
    mOwned.clear();
#ifdef _WIN32
    if (mMapBase) UnmapViewOfFile(mMapBase);
    if (mMapHandle) CloseHandle(static_cast<HANDLE>(mMapHandle));
    if (mFileHandle) CloseHandle(static_cast<HANDLE>(mFileHandle));
    mMapBase = mMapHandle = mFileHandle = nullptr;
#else
    if (mMapBase) munmap(mMapBase, mMapSize);
    mMapBase = nullptr;
    mMapSize = 0;
#endif
}

bool Model::openBuffer(std::vector<uint8_t> bytes) {
    close();
    mOwned = std::move(bytes);
    if (mOwned.empty()) return false;
    if (!parseMapped(mOwned.data(), mOwned.size())) {
        close();
        return false;
    }
    return true;
}

bool Model::openFile(const std::string &path, int64_t offset, int64_t length) {
    close();
    if (path.empty() || offset < 0 || length < 0) return false;

#ifdef _WIN32
    const int wlen = MultiByteToWideChar(CP_UTF8, 0, path.c_str(), -1, nullptr, 0);
    if (wlen <= 0) return false;
    std::wstring wpath(static_cast<size_t>(wlen), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, path.c_str(), -1, wpath.data(), wlen);
    HANDLE fh = CreateFileW(wpath.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
                            FILE_ATTRIBUTE_NORMAL, nullptr);
    if (fh == INVALID_HANDLE_VALUE) return false;
    LARGE_INTEGER fsize{};
    if (!GetFileSizeEx(fh, &fsize) || fsize.QuadPart <= offset) {
        CloseHandle(fh);
        return false;
    }
    const int64_t avail = fsize.QuadPart - offset;
    const size_t useLen = length > 0 ? static_cast<size_t>(std::min<int64_t>(length, avail))
                                     : static_cast<size_t>(avail);
    SYSTEM_INFO si{};
    GetSystemInfo(&si);
    const int64_t gran = si.dwAllocationGranularity > 0 ? si.dwAllocationGranularity : 65536;
    const int64_t mapOff = (offset / gran) * gran;
    const size_t delta = static_cast<size_t>(offset - mapOff);
    const size_t mapLen = delta + useLen;
    HANDLE mh = CreateFileMappingW(fh, nullptr, PAGE_READONLY, 0, 0, nullptr);
    if (!mh) {
        CloseHandle(fh);
        return false;
    }
    void *view = MapViewOfFile(mh, FILE_MAP_READ, static_cast<DWORD>(mapOff >> 32),
                               static_cast<DWORD>(mapOff & 0xFFFFFFFFu), mapLen);
    if (!view) {
        CloseHandle(mh);
        CloseHandle(fh);
        return false;
    }
    mFileHandle = fh;
    mMapHandle = mh;
    mMapBase = view;
    mMapSize = mapLen;
    if (!parseMapped(static_cast<const uint8_t *>(view) + delta, useLen)) {
        close();
        return false;
    }
    return true;
#else
    const int fd = ::open(path.c_str(), O_RDONLY);
    if (fd < 0) return false;
    struct stat st{};
    if (::fstat(fd, &st) != 0 || st.st_size <= offset) {
        ::close(fd);
        return false;
    }
    const int64_t avail = static_cast<int64_t>(st.st_size) - offset;
    const size_t useLen = length > 0 ? static_cast<size_t>(std::min<int64_t>(length, avail))
                                     : static_cast<size_t>(avail);
    const long page = ::sysconf(_SC_PAGESIZE);
    const int64_t pageSize = page > 0 ? page : 4096;
    const int64_t mapOff = (offset / pageSize) * pageSize;
    const size_t delta = static_cast<size_t>(offset - mapOff);
    const size_t mapLen = delta + useLen;
    void *view = ::mmap(nullptr, mapLen, PROT_READ, MAP_PRIVATE, fd, static_cast<off_t>(mapOff));
    ::close(fd);
    if (view == MAP_FAILED) return false;
    mMapBase = view;
    mMapSize = mapLen;
    if (!parseMapped(static_cast<const uint8_t *>(view) + delta, useLen)) {
        close();
        return false;
    }
    return true;
#endif
}

bool Model::parseMapped(const uint8_t *base, size_t size) {
    if (!base || size < sizeof(SblmHeader)) return false;
    std::memcpy(&mHeader, base, sizeof(SblmHeader));
    if (std::memcmp(mHeader.magic, kSblmMagic, 4) != 0) return false;
    if (mHeader.version != kSblmVersion) return false;

    // Sensible upper bounds + checked 64-bit arithmetic to reject malformed headers cleanly.
    constexpr uint32_t kMaxVocab = 262144;
    constexpr uint32_t kMaxLayers = 64;
    constexpr uint32_t kMaxDModel = 4096;
    constexpr uint32_t kMaxFfnDim = 16384;
    constexpr uint32_t kMaxHeads = 128;
    constexpr uint32_t kMaxHeadDim = 256;
    constexpr uint32_t kMaxCtx = 4096;
    constexpr uint32_t kMaxTensors = 2048;
    constexpr uint32_t kMaxNgramBuckets = 16777216;
    constexpr uint32_t kMaxNgramDim = 256;

    if (mHeader.vocab_size == 0 || mHeader.vocab_size > kMaxVocab ||
        mHeader.n_layers == 0 || mHeader.n_layers > kMaxLayers ||
        mHeader.d_model == 0 || mHeader.d_model > kMaxDModel ||
        mHeader.ffn_dim == 0 || mHeader.ffn_dim > kMaxFfnDim ||
        mHeader.n_heads == 0 || mHeader.n_heads > kMaxHeads ||
        mHeader.n_kv_heads == 0 || mHeader.n_kv_heads > mHeader.n_heads ||
        mHeader.head_dim == 0 || mHeader.head_dim > kMaxHeadDim ||
        mHeader.max_ctx == 0 || mHeader.max_ctx > kMaxCtx ||
        mHeader.n_tensors == 0 || mHeader.n_tensors > kMaxTensors) {
        return false;
    }
    if (!std::isfinite(mHeader.rope_theta) || mHeader.rope_theta <= 0.0f ||
        !std::isfinite(mHeader.rms_norm_eps) || mHeader.rms_norm_eps <= 0.0f) {
        return false;
    }
    if ((mHeader.d_model % kQuantGroup) != 0 || (mHeader.ffn_dim % kQuantGroup) != 0) return false;
    if (static_cast<uint64_t>(mHeader.n_heads) * static_cast<uint64_t>(mHeader.head_dim) !=
        static_cast<uint64_t>(mHeader.d_model)) {
        return false;
    }
    if ((mHeader.n_heads % mHeader.n_kv_heads) != 0) return false;
    if ((mHeader.head_dim % 2) != 0) return false;
    const uint64_t kvDim64 = static_cast<uint64_t>(mHeader.n_kv_heads) * static_cast<uint64_t>(mHeader.head_dim);
    if (kvDim64 == 0 || kvDim64 > mHeader.d_model || (kvDim64 % 4) != 0) return false;

    // Validate special token IDs against vocab_size (-1 permitted only for optional tokens).
    const int64_t vSigned = static_cast<int64_t>(mHeader.vocab_size);
    auto validOptTok = [vSigned](int32_t id) { return id == -1 || (id >= 0 && static_cast<int64_t>(id) < vSigned); };
    if (mHeader.unk_id < 0 || static_cast<int64_t>(mHeader.unk_id) >= vSigned) return false;
    if (!validOptTok(mHeader.bos_id) || !validOptTok(mHeader.eos_id) || !validOptTok(mHeader.tok_t_id) ||
        !validOptTok(mHeader.tok_s_id) || !validOptTok(mHeader.tok_e_id) || !validOptTok(mHeader.tok_b_id)) {
        return false;
    }
    if (hasBoundaryHead() && mHeader.tok_b_id < 0) return false;

    if (mHeader.vocab_offset > size || mHeader.vocab_bytes > size - mHeader.vocab_offset) return false;
    if (!mTokenizer.init(mHeader, base + mHeader.vocab_offset, static_cast<size_t>(mHeader.vocab_bytes))) {
        return false;
    }

    const uint64_t tableBytes64 = static_cast<uint64_t>(mHeader.n_tensors) * sizeof(SblmTensorDesc);
    if (mHeader.tensors_offset > size || tableBytes64 > size - mHeader.tensors_offset) return false;

    std::unordered_map<std::string, SblmTensorDesc> tensors;
    tensors.reserve(static_cast<size_t>(mHeader.n_tensors) * 2);
    const auto *descs = reinterpret_cast<const SblmTensorDesc *>(base + mHeader.tensors_offset);
    for (uint32_t i = 0; i < mHeader.n_tensors; ++i) {
        SblmTensorDesc d{};
        std::memcpy(&d, descs + i, sizeof(SblmTensorDesc));
        d.name[31] = '\0';
        if (d.offset > size || d.n_bytes > size - d.offset) return false;
        tensors.emplace(std::string(d.name), d);
    }

    auto findTensor = [&](const std::string &name, Dtype wantDtype, uint32_t wantD0, uint32_t wantD1,
                          uint64_t wantBytes) -> const uint8_t * {
        const auto it = tensors.find(name);
        if (it == tensors.end()) return nullptr;
        const auto &d = it->second;
        if (static_cast<Dtype>(d.dtype) != wantDtype) return nullptr;
        if (d.dims[0] != wantD0 || d.dims[1] != wantD1) return nullptr;
        if (d.n_bytes != wantBytes) return nullptr;
        const uint8_t *ptr = base + d.offset;
        // Enforce 4-byte alignment for directly mapped float* tensors (including APK slice base offset).
        if (wantDtype == Dtype::F32 && (reinterpret_cast<uintptr_t>(ptr) % alignof(float)) != 0) {
            return nullptr;
        }
        return ptr;
    };

    const uint32_t V = mHeader.vocab_size;
    const uint32_t D = mHeader.d_model;
    const uint32_t F = mHeader.ffn_dim;
    const uint32_t KVD = static_cast<uint32_t>(kvDim64);
    const uint32_t HD = mHeader.head_dim;

    auto f32Bytes = [](uint64_t elems) -> uint64_t { return elems * 4ULL; };
    auto q8Bytes = [](uint64_t r, uint64_t c) -> uint64_t {
        return r * (c / kQuantGroup) * sizeof(BlockQ8_0);
    };
    auto q4Bytes = [](uint64_t r, uint64_t c) -> uint64_t {
        return r * (c / kQuantGroup) * sizeof(BlockQ4_0);
    };
    auto q4_4x8Bytes = [](uint64_t r, uint64_t c) -> uint64_t {
        return (r / 4ULL) * (c / kQuantGroup) * sizeof(BlockQ4_0_4x8);
    };

    mTokEmb = reinterpret_cast<const BlockQ8_0 *>(findTensor("tok_emb", Dtype::Q8_0, V, D, q8Bytes(V, D)));
    mFinalNorm = reinterpret_cast<const float *>(findTensor("final_norm", Dtype::F32, D, 1, f32Bytes(D)));
    if (!mTokEmb || !mFinalNorm) return false;

    if (hasNgram()) {
        const uint32_t B = mHeader.ngram_buckets;
        const uint32_t ND = mHeader.ngram_dim;
        if (B == 0 || B > kMaxNgramBuckets || (B & (B - 1)) != 0 ||
            ND == 0 || ND > kMaxNgramDim || (ND % kQuantGroup) != 0) {
            return false;
        }
        if (ngramIsQ4()) {
            mNgramTableQ4 = reinterpret_cast<const BlockQ4_0 *>(
                findTensor("ngram.table", Dtype::Q4_0, B, ND, q4Bytes(B, ND)));
            if (!mNgramTableQ4) return false;
        } else {
            mNgramTableQ8 = reinterpret_cast<const BlockQ8_0 *>(
                findTensor("ngram.table", Dtype::Q8_0, B, ND, q8Bytes(B, ND)));
            if (!mNgramTableQ8) return false;
        }
        mNgramProj = reinterpret_cast<const float *>(
            findTensor("ngram.proj", Dtype::F32, D, 3 * ND, f32Bytes(static_cast<uint64_t>(D) * 3ULL * ND)));
        mNgramNorm = reinterpret_cast<const float *>(
            findTensor("ngram.norm", Dtype::F32, D, 1, f32Bytes(D)));
        const float *gatePtr = reinterpret_cast<const float *>(
            findTensor("ngram.gate", Dtype::F32, 1, 1, 4ULL));
        if (!mNgramProj || !mNgramNorm || !gatePtr) return false;
        mNgramGate = *gatePtr;
    }

    mLayers.resize(mHeader.n_layers);
    for (uint32_t l = 0; l < mHeader.n_layers; ++l) {
        const std::string p = "blk." + std::to_string(l) + ".";
        auto &lw = mLayers[l];
        if (hasCanonConv()) {
            if (mHeader.conv_kernel != 4) return false;
            lw.canon = reinterpret_cast<const float *>(
                findTensor(p + "canon", Dtype::F32, mHeader.conv_kernel, D,
                           f32Bytes(static_cast<uint64_t>(mHeader.conv_kernel) * D)));
            if (!lw.canon) return false;
        }
        lw.norm1 = reinterpret_cast<const float *>(findTensor(p + "norm1", Dtype::F32, D, 1, f32Bytes(D)));
        lw.wq = reinterpret_cast<const BlockQ4_0_4x8 *>(findTensor(p + "wq", Dtype::Q4_0_4x8, D, D, q4_4x8Bytes(D, D)));
        lw.wk = reinterpret_cast<const BlockQ4_0_4x8 *>(findTensor(p + "wk", Dtype::Q4_0_4x8, KVD, D, q4_4x8Bytes(KVD, D)));
        lw.wv = reinterpret_cast<const BlockQ4_0_4x8 *>(findTensor(p + "wv", Dtype::Q4_0_4x8, KVD, D, q4_4x8Bytes(KVD, D)));
        lw.wo = reinterpret_cast<const BlockQ4_0_4x8 *>(findTensor(p + "wo", Dtype::Q4_0_4x8, D, D, q4_4x8Bytes(D, D)));
        if (hasQkNorm()) {
            lw.qNorm = reinterpret_cast<const float *>(findTensor(p + "q_norm", Dtype::F32, HD, 1, f32Bytes(HD)));
            lw.kNorm = reinterpret_cast<const float *>(findTensor(p + "k_norm", Dtype::F32, HD, 1, f32Bytes(HD)));
            if (!lw.qNorm || !lw.kNorm) return false;
        }
        lw.norm2 = reinterpret_cast<const float *>(findTensor(p + "norm2", Dtype::F32, D, 1, f32Bytes(D)));
        lw.wGate = reinterpret_cast<const BlockQ4_0_4x8 *>(findTensor(p + "w_gate", Dtype::Q4_0_4x8, F, D, q4_4x8Bytes(F, D)));
        lw.wUp = reinterpret_cast<const BlockQ4_0_4x8 *>(findTensor(p + "w_up", Dtype::Q4_0_4x8, F, D, q4_4x8Bytes(F, D)));
        lw.wDown = reinterpret_cast<const BlockQ4_0_4x8 *>(findTensor(p + "w_down", Dtype::Q4_0_4x8, D, F, q4_4x8Bytes(D, F)));
        if (!lw.norm1 || !lw.wq || !lw.wk || !lw.wv || !lw.wo || !lw.norm2 || !lw.wGate || !lw.wUp || !lw.wDown) {
            return false;
        }
    }

    // Precompute interleaved RoPE cos/sin tables: [max_ctx, head_dim / 2]
    const uint32_t halfHd = HD / 2;
    mRopeCos.resize(static_cast<size_t>(mHeader.max_ctx) * halfHd);
    mRopeSin.resize(static_cast<size_t>(mHeader.max_ctx) * halfHd);
    std::vector<double> invFreq(halfHd);
    for (uint32_t i = 0; i < halfHd; ++i) {
        invFreq[i] = 1.0 / std::pow(static_cast<double>(mHeader.rope_theta),
                                    static_cast<double>(2 * i) / static_cast<double>(HD));
    }
    for (uint32_t pos = 0; pos < mHeader.max_ctx; ++pos) {
        float *cRow = mRopeCos.data() + static_cast<size_t>(pos) * halfHd;
        float *sRow = mRopeSin.data() + static_cast<size_t>(pos) * halfHd;
        for (uint32_t i = 0; i < halfHd; ++i) {
            const double angle = static_cast<double>(pos) * invFreq[i];
            cRow[i] = static_cast<float>(std::cos(angle));
            sRow[i] = static_cast<float>(std::sin(angle));
        }
    }

    mValid = true;
    return true;
}

// ============================================================================
// LazyArena (demand-paged anonymous mmap on POSIX, zero eager RSS/PSS faults)
// ============================================================================
template <typename T>
Session::LazyArena<T>::~LazyArena() {
    release();
}

template <typename T>
void Session::LazyArena<T>::allocate(size_t count) {
    release();
    if (count == 0) return;
    mCount = count;
#ifdef _WIN32
    mVec.resize(count);
    mData = mVec.data();
#else
    const size_t bytes = count * sizeof(T);
    void *p = ::mmap(nullptr, bytes, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p != MAP_FAILED) {
        mMapBase = p;
        mMapBytes = bytes;
        mData = static_cast<T *>(p);
    } else {
        mVec.resize(count);
        mData = mVec.data();
    }
#endif
}

template <typename T>
void Session::LazyArena<T>::release() {
#ifndef _WIN32
    if (mMapBase) {
        ::munmap(mMapBase, mMapBytes);
        mMapBase = nullptr;
        mMapBytes = 0;
    }
#endif
    mVec.clear();
    mVec.shrink_to_fit();
    mData = nullptr;
    mCount = 0;
}

template <typename T>
void Session::LazyArena<T>::resetPages() {
#ifndef _WIN32
    if (mMapBase && mMapBytes > 0) {
        ::madvise(mMapBase, mMapBytes, MADV_DONTNEED);
    }
#endif
}

template <typename T>
void Session::LazyArena<T>::discardRange(size_t byteOffset, size_t byteLen) {
#ifndef _WIN32
    if (!mMapBase || byteLen == 0) return;
    static const size_t kPage = [] {
        const long p = ::sysconf(_SC_PAGESIZE);
        return p > 0 ? static_cast<size_t>(p) : size_t(4096);
    }();
    const size_t start = (byteOffset + kPage - 1) & ~(kPage - 1);
    const size_t end = std::min(byteOffset + byteLen, mMapBytes) & ~(kPage - 1);
    if (end > start) {
        ::madvise(static_cast<uint8_t *>(mMapBase) + start, end - start, MADV_DONTNEED);
    }
#else
    (void)byteOffset;
    (void)byteLen;
#endif
}

template class Session::LazyArena<uint16_t>;
template class Session::LazyArena<float>;

// ============================================================================
// Session (parent[cell] KV-tree arena + batched tree forward)
// ============================================================================
Session::Session(const Model &model, int threads, bool polling, int maxCells, const KernelOps *kernels)
    : mModel(model),
      mKernels(kernels ? *kernels : detectKernels()),
      mPool(threads, polling),
      mMaxCells(std::max(1, maxCells)) {
    const auto &h = mModel.header();
    const size_t kvDim = static_cast<size_t>(h.n_kv_heads) * h.head_dim;
    mCells.resize(static_cast<size_t>(mMaxCells));
    const size_t nWords = (static_cast<size_t>(mMaxCells) + 63) / 64;
    mFreeBits.assign(nWords, ~uint64_t(0));
    const int rem = mMaxCells & 63;
    if (rem != 0) mFreeBits.back() = (uint64_t(1) << rem) - 1;

    mKCache.allocate(static_cast<size_t>(h.n_layers) * static_cast<size_t>(mMaxCells) * kvDim);
    mVCache.allocate(static_cast<size_t>(h.n_layers) * static_cast<size_t>(mMaxCells) * kvDim);
    if (mModel.hasCanonConv()) {
        mCanonCache.allocate(static_cast<size_t>(h.n_layers) * static_cast<size_t>(mMaxCells) * h.d_model);
        mCanonScale.allocate(static_cast<size_t>(h.n_layers) * static_cast<size_t>(mMaxCells));
    }
    if (mModel.hasNgram()) {
        mNgramCat.resize(3u * h.ngram_dim);
        mNgramProjBuf.resize(h.d_model);
        mNgramNormBuf.resize(h.d_model);
    }
}

int32_t Session::allocCell(int32_t token, int32_t parent) {
    if (mUsedCells >= mMaxCells) return -1;
    int32_t pos = 0;
    uint64_t parentGen = 0;
    if (parent >= 0) {
        if (parent >= mMaxCells || !mCells[static_cast<size_t>(parent)].alive) return -1;
        pos = mCells[static_cast<size_t>(parent)].pos + 1;
        parentGen = mCells[static_cast<size_t>(parent)].gen;
    }
    if (pos >= static_cast<int32_t>(mModel.header().max_ctx)) return -1;

    // Always allocate the lowest free cell index so active cells stay tightly packed in low
    // indices and high-index arena pages remain untouched (zero RSS/PSS).
    for (size_t w = 0; w < mFreeBits.size(); ++w) {
        if (mFreeBits[w] != 0) {
            const int bit = std::countr_zero(mFreeBits[w]);
            const int idx = static_cast<int>(w * 64 + static_cast<size_t>(bit));
            if (idx >= mMaxCells) return -1;
            mFreeBits[w] &= ~(uint64_t(1) << bit);
            mCells[static_cast<size_t>(idx)] = {token, parent, pos, true, mNextGen++, parentGen};
            ++mUsedCells;
            return idx;
        }
    }
    return -1;
}

void Session::freeCell(int32_t cell) {
    if (cell >= 0 && cell < mMaxCells && mCells[static_cast<size_t>(cell)].alive) {
        mCells[static_cast<size_t>(cell)].alive = false;
        mFreeBits[static_cast<size_t>(cell) >> 6] |= (uint64_t(1) << (cell & 63));
        --mUsedCells;
    }
}

void Session::freeCells(const std::vector<int32_t> &cells) {
    for (int32_t c : cells) freeCell(c);
}

void Session::reset() {
    for (auto &c : mCells) c = {};
    std::fill(mFreeBits.begin(), mFreeBits.end(), ~uint64_t(0));
    const int rem = mMaxCells & 63;
    if (rem != 0 && !mFreeBits.empty()) mFreeBits.back() = (uint64_t(1) << rem) - 1;
    mUsedCells = 0;
    mKCache.resetPages();
    mVCache.resetPages();
    mCanonCache.resetPages();
    mCanonScale.resetPages();
}

void Session::trim() {
    if (mUsedCells == 0) {
        mKCache.resetPages();
        mVCache.resetPages();
        mCanonCache.resetPages();
        mCanonScale.resetPages();
    } else {
        int highestAlive = -1;
        for (int i = mMaxCells - 1; i >= 0; --i) {
            if (mCells[static_cast<size_t>(i)].alive) {
                highestAlive = i;
                break;
            }
        }
        const int tailStart = highestAlive + 1;
        if (tailStart < mMaxCells) {
            const auto &h = mModel.header();
            const size_t kvDim = static_cast<size_t>(h.n_kv_heads) * h.head_dim;
            const size_t kvStrideBytes = static_cast<size_t>(mMaxCells) * kvDim * sizeof(uint16_t);
            const size_t kvUsedBytes = static_cast<size_t>(tailStart) * kvDim * sizeof(uint16_t);
            const size_t kvTailBytes = kvStrideBytes - kvUsedBytes;
            const size_t canonStrideBytes = static_cast<size_t>(mMaxCells) * h.d_model * sizeof(uint16_t);
            const size_t canonUsedBytes = static_cast<size_t>(tailStart) * h.d_model * sizeof(uint16_t);
            const size_t canonTailBytes = canonStrideBytes - canonUsedBytes;
            for (uint32_t l = 0; l < h.n_layers; ++l) {
                mKCache.discardRange(static_cast<size_t>(l) * kvStrideBytes + kvUsedBytes, kvTailBytes);
                mVCache.discardRange(static_cast<size_t>(l) * kvStrideBytes + kvUsedBytes, kvTailBytes);
                if (mModel.hasCanonConv()) {
                    mCanonCache.discardRange(static_cast<size_t>(l) * canonStrideBytes + canonUsedBytes, canonTailBytes);
                }
            }
        }
    }
    auto releaseBuf = [](auto &v) {
        v.clear();
        v.shrink_to_fit();
    };
    releaseBuf(mChainBuf);
    releaseBuf(mChainOff);
    releaseBuf(mChainLen);
    releaseBuf(mX);
    releaseBuf(mNormBuf);
    releaseBuf(mActQ8);
    releaseBuf(mQ);
    releaseBuf(mK);
    releaseBuf(mV);
    releaseBuf(mAttnOut);
    releaseBuf(mAttnScores);
    releaseBuf(mGate);
    releaseBuf(mUp);
    releaseBuf(mTmp);
}

void Session::computeNgram(int32_t cellId, float *dst) {
    const auto &h = mModel.header();
    const int32_t bos = h.bos_id;
    const uint64_t mask = static_cast<uint64_t>(h.ngram_buckets - 1);
    const int nd = static_cast<int>(h.ngram_dim);
    const int nb = nd / kQuantGroup;
    const int d = static_cast<int>(h.d_model);

    const Cell &c0 = mCells[static_cast<size_t>(cellId)];
    const int32_t x0 = c0.token;
    const int32_t p1 = c0.parent;
    const int32_t x1 = (p1 >= 0) ? mCells[static_cast<size_t>(p1)].token : bos;
    const int32_t p2 = (p1 >= 0) ? mCells[static_cast<size_t>(p1)].parent : -1;
    const int32_t x2 = (p2 >= 0) ? mCells[static_cast<size_t>(p2)].token : bos;
    const int32_t p3 = (p2 >= 0) ? mCells[static_cast<size_t>(p2)].parent : -1;
    const int32_t x3 = (p3 >= 0) ? mCells[static_cast<size_t>(p3)].token : bos;

    const bool m2 = (x0 != bos) && (x1 != bos);
    const bool m3 = m2 && (x2 != bos);
    const bool m4 = m3 && (x3 != bos);

    const uint64_t u0 = static_cast<uint64_t>(x0);
    const uint64_t u1 = static_cast<uint64_t>(x1);
    const uint64_t u2 = static_cast<uint64_t>(x2);
    const uint64_t u3 = static_cast<uint64_t>(x3);

    const uint64_t h2 = ((u1 * kNgramP1) ^ (u0 * kNgramP2) ^ 0x11111ULL) & mask;
    const uint64_t h3 = ((u2 * kNgramP1) ^ (u1 * kNgramP2) ^ (u0 * kNgramP3) ^ 0x22222ULL) & mask;
    const uint64_t h4 = ((u3 * kNgramP1) ^ (u2 * kNgramP2) ^ (u1 * kNgramP3) ^ (u0 * kNgramP4) ^ 0x33333ULL) & mask;

    auto lookupRow = [&](bool active, uint64_t bucket, float *out) {
        if (!active) {
            std::memset(out, 0, static_cast<size_t>(nd) * sizeof(float));
            return;
        }
        if (mModel.ngramIsQ4()) {
            mKernels.dequantQ4_0Row(mModel.ngramTableQ4() + bucket * static_cast<size_t>(nb), out, nb);
        } else {
            mKernels.dequantQ8_0Row(mModel.ngramTableQ8() + bucket * static_cast<size_t>(nb), out, nb);
        }
    };

    lookupRow(m2, h2, mNgramCat.data() + 0 * nd);
    lookupRow(m3, h3, mNgramCat.data() + 1 * nd);
    lookupRow(m4, h4, mNgramCat.data() + 2 * nd);

    // Dense projection: [d_model, 3*ngram_dim] F32 (SIMD-accelerated)
    mKernels.matvecF32(mModel.ngramProj(), mNgramCat.data(), mNgramProjBuf.data(), d, 3 * nd);
    mKernels.rmsNorm(mNgramProjBuf.data(), mModel.ngramNorm(), mNgramNormBuf.data(), d, h.rms_norm_eps);
    const float gate = mModel.ngramGate();
    for (int r = 0; r < d; ++r) {
        dst[r] += gate * mNgramNormBuf[static_cast<size_t>(r)];
    }
}

void Session::applyRope(float *vec, int nHeads, int headDim, int pos) const {
    const float *cosRow = mModel.ropeCos(pos);
    const float *sinRow = mModel.ropeSin(pos);
    const int half = headDim / 2;
    for (int h = 0; h < nHeads; ++h) {
        float *vh = vec + static_cast<size_t>(h) * headDim;
        for (int i = 0; i < half; ++i) {
            const float x0 = vh[2 * i];
            const float x1 = vh[2 * i + 1];
            const float c = cosRow[i];
            const float s = sinRow[i];
            vh[2 * i] = x0 * c - x1 * s;
            vh[2 * i + 1] = x0 * s + x1 * c;
        }
    }
}

int Session::evalBatch(const BatchItem *items, int count, std::vector<float> &logitsOut) {
    if (count <= 0) {
        logitsOut.clear();
        return 0;
    }
    const auto &h = mModel.header();
    const int D = static_cast<int>(h.d_model);
    const int F = static_cast<int>(h.ffn_dim);
    const int nH = static_cast<int>(h.n_heads);
    const int nKv = static_cast<int>(h.n_kv_heads);
    const int hDim = static_cast<int>(h.head_dim);
    const int kvDim = nKv * hDim;
    const int kvGroup = nH / nKv;
    const int V = static_cast<int>(h.vocab_size);
    const int nbD = D / kQuantGroup;
    const int nbF = F / kQuantGroup;
    const float eps = h.rms_norm_eps;
    const float invSqrtHd = 1.0f / std::sqrt(static_cast<float>(hDim));

    // Validate cells and collect ancestor chains into flat reusable scratch buffers (zero per-call heap allocs),
    // verifying every ancestor is alive with strictly decreasing pos == child.pos - 1.
    const size_t M = static_cast<size_t>(count);
    mChainBuf.clear();
    mChainOff.resize(M);
    mChainLen.resize(M);
    size_t maxChainLen = 0;
    for (int m = 0; m < count; ++m) {
        const int32_t c = items[m].cell;
        if (c < 0 || c >= mMaxCells || !mCells[static_cast<size_t>(c)].alive) return -1;
        const int32_t tok = mCells[static_cast<size_t>(c)].token;
        if (tok < 0 || tok >= V) return -1;

        int32_t cur = c;
        int32_t expectedPos = mCells[static_cast<size_t>(cur)].pos;
        uint64_t expectedGen = mCells[static_cast<size_t>(cur)].gen;
        if (expectedPos < 0 || expectedPos >= static_cast<int32_t>(h.max_ctx)) return -1;
        const size_t startOff = mChainBuf.size();
        mChainOff[static_cast<size_t>(m)] = startOff;
        while (cur >= 0) {
            if (cur >= mMaxCells) return -1;
            const Cell &cc = mCells[static_cast<size_t>(cur)];
            if (!cc.alive || cc.pos != expectedPos || cc.gen != expectedGen) return -1;
            mChainBuf.push_back(cur);
            expectedGen = cc.parentGen;
            cur = cc.parent;
            --expectedPos;
        }
        if (expectedPos != -1) return -1;
        const size_t len = mChainBuf.size() - startOff;
        mChainLen[static_cast<size_t>(m)] = static_cast<int>(len);
        maxChainLen = std::max(maxChainLen, len);
    }

    // Ensure scratch buffers fit `count` tokens
    const size_t maxNb = static_cast<size_t>(std::max(nbD, nbF));
    if (mX.size() < M * D) mX.resize(M * D);
    if (mNormBuf.size() < M * std::max(D, F)) mNormBuf.resize(M * std::max(D, F));
    if (mActQ8.size() < M * maxNb) mActQ8.resize(M * maxNb);
    if (mQ.size() < M * D) mQ.resize(M * D);
    if (mK.size() < M * kvDim) mK.resize(M * kvDim);
    if (mV.size() < M * kvDim) mV.resize(M * kvDim);
    if (mAttnOut.size() < M * D) mAttnOut.resize(M * D);
    const size_t totalHeadsSz = M * static_cast<size_t>(nH);
    if (mAttnScores.size() < totalHeadsSz * maxChainLen) mAttnScores.resize(totalHeadsSz * maxChainLen);
    if (mGate.size() < M * F) mGate.resize(M * F);
    if (mUp.size() < M * F) mUp.resize(M * F);
    if (mTmp.size() < M * D) mTmp.resize(M * D);

    // 1. Token embeddings (Q8_0) + optional N-gram hash memory
    for (int m = 0; m < count; ++m) {
        const int32_t c = items[m].cell;
        const int32_t tok = mCells[static_cast<size_t>(c)].token;
        float *xm = mX.data() + static_cast<size_t>(m) * D;
        mKernels.dequantQ8_0Row(mModel.tokEmb() + static_cast<size_t>(tok) * nbD, xm, nbD);
        if (mModel.hasNgram()) {
            computeNgram(c, xm);
        }
    }

    // Keep worker threads in lock-free spin mode for the duration of this forward pass;
    // on exit, workers return to zero-CPU idle sleep (when polling == false).
    ThreadPool::ScopedBatch batchGuard(mPool);

    auto runQ4 = [&](const BlockQ4_0_4x8 *w, const ActQ8 *x, float *y, int outRows, int nb) {
        const int nGroups = outRows / 4;
        mPool.parallelFor(nGroups, 8, [&](int g0, int g1) {
            mKernels.gemmQ4_0_4x8(w, x, y, g0, g1, outRows, nb, count);
        });
    };

    // 2. Transformer blocks
    const bool useConv = mModel.hasCanonConv();
    const bool useQkNorm = mModel.hasQkNorm();
    const size_t kvLayerStride = static_cast<size_t>(mMaxCells) * kvDim;
    const size_t canonLayerStride = static_cast<size_t>(mMaxCells) * D;

    for (uint32_t l = 0; l < h.n_layers; ++l) {
        const LayerWeights &lw = mModel.layer(static_cast<int>(l));

        // 2a. Optional Canon depthwise causal Conv1d(k=4): x = x + conv(x)
        if (useConv) {
            uint16_t *layerCanon = mCanonCache.data() + static_cast<size_t>(l) * canonLayerStride;
            float *layerScale = mCanonScale.data() + static_cast<size_t>(l) * static_cast<size_t>(mMaxCells);
            for (int m = 0; m < count; ++m) {
                const float *xm = mX.data() + static_cast<size_t>(m) * D;
                const size_t cellIdx = static_cast<size_t>(items[m].cell);
                uint16_t *dst = layerCanon + cellIdx * D;
                layerScale[cellIdx] = mKernels.f32ToScaledFp16(xm, dst, D);
            }
            const float *w0 = lw.canon + 0 * D;  // t-3
            const float *w1 = lw.canon + 1 * D;  // t-2
            const float *w2 = lw.canon + 2 * D;  // t-1
            const float *w3 = lw.canon + 3 * D;  // t
            for (int m = 0; m < count; ++m) {
                const int32_t c = items[m].cell;
                const int32_t p1 = mCells[static_cast<size_t>(c)].parent;
                const int32_t p2 = (p1 >= 0) ? mCells[static_cast<size_t>(p1)].parent : -1;
                const int32_t p3 = (p2 >= 0) ? mCells[static_cast<size_t>(p2)].parent : -1;

                float *xm = mX.data() + static_cast<size_t>(m) * D;
                const uint16_t *x1 = (p1 >= 0) ? (layerCanon + static_cast<size_t>(p1) * D) : nullptr;
                const float s1 = (p1 >= 0) ? layerScale[static_cast<size_t>(p1)] : 1.0f;
                const uint16_t *x2 = (p2 >= 0) ? (layerCanon + static_cast<size_t>(p2) * D) : nullptr;
                const float s2 = (p2 >= 0) ? layerScale[static_cast<size_t>(p2)] : 1.0f;
                const uint16_t *x3 = (p3 >= 0) ? (layerCanon + static_cast<size_t>(p3) * D) : nullptr;
                const float s3 = (p3 >= 0) ? layerScale[static_cast<size_t>(p3)] : 1.0f;

                mKernels.canonConvAdd(xm, x1, s1, x2, s2, x3, s3, w0, w1, w2, w3, D);
            }
        }

        // 2b. Pre-attention RMSNorm + quantize activations once for Q/K/V
        for (int m = 0; m < count; ++m) {
            const float *xm = mX.data() + static_cast<size_t>(m) * D;
            float *nm = mNormBuf.data() + static_cast<size_t>(m) * D;
            mKernels.rmsNorm(xm, lw.norm1, nm, D, eps);
            mKernels.quantizeRowQ8(nm, mActQ8.data() + static_cast<size_t>(m) * nbD, D);
        }

        // Fused single-barrier dispatch across Q, K, and V projections
        {
            const int gQ = D / 4;
            const int gK = kvDim / 4;
            const int totalG = gQ + 2 * gK;
            mPool.parallelFor(totalG, 8, [&](int b0, int b1) {
                if (b0 < gQ) {
                    mKernels.gemmQ4_0_4x8(lw.wq, mActQ8.data(), mQ.data(), b0, std::min(b1, gQ), D, nbD, count);
                }
                if (b1 > gQ && b0 < gQ + gK) {
                    mKernels.gemmQ4_0_4x8(lw.wk, mActQ8.data(), mK.data(), std::max(b0, gQ) - gQ,
                                         std::min(b1, gQ + gK) - gQ, kvDim, nbD, count);
                }
                if (b1 > gQ + gK) {
                    mKernels.gemmQ4_0_4x8(lw.wv, mActQ8.data(), mV.data(), std::max(b0, gQ + gK) - (gQ + gK),
                                         b1 - (gQ + gK), kvDim, nbD, count);
                }
            });
        }

        // 2c. QK-Norm + Interleaved RoPE + store K/V into FP16 arena
        uint16_t *layerK = mKCache.data() + static_cast<size_t>(l) * kvLayerStride;
        uint16_t *layerV = mVCache.data() + static_cast<size_t>(l) * kvLayerStride;
        for (int m = 0; m < count; ++m) {
            const int32_t c = items[m].cell;
            const int pos = mCells[static_cast<size_t>(c)].pos;
            float *qm = mQ.data() + static_cast<size_t>(m) * D;
            float *km = mK.data() + static_cast<size_t>(m) * kvDim;
            const float *vm = mV.data() + static_cast<size_t>(m) * kvDim;

            if (useQkNorm) {
                for (int hi = 0; hi < nH; ++hi) {
                    float *qh = qm + static_cast<size_t>(hi) * hDim;
                    mKernels.rmsNorm(qh, lw.qNorm, qh, hDim, eps);
                }
                for (int hi = 0; hi < nKv; ++hi) {
                    float *kh = km + static_cast<size_t>(hi) * hDim;
                    mKernels.rmsNorm(kh, lw.kNorm, kh, hDim, eps);
                }
            }
            applyRope(qm, nH, hDim, pos);
            applyRope(km, nKv, hDim, pos);

            mKernels.f32ToFp16(km, layerK + static_cast<size_t>(c) * kvDim, kvDim);
            mKernels.f32ToFp16(vm, layerV + static_cast<size_t>(c) * kvDim, kvDim);
        }

        // 2d. Exact ancestor-chain causal GQA attention (parallel over M * nH; hoisted score scratch)
        const int totalHeads = count * nH;
        mPool.parallelFor(totalHeads, 4, [&](int idx0, int idx1) {
            for (int idx = idx0; idx < idx1; ++idx) {
                const int m = idx / nH;
                const int hi = idx % nH;
                const int kvh = hi / kvGroup;
                const int32_t *ch = mChainBuf.data() + mChainOff[static_cast<size_t>(m)];
                const int len = mChainLen[static_cast<size_t>(m)];
                float *scores = mAttnScores.data() + static_cast<size_t>(idx) * maxChainLen;

                const float *qh = mQ.data() + static_cast<size_t>(m) * D + static_cast<size_t>(hi) * hDim;
                float maxScore = -INFINITY;
                for (int t = 0; t < len; ++t) {
                    const uint16_t *kh = layerK + static_cast<size_t>(ch[t]) * kvDim +
                                         static_cast<size_t>(kvh) * hDim;
                    const float sc = mKernels.dotF32F16(qh, kh, hDim) * invSqrtHd;
                    scores[t] = sc;
                    if (sc > maxScore) maxScore = sc;
                }
                float sumExp = 0.0f;
                for (int t = 0; t < len; ++t) {
                    const float w = std::exp(scores[t] - maxScore);
                    scores[t] = w;
                    sumExp += w;
                }
                const float invSum = 1.0f / sumExp;
                float *oh = mAttnOut.data() + static_cast<size_t>(m) * D + static_cast<size_t>(hi) * hDim;
                std::memset(oh, 0, static_cast<size_t>(hDim) * sizeof(float));
                for (int t = 0; t < len; ++t) {
                    const float prob = scores[t] * invSum;
                    const uint16_t *vh = layerV + static_cast<size_t>(ch[t]) * kvDim +
                                         static_cast<size_t>(kvh) * hDim;
                    mKernels.axpyF32F16(oh, vh, prob, hDim);
                }
            }
        });

        // 2e. Output projection + residual
        for (int m = 0; m < count; ++m) {
            mKernels.quantizeRowQ8(mAttnOut.data() + static_cast<size_t>(m) * D,
                                   mActQ8.data() + static_cast<size_t>(m) * nbD, D);
        }
        runQ4(lw.wo, mActQ8.data(), mTmp.data(), D, nbD);
        for (size_t i = 0; i < M * D; ++i) {
            mX[i] += mTmp[i];
        }

        // 2f. Pre-FFN RMSNorm + SwiGLU + residual
        for (int m = 0; m < count; ++m) {
            const float *xm = mX.data() + static_cast<size_t>(m) * D;
            float *nm = mNormBuf.data() + static_cast<size_t>(m) * D;
            mKernels.rmsNorm(xm, lw.norm2, nm, D, eps);
            mKernels.quantizeRowQ8(nm, mActQ8.data() + static_cast<size_t>(m) * nbD, D);
        }
        // Fused single-barrier dispatch across gate_proj and up_proj
        {
            const int gF = F / 4;
            mPool.parallelFor(2 * gF, 8, [&](int b0, int b1) {
                if (b0 < gF) {
                    mKernels.gemmQ4_0_4x8(lw.wGate, mActQ8.data(), mGate.data(), b0, std::min(b1, gF), F, nbD, count);
                }
                if (b1 > gF) {
                    mKernels.gemmQ4_0_4x8(lw.wUp, mActQ8.data(), mUp.data(), std::max(b0, gF) - gF, b1 - gF, F, nbD,
                                         count);
                }
            });
        }

        for (int m = 0; m < count; ++m) {
            const float *gm = mGate.data() + static_cast<size_t>(m) * F;
            const float *um = mUp.data() + static_cast<size_t>(m) * F;
            float *act = mNormBuf.data() + static_cast<size_t>(m) * F;
            for (int i = 0; i < F; ++i) {
                act[i] = silu(gm[i]) * um[i];
            }
            mKernels.quantizeRowQ8(act, mActQ8.data() + static_cast<size_t>(m) * nbF, F);
        }
        runQ4(lw.wDown, mActQ8.data(), mTmp.data(), D, nbF);
        for (size_t i = 0; i < M * D; ++i) {
            mX[i] += mTmp[i];
        }
    }

    // 3. Final RMSNorm + tied LM head (ONLY for items requesting logits!)
    int nLogits = 0;
    for (int m = 0; m < count; ++m) {
        if (!items[m].needLogits) continue;
        const float *xm = mX.data() + static_cast<size_t>(m) * D;
        float *nm = mNormBuf.data() + static_cast<size_t>(nLogits) * D;
        mKernels.rmsNorm(xm, mModel.finalNorm(), nm, D, eps);
        mKernels.quantizeRowQ8(nm, mActQ8.data() + static_cast<size_t>(nLogits) * nbD, D);
        ++nLogits;
    }

    logitsOut.resize(static_cast<size_t>(nLogits) * V);
    if (nLogits > 0) {
        mPool.parallelFor(V, 64, [&](int r0, int r1) {
            mKernels.gemmQ8_0(mModel.tokEmb(), mActQ8.data(), logitsOut.data(), r0, r1, V, nbD, nLogits);
        });
    }
    return nLogits;
}

}  // namespace sblm
