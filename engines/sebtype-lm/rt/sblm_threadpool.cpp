// SebType zero-dependency inference runtime (sebtype-rt): persistent C++20 threadpool implementation.
// Apache-2.0, SebType.
#include "sblm_threadpool.h"

#include <algorithm>

#ifdef __ANDROID__
#include <sys/resource.h>
#endif

#if defined(__x86_64__) || defined(_M_X64)
#include <immintrin.h>
static inline void cpuRelax() { _mm_pause(); }
#elif defined(_MSC_VER) && defined(_M_ARM64)
#include <intrin.h>
static inline void cpuRelax() { __yield(); }
#elif defined(__aarch64__) || defined(_M_ARM64)
static inline void cpuRelax() { __asm__ volatile("yield" ::: "memory"); }
#else
static inline void cpuRelax() { std::this_thread::yield(); }
#endif

namespace sblm {

ThreadPool::ThreadPool(int numThreads, bool polling)
    : mNumThreads(std::max(1, numThreads)), mPolling(polling) {
    if (mNumThreads > 1) {
        mWorkers.reserve(static_cast<size_t>(mNumThreads - 1));
        for (int i = 1; i < mNumThreads; ++i) {
            mWorkers.emplace_back([this, i] { workerLoop(i); });
        }
    }
}

ThreadPool::~ThreadPool() {
    if (!mWorkers.empty()) {
        {
            std::lock_guard<std::mutex> lock(mMutex);
            mBatchActive.store(false, std::memory_order_release);
            mStop.store(true, std::memory_order_release);
            mGeneration.fetch_add(1, std::memory_order_release);
        }
        mWakeCv.notify_all();
        for (auto &t : mWorkers) {
            if (t.joinable()) t.join();
        }
    }
}

void ThreadPool::beginBatch() {
    if (mNumThreads <= 1) return;
    {
        std::lock_guard<std::mutex> lock(mMutex);
        mBatchActive.store(true, std::memory_order_release);
    }
    mWakeCv.notify_all();
}

void ThreadPool::endBatch() {
    if (mNumThreads <= 1) return;
    mBatchActive.store(false, std::memory_order_release);
}

void ThreadPool::parallelFor(int total, int minGrain, const std::function<void(int, int)> &fn) {
    if (total <= 0) return;
    if (mNumThreads <= 1 || total <= minGrain) {
        fn(0, total);
        return;
    }
    const int parts = std::min(mNumThreads, (total + minGrain - 1) / minGrain);
    if (parts <= 1) {
        fn(0, total);
        return;
    }

    // ALL mNumThreads - 1 background workers always participate in the barrier so main thread never
    // mutates mFn/mTotal/mActiveParts while any worker could still be observing the previous generation.
    const int numWorkers = mNumThreads - 1;
    const bool inBatch = mBatchActive.load(std::memory_order_relaxed);
    mFn = &fn;
    mTotal = total;
    mActiveParts = parts;
    mRemaining.store(numWorkers, std::memory_order_release);

    if (inBatch) {
        // beginBatch() already woke all workers under mMutex; dispatch lock-free unless a worker slept after spin limit.
        mGeneration.fetch_add(1, std::memory_order_seq_cst);
        if (mSleeping.load(std::memory_order_seq_cst) > 0) {
            std::lock_guard<std::mutex> lock(mMutex);
            mWakeCv.notify_all();
        }
    } else {
        {
            std::lock_guard<std::mutex> lock(mMutex);
            mGeneration.fetch_add(1, std::memory_order_seq_cst);
        }
        mWakeCv.notify_all();
    }

    // Calling thread executes partition 0.
    const int end0 = total / parts;
    fn(0, end0);

    // Wait for all workers to complete this generation (bounded spin before futex wait to avoid big.LITTLE spin stalls,
    // while keeping enough spin budget for normal partition imbalance across layers so barrier latency stays lock-free).
    constexpr int kMaxWaitSpins = 64000;
    if (inBatch || mPolling) {
        int spins = 0;
        while (mRemaining.load(std::memory_order_acquire) > 0) {
            if (++spins >= kMaxWaitSpins) {
                std::unique_lock<std::mutex> lock(mMutex);
                // exchange + seq_cst fence guarantees a full store-load barrier (dmb ish / mfence) even under
                // binary translators that lower STLR->LDAR without a store-buffer drain.
                mCallerWaiting.exchange(true, std::memory_order_seq_cst);
                std::atomic_thread_fence(std::memory_order_seq_cst);
                mDoneCv.wait(lock, [&] { return mRemaining.load(std::memory_order_seq_cst) == 0; });
                mCallerWaiting.store(false, std::memory_order_relaxed);
                break;
            }
            cpuRelax();
        }
    } else {
        if (mRemaining.load(std::memory_order_acquire) > 0) {
            std::unique_lock<std::mutex> lock(mMutex);
            mCallerWaiting.exchange(true, std::memory_order_seq_cst);
            std::atomic_thread_fence(std::memory_order_seq_cst);
            mDoneCv.wait(lock, [&] { return mRemaining.load(std::memory_order_seq_cst) == 0; });
            mCallerWaiting.store(false, std::memory_order_relaxed);
        }
    }
}

void ThreadPool::workerLoop(int workerIdx) {
#ifdef __ANDROID__
    setpriority(PRIO_PROCESS, 0, 5);
#endif
    uint64_t seenGen = 0;
    while (true) {
        uint64_t gen = mGeneration.load(std::memory_order_acquire);
        if (gen == seenGen) {
            constexpr int kMaxWorkerSpins = 64000;
            int spins = 0;
            bool sleptInBatch = false;
            while (gen == seenGen && !mStop.load(std::memory_order_acquire)) {
                const bool canSpin = (mBatchActive.load(std::memory_order_acquire) && !sleptInBatch) || mPolling;
                if (canSpin && spins < kMaxWorkerSpins) {
                    ++spins;
                    cpuRelax();
                } else {
                    std::unique_lock<std::mutex> lock(mMutex);
                    mSleeping.fetch_add(1, std::memory_order_seq_cst);
                    std::atomic_thread_fence(std::memory_order_seq_cst);
                    if (spins >= kMaxWorkerSpins && mBatchActive.load(std::memory_order_acquire)) {
                        sleptInBatch = true;
                    }
                    mWakeCv.wait(lock, [&] {
                        gen = mGeneration.load(std::memory_order_seq_cst);
                        return mStop.load(std::memory_order_acquire) ||
                               (!sleptInBatch && mBatchActive.load(std::memory_order_acquire)) ||
                               gen != seenGen;
                    });
                    mSleeping.fetch_sub(1, std::memory_order_relaxed);
                    if (mStop.load(std::memory_order_acquire)) return;
                    if (gen != seenGen) break;
                    // Woke because mBatchActive became true: reset spin budget and wait for next generation.
                    spins = 0;
                    continue;
                }
                gen = mGeneration.load(std::memory_order_acquire);
            }
        }
        if (mStop.load(std::memory_order_acquire)) return;
        seenGen = gen;

        const int parts = mActiveParts;
        if (workerIdx < parts) {
            const int total = mTotal;
            const int begin = (total * workerIdx) / parts;
            const int end = (total * (workerIdx + 1)) / parts;
            (*mFn)(begin, end);
        }
        if (mRemaining.fetch_sub(1, std::memory_order_seq_cst) == 1) {
            if (mCallerWaiting.load(std::memory_order_seq_cst) ||
                (!mBatchActive.load(std::memory_order_acquire) && !mPolling)) {
                std::lock_guard<std::mutex> lock(mMutex);
                mDoneCv.notify_one();
            }
        }
    }
}

}  // namespace sblm
