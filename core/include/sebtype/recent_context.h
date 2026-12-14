// SebType core: unified RAM-only per-app rolling turn context and recency-weighted session cache (#815).
// Strictly in-memory, never persisted, synced, or logged. Thread-safe for concurrent LM worker reads.
// Apache-2.0, SebType.
#pragma once

#include <sebtype/types.h>

#include <chrono>
#include <cstddef>
#include <cstdint>
#include <deque>
#include <functional>
#include <mutex>
#include <optional>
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
    Lang lang = Lang::English;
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

  // Records a committed word/phrase/entity in SCOPE's session cache tagged with LANG
  // (no-op if SCOPE or TEXT is empty).
  void recordCommit(const std::string &scope, std::string_view text, std::string_view reading,
                    TimePoint now, Lang lang = Lang::English);
  void recordCommit(const std::string &scope, std::string_view text, std::string_view reading = {},
                    Lang lang = Lang::English);

  // Exponentially decayed recency weight in [0, 1] for TEXT in SCOPE (0 when absent, expired, or empty SCOPE).
  // When LANG_FILTER is set, only entries recorded under that language match.
  float recencyWeight(const std::string &scope, std::string_view text, TimePoint now,
                      std::optional<Lang> langFilter = std::nullopt) const;
  float recencyWeight(const std::string &scope, std::string_view text,
                      std::optional<Lang> langFilter = std::nullopt) const;

  // Returns non-expired session entries in SCOPE matching PREFIX_OR_READING (by reading prefix, syllable
  // initials, or case-insensitive text prefix), ordered by weight descending.
  std::vector<SessionMatch> matchingEntries(const std::string &scope, std::string_view prefixOrReading,
                                            TimePoint now, size_t maxResults = 8,
                                            std::optional<Lang> langFilter = std::nullopt) const;
  std::vector<SessionMatch> matchingEntries(const std::string &scope, std::string_view prefixOrReading,
                                            size_t maxResults = 8,
                                            std::optional<Lang> langFilter = std::nullopt) const;

  // Snapshots all non-expired session entries in SCOPE (optionally filtered by LANG_FILTER) as a
  // lowercased-ASCII text -> max decayed recency weight map in a single lock acquisition.
  std::unordered_map<std::string, float> sessionWeights(const std::string &scope, TimePoint now,
                                                        std::optional<Lang> langFilter = std::nullopt) const;
  std::unordered_map<std::string, float> sessionWeights(const std::string &scope,
                                                        std::optional<Lang> langFilter = std::nullopt) const;

  // Immediately wipes all turns and session entries for SCOPE.
  void clearScope(const std::string &scope);

  // Immediately wipes all turns and session entries across all scopes.
  void clearAll();

  bool empty() const;
  size_t scopeCount() const;

  // Shared UTF-8 safe context helpers used across Core and all engines.
  static std::string utf8Tail(std::string_view s, size_t maxBytes);
  static void popLastUtf8Char(std::string &s);
  // Composes cross-turn RECENT text with LIVE on-screen context (deduplicating overlap and keeping a
  // UTF-8 safe tail bounded by MAX_BYTES). Never call for empty-field nextWords() or sentenceStart().
  static std::string composeContext(std::string_view recent, std::string_view live, size_t maxBytes);

 private:
  struct Turn {
    std::string text;
    TimePoint timestamp;
  };

  struct SessionEntry {
    std::string text;
    std::string reading;
    Lang lang = Lang::English;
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

  Clock clock_;
  mutable std::mutex mutex_;
  std::unordered_map<std::string, ScopeData> scopes_;
  uint64_t lruClock_ = 0;
};

}  // namespace sebtype
