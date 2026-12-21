// SebType zero-dependency inference runtime (sebtype-rt): persistent C++20 threadpool (zero OpenMP).
// Apache-2.0, SebType.
#pragma once

#include <atomic>
#include <condition_variable>
#include <cstdint>
#include <functional>
#include <mutex>
#include <thread>
#include <vector>

namespace sblm {

// Lightweight persistent threadpool with race-free all-worker barrier and zero-CPU idle sleep.
// Inside ScopedBatch (active during evalBatch), workers spin lock-free for sub-microsecond layer barriers;
// outside ScopedBatch, workers sleep on condition_variable (0% idle CPU when polling == false).
class ThreadPool {
public:
    class ScopedBatch {
    public:
        explicit ScopedBatch(ThreadPool &pool) : mPool(pool) { mPool.beginBatch(); }
        ~ScopedBatch() { mPool.endBatch(); }
        ScopedBatch(const ScopedBatch &) = delete;
        ScopedBatch &operator=(const ScopedBatch &) = delete;

    private:
        ThreadPool &mPool;
    };

    explicit ThreadPool(int numThreads = 1, bool polling = false);
    ~ThreadPool();
    ThreadPool(const ThreadPool &) = delete;
    ThreadPool &operator=(const ThreadPool &) = delete;

    int numThreads() const { return mNumThreads; }

    void beginBatch();
    void endBatch();

    // Runs fn(begin, end) across contiguous partitions of [0, total).
    // Calling thread executes partition 0; N threads spawns N-1 background workers.
    void parallelFor(int total, int minGrain, const std::function<void(int, int)> &fn);

private:
    void workerLoop(int workerIdx);

    int mNumThreads = 1;
    bool mPolling = false;
    std::vector<std::thread> mWorkers;

    std::mutex mMutex;
    std::condition_variable mWakeCv;
    std::condition_variable mDoneCv;

    std::atomic<uint64_t> mGeneration{0};
    std::atomic<int> mRemaining{0};
    std::atomic<int> mSleeping{0};
    std::atomic<bool> mCallerWaiting{false};
    std::atomic<bool> mBatchActive{false};
    std::atomic<bool> mStop{false};

    const std::function<void(int, int)> *mFn = nullptr;
    int mTotal = 0;
    int mActiveParts = 0;
};

}  // namespace sblm
