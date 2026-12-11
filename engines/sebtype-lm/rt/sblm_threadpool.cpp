// SebType zero-dependency inference runtime (sebtype-rt): persistent C++20 threadpool implementation.
// Apache-2.0, SebType.
#include "sblm_threadpool.h"

#include <algorithm>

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
        // beginBatch() already woke all workers under mMutex; dispatch lock-free.
        mGeneration.fetch_add(1, std::memory_order_release);
    } else {
        {
            std::lock_guard<std::mutex> lock(mMutex);
            mGeneration.fetch_add(1, std::memory_order_release);
        }
        mWakeCv.notify_all();
    }

    // Calling thread executes partition 0.
    const int end0 = total / parts;
    fn(0, end0);

    // Wait for all workers to complete this generation.
    if (inBatch || mPolling) {
        while (mRemaining.load(std::memory_order_acquire) > 0) {
            cpuRelax();
        }
    } else {
        if (mRemaining.load(std::memory_order_acquire) > 0) {
            std::unique_lock<std::mutex> lock(mMutex);
            mDoneCv.wait(lock, [&] { return mRemaining.load(std::memory_order_acquire) == 0; });
        }
    }
}

void ThreadPool::workerLoop(int workerIdx) {
    uint64_t seenGen = 0;
    while (true) {
        uint64_t gen = mGeneration.load(std::memory_order_acquire);
        if (gen == seenGen) {
            int spins = 0;
            while (gen == seenGen && !mStop.load(std::memory_order_acquire)) {
                if (mBatchActive.load(std::memory_order_acquire)) {
                    cpuRelax();
                } else if (mPolling && spins < 4000) {
                    ++spins;
                    cpuRelax();
                } else {
                    std::unique_lock<std::mutex> lock(mMutex);
                    mWakeCv.wait(lock, [&] {
                        gen = mGeneration.load(std::memory_order_acquire);
                        return mStop.load(std::memory_order_acquire) ||
                               mBatchActive.load(std::memory_order_acquire) ||
                               gen != seenGen;
                    });
                    if (mStop.load(std::memory_order_acquire)) return;
                    if (gen != seenGen) break;
                    // Woke because mBatchActive became true: loop back to spin for next generation.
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
        if (mRemaining.fetch_sub(1, std::memory_order_acq_rel) == 1) {
            if (!mBatchActive.load(std::memory_order_acquire) && !mPolling) {
                std::lock_guard<std::mutex> lock(mMutex);
                mDoneCv.notify_one();
            }
        }
    }
}

}  // namespace sblm
