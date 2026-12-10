// SebType core: English user history store, personal dictionary, and legacy ver4 migrator. Apache-2.0, SebType.
#include "en_store.h"

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <ctime>
#include <filesystem>
#include <fstream>
#include <sstream>
#include <unordered_set>

namespace sebtype::en {
namespace {

namespace fs = std::filesystem;

constexpr const char *kBosKey = "\x01";
constexpr int kHandAddedFrequency = 250;
constexpr int kPersonalProbability = 160;
constexpr uint8_t kShortcutProbability = 14;  // below 15 (whitelist): never autocorrects

std::string lowerAsciiAndLatin(std::string_view s) {
  const auto cps = utf8Decode(s);
  std::string out;
  out.reserve(s.size());
  for (char32_t c : cps) appendUtf8(toLowerLatin(c), out);
  return out;
}

std::vector<char32_t> asciiApostrophes(std::vector<char32_t> cps) {
  for (char32_t &c : cps)
    if (c == U'’') c = '\'';
  return cps;
}

std::string trigramKey(std::string_view prev2, std::string_view prev1) {
  std::string k;
  k.reserve(prev2.size() + 1 + prev1.size());
  k.append(prev2);
  k.push_back('\x02');
  k.append(prev1);
  return k;
}

uint32_t readBe32(const uint8_t *p) {
  return (uint32_t(p[0]) << 24) | (uint32_t(p[1]) << 16) | (uint32_t(p[2]) << 8) | p[3];
}
uint32_t readBe24(const uint8_t *p) { return (uint32_t(p[0]) << 16) | (uint32_t(p[1]) << 8) | p[2]; }
uint16_t readBe16(const uint8_t *p) { return static_cast<uint16_t>((uint16_t(p[0]) << 8) | p[1]); }

int32_t readVer4Sint24(const uint8_t *buf, size_t len, size_t &pos) {
  if (pos + 3 > len) return 0;
  const uint8_t b0 = buf[pos];
  if (b0 < 0x80) {
    const int32_t v = static_cast<int32_t>(readBe24(buf + pos));
    pos += 3;
    return v;
  }
  const int32_t mag = static_cast<int32_t>(((uint32_t(b0 & 0x7Fu) << 16) | readBe16(buf + pos + 1)));
  pos += 3;
  return -mag;
}

bool readVer4CodePoint(const uint8_t *buf, size_t len, size_t &pos, char32_t &out, bool &isEnd) {
  isEnd = false;
  if (pos >= len) return false;
  const uint8_t b = buf[pos];
  if (b < 0x20) {
    if (b == 0x1F) {
      ++pos;
      isEnd = true;
      return true;
    }
    if (pos + 3 > len) return false;
    out = readBe24(buf + pos);
    pos += 3;
    return true;
  }
  ++pos;
  out = b;
  return true;
}

}  // namespace

// --- Legacy AOSP ver4 word extractor (for one-time migration from FUTO / earlier SebType) ---

std::vector<std::string> EnHistoryStore::extractLegacyVer4Words(const std::string &dictDir) {
  std::vector<std::string> out;
  std::error_code ec;
  if (!fs::is_directory(dictDir, ec)) return out;

  // Locate the .body file inside dictDir (named <basename>.body).
  fs::path bodyPath;
  for (const auto &entry : fs::directory_iterator(dictDir, ec)) {
    if (entry.is_regular_file(ec) && entry.path().extension() == ".body") {
      bodyPath = entry.path();
      break;
    }
  }
  if (bodyPath.empty()) return out;

  std::ifstream in(bodyPath, std::ios::binary);
  if (!in) return out;
  std::vector<uint8_t> raw((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
  if (raw.size() < 4) return out;
  const uint32_t trieSize = readBe32(raw.data());
  if (trieSize == 0 || 4u + trieSize > raw.size()) return out;

  const uint8_t *trie = raw.data() + 4;
  const size_t len = trieSize;

  // Iterative DFS over ver4 dynamic Patricia trie node arrays.
  struct Frame {
    size_t arrayPos;
    std::vector<char32_t> prefix;
  };
  std::vector<Frame> stack;
  std::unordered_set<size_t> visitedArrays;
  stack.push_back({0, {}});

  constexpr int kOffsetInvalid = 0;
  constexpr int kOffsetZero = 0x7FFFFF;
  constexpr uint8_t kMaskMoved = 0xC0;
  constexpr uint8_t kFlagMoved = 0x40;
  constexpr uint8_t kFlagDeleted = 0x80;
  constexpr uint8_t kFlagWillBeNonTerm = 0x00;
  constexpr uint8_t kFlagMulti = 0x20;
  constexpr uint8_t kFlagTerminal = 0x10;

  while (!stack.empty()) {
    Frame frame = std::move(stack.back());
    stack.pop_back();

    size_t arrayPos = frame.arrayPos;
    while (arrayPos < len) {
      if (!visitedArrays.insert(arrayPos).second) break;
      size_t pos = arrayPos;
      uint32_t count = trie[pos++];
      if (count & 0x80u) {
        if (pos >= len) break;
        count = ((count & 0x7Fu) << 8) | trie[pos++];
      }
      for (uint32_t i = 0; i < count && pos < len; ++i) {
        size_t nodePos = pos;
        // Follow moved-node indirection (bounded to prevent cycles in corrupt files).
        size_t nextSiblingPos = 0;
        bool validNode = false;
        uint8_t flags = 0;
        std::vector<char32_t> chars;
        size_t childrenPos = len;  // sentinel = no children

        for (int hops = 0; hops < 8 && nodePos < len; ++hops) {
          size_t p = nodePos;
          const size_t headPos = nodePos;
          flags = trie[p++];
          const int32_t parentOff = readVer4Sint24(trie, len, p);
          chars.clear();
          if (flags & kFlagMulti) {
            while (p < len) {
              char32_t cp = 0;
              bool isEnd = false;
              if (!readVer4CodePoint(trie, len, p, cp, isEnd)) break;
              if (isEnd) break;
              if (chars.size() < static_cast<size_t>(kMaxWordLength)) chars.push_back(cp);
            }
          } else {
            char32_t cp = 0;
            bool isEnd = false;
            if (readVer4CodePoint(trie, len, p, cp, isEnd) && !isEnd) chars.push_back(cp);
          }
          if (flags & kFlagTerminal) {
            if (p + 4 > len) break;
            p += 4;  // 4-byte terminal ID
          }
          const size_t childBase = p;
          const int32_t childOff = readVer4Sint24(trie, len, p);
          if (hops == 0) nextSiblingPos = p;
          if ((flags & kMaskMoved) == kFlagMoved) {
            if (parentOff == kOffsetInvalid) break;
            const int64_t dest = (parentOff == kOffsetZero) ? int64_t(headPos) : int64_t(headPos) + parentOff;
            if (dest < 0 || size_t(dest) >= len) break;
            nodePos = size_t(dest);
            continue;
          }
          if (childOff != kOffsetInvalid) {
            const int64_t cpTarget = (childOff == kOffsetZero) ? int64_t(childBase) : int64_t(childBase) + childOff;
            if (cpTarget >= 0 && size_t(cpTarget) < len) childrenPos = size_t(cpTarget);
          }
          validNode = true;
          break;
        }
        if (nextSiblingPos <= pos) break;
        pos = nextSiblingPos;
        if (!validNode) continue;

        const uint8_t moveState = flags & kMaskMoved;
        const bool deleted = (moveState == kFlagDeleted);
        const bool nonTerm = (moveState == kFlagWillBeNonTerm);
        std::vector<char32_t> word = frame.prefix;
        word.insert(word.end(), chars.begin(), chars.end());
        if ((flags & kFlagTerminal) && !deleted && !nonTerm && !word.empty() &&
            word.size() < static_cast<size_t>(kMaxWordLength)) {
          // Skip beginning-of-sentence marker entries (ver4 encodes BOS with control char 0x1E).
          if (word[0] >= 0x20) out.push_back(utf8Encode(word.data(), word.size()));
        }
        if (childrenPos < len && word.size() < static_cast<size_t>(kMaxWordLength)) {
          stack.push_back({childrenPos, std::move(word)});
        }
      }
      // Follow forward link to next PtNodeArray in chain, if any.
      if (pos + 3 > len) break;
      const size_t linkPos = pos;
      const int32_t linkOff = readVer4Sint24(trie, len, pos);
      if (linkOff == kOffsetInvalid) break;
      const int64_t nextArr = int64_t(linkPos) + linkOff;
      if (nextArr < 0 || size_t(nextArr) >= len) break;
      arrayPos = size_t(nextArr);
    }
  }
  return out;
}

// --- EnHistoryStore ---

std::string EnHistoryStore::filePath() const {
  return userDir_.empty() ? std::string{} : userDir_ + "/en_history.tsv";
}

float EnHistoryStore::decayedCount(int32_t count, int64_t lastTime, int64_t nowSec) {
  if (count <= 0) return 0.0f;
  const double ageDays = std::max(0.0, double(nowSec - lastTime) / 86400.0);
  // Gentle 30-day half-life forgetting curve so recent words stay prominent and unused words fade.
  return static_cast<float>(double(count) * std::pow(0.5, ageDays / 30.0));
}

uint8_t EnHistoryStore::unigramFreq(float effCount) {
  if (effCount <= 0.0f) return 1;
  const float score = 85.0f + 18.0f * std::log2(1.0f + effCount);
  return static_cast<uint8_t>(std::clamp(static_cast<int>(std::lround(score)), 1, 225));
}

uint8_t EnHistoryStore::ngramFreq(float effCount) {
  if (effCount <= 0.0f) return 1;
  const float score = 155.0f + 18.0f * std::log2(1.0f + effCount);
  return static_cast<uint8_t>(std::clamp(static_cast<int>(std::lround(score)), 1, 245));
}

bool EnHistoryStore::open(const std::string &userDir) {
  userDir_ = userDir;
  words_.clear();
  ngrams_.clear();
  trie_.clear();
  dirty_ = false;
  if (userDir_.empty()) return true;

  std::error_code ec;
  fs::create_directories(userDir_, ec);
  loadFile(filePath());

  // One-time migration from legacy AOSP ver4 user history directories (earlier SebType's en_history/
  // and FUTO Keyboard's UserHistoryDictionary.en_US.dict/).
  migrateLegacyDir(userDir_ + "/en_history");
  migrateLegacyDir(userDir_ + "/UserHistoryDictionary.en_US.dict");

  rebuildTrie(static_cast<int64_t>(std::time(nullptr)));
  if (dirty_) save();
  return true;
}

void EnHistoryStore::migrateLegacyDir(const std::string &dirPath) {
  std::error_code ec;
  if (!fs::exists(dirPath, ec)) return;
  const int64_t now = static_cast<int64_t>(std::time(nullptr));
  if (fs::is_directory(dirPath, ec)) {
    const auto legacyWords = extractLegacyVer4Words(dirPath);
    for (const std::string &w : legacyWords) {
      if (w.empty()) continue;
      auto &e = words_[w];
      e.count = std::max(e.count, 1);
      e.lastTime = std::max(e.lastTime, now);
      e.valid = true;
      dirty_ = true;
    }
  }
  fs::remove_all(dirPath, ec);
}

bool EnHistoryStore::loadFile(const std::string &path) {
  std::ifstream in(path);
  if (!in) return false;
  std::string line;
  while (std::getline(in, line)) {
    if (line.empty() || line[0] == '#') continue;
    std::vector<std::string> cols;
    size_t start = 0;
    while (start <= line.size()) {
      const size_t tab = line.find('\t', start);
      cols.push_back(line.substr(start, tab == std::string::npos ? std::string::npos : tab - start));
      if (tab == std::string::npos) break;
      start = tab + 1;
    }
    if (cols.size() == 5 && cols[0] == "W") {
      try {
        WordEntry e;
        e.count = std::stoi(cols[2]);
        e.valid = (cols[3] == "1");
        e.lastTime = std::stoll(cols[4]);
        if (!cols[1].empty() && e.count > 0) words_[cols[1]] = e;
      } catch (...) {
      }
    } else if (cols.size() == 6 && cols[0] == "B") {
      try {
        NgramEntry e;
        e.count = std::stoi(cols[4]);
        e.lastTime = std::stoll(cols[5]);
        if (!cols[1].empty() && !cols[3].empty() && e.count > 0) {
          const std::string ctxKey = cols[2].empty() ? cols[1] : trigramKey(cols[2], cols[1]);
          ngrams_[ctxKey][cols[3]] = e;
        }
      } catch (...) {
      }
    }
  }
  return true;
}

void EnHistoryStore::rebuildTrie(int64_t nowSec) {
  trie_.clear();
  for (const auto &[word, e] : words_) {
    if (!e.valid) continue;
    const auto cps = utf8Decode(word);
    if (cps.empty() || cps.size() >= static_cast<size_t>(kMaxWordLength)) continue;
    trie_.put(std::u32string_view(cps.data(), cps.size()), unigramFreq(decayedCount(e.count, e.lastTime, nowSec)),
              false);
  }
}

void EnHistoryStore::learn(const NgramContext &ctx, const std::string &word, bool knownOrPicked, int64_t nowSec) {
  if (word.empty()) return;
  const auto cps = utf8Decode(word);
  if (cps.empty() || cps.size() >= static_cast<size_t>(kMaxWordLength)) return;

  auto &entry = words_[word];
  entry.count += 1;
  entry.lastTime = nowSec;
  if (knownOrPicked || entry.count >= kAutoValidateCount) entry.valid = true;
  if (entry.valid) {
    trie_.put(std::u32string_view(cps.data(), cps.size()), unigramFreq(decayedCount(entry.count, nowSec, nowSec)),
              false);
  }

  // Record bigram / BOS / trigram context (always stored; emitted only once target word is valid).
  if (ctx.bos) {
    auto &ne = ngrams_[kBosKey][word];
    ne.count += 1;
    ne.lastTime = nowSec;
  } else if (ctx.count >= 1 && !ctx.prev[0].empty()) {
    const std::string p0 = lowerAsciiAndLatin(ctx.prev[0]);
    auto &be = ngrams_[p0][word];
    be.count += 1;
    be.lastTime = nowSec;
    if (ctx.count >= 2 && !ctx.prev[1].empty()) {
      const std::string p1 = lowerAsciiAndLatin(ctx.prev[1]);
      auto &te = ngrams_[trigramKey(p1, p0)][word];
      te.count += 1;
      te.lastTime = nowSec;
    }
  }
  dirty_ = true;
}

void EnHistoryStore::removeWord(const std::string &word) {
  if (word.empty()) return;
  words_.erase(word);
  for (auto &[ctxKey, targets] : ngrams_) targets.erase(word);
  const auto cps = utf8Decode(word);
  trie_.removeWord(std::u32string_view(cps.data(), cps.size()));
  dirty_ = true;
}

uint8_t EnHistoryStore::contextFreq(const NgramContext &ctx, std::string_view word, uint8_t baseFreq,
                                    int64_t nowSec) const {
  const std::string w(word);
  uint8_t best = baseFreq;
  auto checkKey = [&](const std::string &key, int bonus) {
    const auto it = ngrams_.find(key);
    if (it == ngrams_.end()) return;
    const auto wit = it->second.find(w);
    if (wit == it->second.end()) return;
    const float eff = decayedCount(wit->second.count, wit->second.lastTime, nowSec);
    if (eff <= 0.05f) return;
    const int freq = std::clamp(int(ngramFreq(eff)) + bonus, 1, 250);
    best = std::max(best, static_cast<uint8_t>(freq));
  };

  if (ctx.bos) {
    checkKey(kBosKey, 0);
  } else if (ctx.count >= 1 && !ctx.prev[0].empty()) {
    const std::string p0 = lowerAsciiAndLatin(ctx.prev[0]);
    checkKey(p0, 0);
    if (ctx.count >= 2 && !ctx.prev[1].empty()) {
      checkKey(trigramKey(lowerAsciiAndLatin(ctx.prev[1]), p0), 8);
    }
  }
  return best;
}

std::vector<PredictedWord> EnHistoryStore::predict(const NgramContext &ctx, size_t maxResults, int64_t nowSec) const {
  if (maxResults == 0) return {};
  std::unordered_map<std::string, int> scores;
  auto collect = [&](const std::string &key, int bonus) {
    const auto it = ngrams_.find(key);
    if (it == ngrams_.end()) return;
    for (const auto &[word, ne] : it->second) {
      const auto wit = words_.find(word);
      if (wit == words_.end() || !wit->second.valid) continue;
      const float eff = decayedCount(ne.count, ne.lastTime, nowSec);
      if (eff <= 0.05f) continue;
      const int s = int(ngramFreq(eff)) * 1000 + bonus;
      auto &cur = scores[word];
      if (s > cur) cur = s;
    }
  };

  if (ctx.bos) {
    collect(kBosKey, 0);
  } else if (ctx.count >= 1 && !ctx.prev[0].empty()) {
    const std::string p0 = lowerAsciiAndLatin(ctx.prev[0]);
    collect(p0, 0);
    if (ctx.count >= 2 && !ctx.prev[1].empty()) {
      collect(trigramKey(lowerAsciiAndLatin(ctx.prev[1]), p0), 10000);
    }
  }

  std::vector<PredictedWord> out;
  out.reserve(scores.size());
  for (const auto &[w, s] : scores) out.push_back({w, s});
  std::sort(out.begin(), out.end(), [](const PredictedWord &a, const PredictedWord &b) {
    if (a.score != b.score) return a.score > b.score;
    if (a.word.size() != b.word.size()) return a.word.size() < b.word.size();
    return a.word < b.word;
  });
  if (out.size() > maxResults) out.resize(maxResults);
  return out;
}

void EnHistoryStore::save() {
  if (userDir_.empty() || !dirty_) return;
  const int64_t now = static_cast<int64_t>(std::time(nullptr));

  // Prune words if exceeding cap, keeping highest decayed count.
  if (words_.size() > kMaxWords) {
    std::vector<std::pair<float, std::string>> ranked;
    ranked.reserve(words_.size());
    for (const auto &[w, e] : words_) ranked.emplace_back(decayedCount(e.count, e.lastTime, now), w);
    std::nth_element(ranked.begin(), ranked.begin() + kMaxWords, ranked.end(),
                     [](const auto &a, const auto &b) { return a.first > b.first; });
    for (size_t i = kMaxWords; i < ranked.size(); ++i) words_.erase(ranked[i].second);
  }

  // Collect n-grams (pruning stale or deleted targets).
  struct FlatNgram {
    std::string p1, p2, word;
    NgramEntry e;
    float score;
  };
  std::vector<FlatNgram> flat;
  for (const auto &[ctxKey, targets] : ngrams_) {
    std::string p1, p2;
    const size_t sep = ctxKey.find('\x02');
    if (sep == std::string::npos) {
      p1 = ctxKey;
    } else {
      p2 = ctxKey.substr(0, sep);
      p1 = ctxKey.substr(sep + 1);
    }
    for (const auto &[word, ne] : targets) {
      if (words_.find(word) == words_.end()) continue;
      const float sc = decayedCount(ne.count, ne.lastTime, now);
      if (sc < 0.01f) continue;
      flat.push_back({p1, p2, word, ne, sc});
    }
  }
  if (flat.size() > kMaxNgrams) {
    std::nth_element(flat.begin(), flat.begin() + kMaxNgrams, flat.end(),
                     [](const FlatNgram &a, const FlatNgram &b) { return a.score > b.score; });
    flat.resize(kMaxNgrams);
  }

  std::error_code ec;
  fs::create_directories(userDir_, ec);
  const std::string dest = filePath();
  const std::string tmp = dest + ".tmp";
  {
    std::ofstream out(tmp, std::ios::binary | std::ios::trunc);
    if (!out) return;
    out << kHeader;
    for (const auto &[w, e] : words_) {
      out << "W\t" << w << '\t' << e.count << '\t' << (e.valid ? '1' : '0') << '\t' << e.lastTime << '\n';
    }
    for (const auto &n : flat) {
      out << "B\t" << n.p1 << '\t' << n.p2 << '\t' << n.word << '\t' << n.e.count << '\t' << n.e.lastTime << '\n';
    }
    out.flush();
    if (!out) return;
  }
  std::rename(tmp.c_str(), dest.c_str());
  dirty_ = false;
}

void EnHistoryStore::forget() {
  words_.clear();
  ngrams_.clear();
  trie_.clear();
  dirty_ = false;
  if (userDir_.empty()) return;
  std::error_code ec;
  fs::remove(filePath(), ec);
  fs::remove(filePath() + ".tmp", ec);
  fs::remove_all(userDir_ + "/en_history", ec);
}

// --- EnPersonalStore ---

void EnPersonalStore::clear() {
  trie_.clear();
  spellings_.clear();
}

void EnPersonalStore::rebuild(const std::vector<PersonalWord> &words) {
  clear();
  if (words.empty()) return;

  struct Entry {
    bool isWord = false;
    uint8_t freq = 0;
    std::vector<ShortcutTarget> shortcuts;
  };
  std::map<std::vector<char32_t>, Entry> entries;
  auto valid = [](const std::vector<char32_t> &cps) {
    return !cps.empty() && cps.size() < static_cast<size_t>(kMaxWordLength);
  };

  for (const PersonalWord &w : words) {
    const auto cps = asciiApostrophes(utf8Decode(w.word));
    if (!valid(cps)) continue;
    const std::string lookupWord = utf8Encode(cps.data(), cps.size());
    spellings_.emplace(lookupWord, w.word);
    const uint8_t prob = static_cast<uint8_t>(std::clamp(w.frequency * kPersonalProbability / kHandAddedFrequency, 1, 255));
    Entry &we = entries[cps];
    we.isWord = true;
    we.freq = std::max(we.freq, prob);

    const auto sc = asciiApostrophes(utf8Decode(w.shortcut));
    if (!valid(sc)) continue;
    Entry &se = entries[sc];
    se.freq = std::max(se.freq, prob);
    se.shortcuts.push_back({lookupWord, kShortcutProbability});
  }

  for (auto &[cps, e] : entries) {
    trie_.put(std::u32string_view(cps.data(), cps.size()), e.freq, !e.isWord, std::move(e.shortcuts), true);
  }
}

}  // namespace sebtype::en
