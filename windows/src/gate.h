// SebType on Windows: the server's one core, which every app's connection takes in turn, and the work a reply
// leaves for later (#674). Apache-2.0, SebType.
#pragma once

#include "protocol.h"

#include <chrono>
#include <condition_variable>
#include <functional>
#include <mutex>
#include <thread>
#include <utility>

namespace sebtype::win {

// A request takes the core for its own work. A Refresh from a text service that asks again at its next tick
// (Request::thread, #674) doesn't wait for it. What a reply leaves for later (日本語's suggestions, the language
// an app turned to, ready for its first key) runs on one worker, not on the connection's thread, so the app's
// next request on that connection is read at once. The worker runs it with the core held, on the typing as
// it is then: Mozc is one engine, so a key that comes meanwhile waits for that one call, and nothing it
// computes is ever out of date.
class CoreGate {
 public:
  // later(suggest, warm) runs on the worker with the core held.
  CoreGate(std::mutex &core, std::function<void(bool suggest, Lang warm)> later)
      : core_(core), later_(std::move(later)), worker_([this] { work(); }) {}
  ~CoreGate() {
    {
      std::lock_guard<std::mutex> hold(jobs_);
      stop_ = true;
    }
    wake_.notify_all();
    worker_.join();
  }
  CoreGate(const CoreGate &) = delete;
  CoreGate &operator=(const CoreGate &) = delete;

  // The core for q; not held for a Refresh that found it busy, which is answered pending. A text service
  // before #674 (no thread) waits for it, as it did: told pending, it would stop asking.
  std::unique_lock<std::mutex> enter(const Request &q) {
    if (q.op == Op::Refresh && q.thread) return std::unique_lock<std::mutex>(core_, std::try_to_lock);
    count(+1);
    std::unique_lock<std::mutex> hold(core_);
    count(-1);
    return hold;
  }

  // Once a reply is ready: the work it leaves, if any. Asked again before the worker gets to it, it is done once.
  void later(bool suggest, Lang warm) {
    if (!suggest && warm == Lang::English) return;
    {
      std::lock_guard<std::mutex> hold(jobs_);
      suggest_ = suggest_ || suggest;
      if (warm != Lang::English) warm_ = warm;
      posted_ = true;
    }
    wake_.notify_all();
  }

 private:
  void count(int by) {
    {
      std::lock_guard<std::mutex> hold(jobs_);
      waiting_ += by;
    }
    if (by < 0) wake_.notify_all();
  }

  void work() {
    std::unique_lock<std::mutex> jobs(jobs_);
    for (;;) {
      wake_.wait(jobs, [&] { return stop_ || posted_; });
      if (stop_) return;
      // Requests already waiting for the core go first: a key makes the work out of date or leaves its own.
      // For at most 50 ms, so a stream of them can't put it off past the text service's two seconds of asking.
      wake_.wait_for(jobs, std::chrono::milliseconds(50), [&] { return stop_ || waiting_ == 0; });
      if (stop_) return;
      const bool suggest = std::exchange(suggest_, false);
      const Lang warm = std::exchange(warm_, Lang::English);
      posted_ = false;
      jobs.unlock();
      {
        std::lock_guard<std::mutex> hold(core_);
        later_(suggest, warm);
      }
      jobs.lock();
    }
  }

  std::mutex &core_;
  const std::function<void(bool, Lang)> later_;
  std::mutex jobs_;  // the work posted and the requests waiting for the core
  std::condition_variable wake_;
  int waiting_ = 0;
  bool posted_ = false, suggest_ = false, stop_ = false;
  Lang warm_ = Lang::English;
  std::thread worker_;  // last: it starts with the rest made
};

}  // namespace sebtype::win
