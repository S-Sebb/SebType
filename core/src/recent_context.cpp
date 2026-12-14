// SebType core: unified RAM-only per-app rolling turn context and recency-weighted session cache (#815).
// Apache-2.0, SebType.
#include <sebtype/recent_context.h>

#include <algorithm>
#include <cctype>
#include <cmath>
#include <utility>

namespace sebtype {
namespace {

std::string_view trimTurn(std::string_view s) {
  auto isTrim = [](unsigned char c) { return c == ' ' || c == '\t' || c == '\r' || c == '\n'; };
  while (!s.empty() && isTrim(static_cast<unsigned char>(s.front()))) s.remove_prefix(1);
  while (!s.empty() && isTrim(static_cast<unsigned char>(s.back()))) s.remove_suffix(1);
  return s;
}

std::string asciiLower(std::string_view s) {
  std::string out;
  out.reserve(s.size());
  for (unsigned char c : s) {
    out.push_back(c >= 'A' && c <= 'Z' ? static_cast<char>(c - 'A' + 'a') : static_cast<char>(c));
  }
  return out;
}

std::string compactLower(std::string_view s) {
  std::string out;
  out.reserve(s.size());
  for (unsigned char c : s) {
    if (c == ' ' || c == '\'' || c == '\t') continue;
    out.push_back(c >= 'A' && c <= 'Z' ? static_cast<char>(c - 'A' + 'a') : static_cast<char>(c));
  }
  return out;
}

// Extracts syllable initials from space-separated tokens (e.g. "mao gou ji ya" -> "mgjy").
std::string tokenInitials(std::string_view s) {
  std::string out;
  bool inToken = false;
  for (unsigned char c : s) {
    if (c == ' ' || c == '\'' || c == '\t') {
      inToken = false;
    } else if (!inToken) {
      inToken = true;
      out.push_back(c >= 'A' && c <= 'Z' ? static_cast<char>(c - 'A' + 'a') : static_cast<char>(c));
    }
  }
  return out;
}

bool entryMatchesQuery(std::string_view text, std::string_view reading, std::string_view query,
                       std::string_view queryLower, std::string_view queryCompact) {
  if (!reading.empty()) {
    if (reading.starts_with(query)) return true;
    const std::string readLower = asciiLower(reading);
    if (readLower.starts_with(queryLower)) return true;
    const std::string readCompact = compactLower(reading);
    if (!queryCompact.empty() && readCompact.starts_with(queryCompact)) return true;
    if (reading.find(' ') != std::string_view::npos || reading.find('\'') != std::string_view::npos) {
      const std::string initials = tokenInitials(reading);
      if (!queryCompact.empty() && !initials.empty() && initials.starts_with(queryCompact)) return true;
    }
  }
  if (!text.empty()) {
    if (text.starts_with(query)) return true;
    const std::string textLower = asciiLower(text);
    if (textLower.starts_with(queryLower)) return true;
  }
  return false;
}

}  // namespace

RecentContext::RecentContext(Clock clock)
    : clock_(clock ? std::move(clock) : Clock(std::chrono::steady_clock::now)) {}

bool RecentContext::isExpired(TimePoint timestamp, TimePoint now, std::chrono::seconds ttl) {
  return now >= timestamp && (now - timestamp) >= ttl;
}

float RecentContext::computeDecay(TimePoint timestamp, TimePoint now) {
  if (isExpired(timestamp, now, kSessionTtl)) return 0.0f;
  if (now <= timestamp) return 1.0f;
  const double ageSec = std::chrono::duration<double>(now - timestamp).count();
  const double w = std::exp2(-ageSec / kSessionHalfLifeSec);
  return static_cast<float>(std::clamp(w, 0.0, 1.0));
}

std::string RecentContext::utf8Tail(std::string_view s, size_t maxBytes) {
  if (s.size() <= maxBytes) return std::string(s);
  size_t cut = s.size() - maxBytes;
  while (cut < s.size() && (static_cast<unsigned char>(s[cut]) & 0xc0u) == 0x80u) ++cut;
  return std::string(s.substr(cut));
}

void RecentContext::popLastUtf8Char(std::string &s) {
  if (s.empty()) return;
  size_t n = s.size() - 1;
  while (n > 0 && (static_cast<unsigned char>(s[n]) & 0xc0u) == 0x80u) --n;
  s.erase(n);
}

std::string RecentContext::composeContext(std::string_view recent, std::string_view live, size_t maxBytes) {
  if (maxBytes == 0) return {};
  if (recent.empty() || live.size() >= maxBytes) return utf8Tail(live, maxBytes);
  if (live.empty()) {
    std::string out;
    out.reserve(recent.size() + 1);
    out.append(recent);
    out.push_back('\n');
    return utf8Tail(out, maxBytes);
  }
  if (live.find(recent) != std::string_view::npos) return utf8Tail(live, maxBytes);
  std::string combined;
  combined.reserve(recent.size() + 1 + live.size());
  combined.append(recent);
  combined.push_back('\n');
  combined.append(live);
  return utf8Tail(combined, maxBytes);
}

RecentContext::ScopeData &RecentContext::touchScopeLocked(const std::string &scope) {
  auto it = scopes_.find(scope);
  if (it != scopes_.end()) {
    it->second.lruTick = ++lruClock_;
    return it->second;
  }
  if (scopes_.size() >= kMaxScopes) {
    auto victim = scopes_.begin();
    for (auto cur = scopes_.begin(); cur != scopes_.end(); ++cur) {
      if (cur->second.lruTick < victim->second.lruTick) victim = cur;
    }
    scopes_.erase(victim);
  }
  ScopeData &data = scopes_[scope];
  data.lruTick = ++lruClock_;
  return data;
}

void RecentContext::recordTurn(const std::string &scope, std::string_view text, TimePoint now) {
  if (scope.empty()) return;
  const std::string_view trimmed = trimTurn(text);
  if (trimmed.empty()) return;

  std::string stored = utf8Tail(trimmed, kMaxTurnBytesPerScope);
  if (stored.empty()) return;

  std::lock_guard g(mutex_);
  ScopeData &data = touchScopeLocked(scope);
  while (!data.turns.empty() && isExpired(data.turns.front().timestamp, now, kTurnTtl)) {
    data.turnBytes -= data.turns.front().text.size();
    data.turns.pop_front();
  }
  data.turnBytes += stored.size();
  data.turns.push_back({std::move(stored), now});
  while (data.turns.size() > 1 &&
         (data.turns.size() > kMaxTurnsPerScope || data.turnBytes > kMaxTurnBytesPerScope)) {
    data.turnBytes -= data.turns.front().text.size();
    data.turns.pop_front();
  }
}

void RecentContext::recordTurn(const std::string &scope, std::string_view text) {
  recordTurn(scope, text, clock_());
}

std::string RecentContext::recentText(const std::string &scope, TimePoint now, size_t maxBytes) const {
  if (scope.empty() || maxBytes == 0) return {};
  std::lock_guard g(mutex_);
  const auto it = scopes_.find(scope);
  if (it == scopes_.end() || it->second.turns.empty()) return {};

  const auto &turns = it->second.turns;
  std::vector<std::string_view> kept;
  size_t bytes = 0;
  for (size_t i = turns.size(); i-- > 0;) {
    const Turn &t = turns[i];
    if (isExpired(t.timestamp, now, kTurnTtl)) break;
    const size_t sep = kept.empty() ? 0 : 1;
    if (bytes + sep + t.text.size() > maxBytes) {
      if (kept.empty()) return utf8Tail(t.text, maxBytes);
      break;
    }
    kept.push_back(t.text);
    bytes += sep + t.text.size();
  }
  if (kept.empty()) return {};
  std::string out;
  out.reserve(bytes);
  for (size_t i = kept.size(); i-- > 0;) {
    if (!out.empty()) out.push_back('\n');
    out.append(kept[i]);
  }
  return out;
}

std::string RecentContext::recentText(const std::string &scope, size_t maxBytes) const {
  return recentText(scope, clock_(), maxBytes);
}

void RecentContext::recordCommit(const std::string &scope, std::string_view text, std::string_view reading,
                                 TimePoint now, Lang lang) {
  if (scope.empty()) return;
  const std::string_view trimmed = trimTurn(text);
  if (trimmed.empty()) return;

  std::lock_guard g(mutex_);
  ScopeData &data = touchScopeLocked(scope);
  std::erase_if(data.entries,
                [now](const SessionEntry &e) { return isExpired(e.lastTime, now, kSessionTtl); });

  for (auto &e : data.entries) {
    if (e.text == trimmed && e.lang == lang) {
      if (!reading.empty()) e.reading = std::string(reading);
      ++e.count;
      e.lastTime = now;
      return;
    }
  }
  if (data.entries.size() >= kMaxSessionEntriesPerScope) {
    auto oldest = std::min_element(data.entries.begin(), data.entries.end(),
                                   [](const SessionEntry &a, const SessionEntry &b) {
                                     return a.lastTime < b.lastTime;
                                   });
    if (oldest != data.entries.end()) data.entries.erase(oldest);
  }
  data.entries.push_back({std::string(trimmed), std::string(reading), lang, 1, now});
}

void RecentContext::recordCommit(const std::string &scope, std::string_view text, std::string_view reading,
                                 Lang lang) {
  recordCommit(scope, text, reading, clock_(), lang);
}

float RecentContext::recencyWeight(const std::string &scope, std::string_view text, TimePoint now,
                                   std::optional<Lang> langFilter) const {
  if (scope.empty() || text.empty()) return 0.0f;
  std::lock_guard g(mutex_);
  const auto it = scopes_.find(scope);
  if (it == scopes_.end()) return 0.0f;
  float best = 0.0f;
  for (const auto &e : it->second.entries) {
    if (e.text != text) continue;
    if (langFilter && e.lang != *langFilter) continue;
    best = std::max(best, computeDecay(e.lastTime, now));
  }
  return best;
}

float RecentContext::recencyWeight(const std::string &scope, std::string_view text,
                                   std::optional<Lang> langFilter) const {
  return recencyWeight(scope, text, clock_(), langFilter);
}

std::vector<RecentContext::SessionMatch> RecentContext::matchingEntries(const std::string &scope,
                                                                        std::string_view prefixOrReading,
                                                                        TimePoint now, size_t maxResults,
                                                                        std::optional<Lang> langFilter) const {
  std::vector<SessionMatch> out;
  if (scope.empty() || prefixOrReading.empty() || maxResults == 0) return out;

  const std::string queryLower = asciiLower(prefixOrReading);
  const std::string queryCompact = compactLower(prefixOrReading);

  std::lock_guard g(mutex_);
  const auto it = scopes_.find(scope);
  if (it == scopes_.end()) return out;

  for (const auto &e : it->second.entries) {
    if (langFilter && e.lang != *langFilter) continue;
    const float w = computeDecay(e.lastTime, now);
    if (w <= 0.0f) continue;
    if (entryMatchesQuery(e.text, e.reading, prefixOrReading, queryLower, queryCompact)) {
      out.push_back({e.text, e.reading, e.lang, e.count, w});
    }
  }
  std::stable_sort(out.begin(), out.end(), [](const SessionMatch &a, const SessionMatch &b) {
    if (a.weight != b.weight) return a.weight > b.weight;
    return a.count > b.count;
  });
  if (out.size() > maxResults) out.resize(maxResults);
  return out;
}

std::vector<RecentContext::SessionMatch> RecentContext::matchingEntries(const std::string &scope,
                                                                        std::string_view prefixOrReading,
                                                                        size_t maxResults,
                                                                        std::optional<Lang> langFilter) const {
  return matchingEntries(scope, prefixOrReading, clock_(), maxResults, langFilter);
}

std::unordered_map<std::string, float> RecentContext::sessionWeights(const std::string &scope, TimePoint now,
                                                                     std::optional<Lang> langFilter) const {
  std::unordered_map<std::string, float> out;
  if (scope.empty()) return out;
  std::lock_guard g(mutex_);
  const auto it = scopes_.find(scope);
  if (it == scopes_.end() || it->second.entries.empty()) return out;
  out.reserve(it->second.entries.size());
  for (const auto &e : it->second.entries) {
    if (langFilter && e.lang != *langFilter) continue;
    const float w = computeDecay(e.lastTime, now);
    if (w <= 0.0f) continue;
    std::string key = asciiLower(e.text);
    auto &cur = out[std::move(key)];
    if (w > cur) cur = w;
  }
  return out;
}

std::unordered_map<std::string, float> RecentContext::sessionWeights(const std::string &scope,
                                                                     std::optional<Lang> langFilter) const {
  return sessionWeights(scope, clock_(), langFilter);
}

void RecentContext::clearScope(const std::string &scope) {
  if (scope.empty()) return;
  std::lock_guard g(mutex_);
  scopes_.erase(scope);
}

void RecentContext::clearAll() {
  std::lock_guard g(mutex_);
  scopes_.clear();
}

bool RecentContext::empty() const {
  std::lock_guard g(mutex_);
  return scopes_.empty();
}

size_t RecentContext::scopeCount() const {
  std::lock_guard g(mutex_);
  return scopes_.size();
}

}  // namespace sebtype
