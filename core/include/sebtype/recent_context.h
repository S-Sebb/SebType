// SebType core: unified RAM-only per-app rolling turn context and recency-weighted session cache (#815).
// Strictly in-memory, never persisted, synced, or logged. Thread-safe for concurrent LM worker reads.
// Apache-2.0, SebType.
#pragma once

#include <chrono>
#include <cstddef>
#include <cstdint>
#include <deque>
#include <functional>
#include <mutex>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

namespace sebtype {

class RecentContext {
 public:
  using Clock = std::function<std::chrono::steady_clock::time_point()>;
  using TimePoint = std::chrono::steady_clock::time_point;

  static constexpr size_t kMaxScopes = 8;
  static constexpr size_t kMaxTurnsPerScope = 16;
  static constexpr size_t kMaxTurnBytesPerScope = 1024;
  static constexpr std::chrono::seconds kTurnTtl{300};  // 5 minutes

  static constexpr size_t kMaxSessionEntriesPerScope = 128;
  static constexpr std::chrono::seconds kSessionTtl{600};  // 10 minutes
  static constexpr double kSessionHalfLifeSec = 180.0;     // 3 minutes

  struct SessionMatch {
    std::string text;
    std::string reading;
    uint32_t count = 0;
    float weight = 0.0f;
  };

  explicit RecentContext(Clock clock = std::chrono::steady_clock::now);

  // Records a finished committed utterance/line under SCOPE (no-op if SCOPE or trimmed TEXT is empty).
  void recordTurn(const std::string &scope, std::string_view text, TimePoint now);
  void recordTurn(const std::string &scope, std::string_view text);

  // Returns non-expired turns in SCOPE joined with "\n", bounded to at most MAX_BYTES UTF-8 bytes.
  // Empty SCOPE always returns "".
  std::string recentText(const std::string &scope, TimePoint now,
                         size_t maxBytes = kMaxTurnBytesPerScope) const;
  std::string recentText(const std::string &scope, size_t maxBytes = kMaxTurnBytesPerScope) const;

  // Records a committed word/phrase/entity in SCOPE's session cache (no-op if SCOPE or TEXT is empty).
  void recordCommit(const std::string &scope, std::string_view text, std::string_view reading,
                    TimePoint now);
  void recordCommit(const std::string &scope, std::string_view text, std::string_view reading = {});

  // Exponentially decayed recency weight in [0, 1] for TEXT in SCOPE (0 when absent, expired, or empty SCOPE).
  float recencyWeight(const std::string &scope, std::string_view text, TimePoint now) const;
  float recencyWeight(const std::string &scope, std::string_view text) const;

  // Returns non-expired session entries in SCOPE matching PREFIX_OR_READING (by reading prefix, syllable
  // initials, or case-insensitive text prefix), ordered by weight descending.
  std::vector<SessionMatch> matchingEntries(const std::string &scope, std::string_view prefixOrReading,
                                            TimePoint now, size_t maxResults = 8) const;
  std::vector<SessionMatch> matchingEntries(const std::string &scope, std::string_view prefixOrReading,
                                            size_t maxResults = 8) const;

  // Immediately wipes all turns and session entries for SCOPE.
  void clearScope(const std::string &scope);

  // Immediately wipes all turns and session entries across all scopes.
  void clearAll();

  bool empty() const;
  size_t scopeCount() const;

 private:
  struct Turn {
    std::string text;
    TimePoint timestamp;
  };

  struct SessionEntry {
    std::string text;
    std::string reading;
    uint32_t count = 0;
    TimePoint lastTime;
  };

  struct ScopeData {
    std::deque<Turn> turns;
    size_t turnBytes = 0;
    std::vector<SessionEntry> entries;
    uint64_t lruTick = 0;
  };

  ScopeData &touchScopeLocked(const std::string &scope);
  static bool isExpired(TimePoint timestamp, TimePoint now, std::chrono::seconds ttl);
  static float computeDecay(TimePoint timestamp, TimePoint now);
  static std::string utf8Tail(std::string_view s, size_t maxBytes);

  Clock clock_;
  mutable std::mutex mutex_;
  std::unordered_map<std::string, ScopeData> scopes_;
  uint64_t lruClock_ = 0;
};

}  // namespace sebtype
