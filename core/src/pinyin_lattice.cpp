// SebType core: Chinese Pinyin parser, fuzzy/typo matcher, word lattice, and Viterbi+A* decoder. Apache-2.0, SebType.
#include "pinyin_lattice.h"

#include <sebtype/settings.h>

#include <algorithm>
#include <cmath>
#include <deque>
#include <limits>
#include <queue>
#include <unordered_set>

namespace sebtype::pinyin {

namespace {

constexpr float kFuzzyCost = 2.75f;
constexpr float kPartialLastCost = 0.25f;
constexpr float kAbbrPenalty = 2.8f;
constexpr float kNineKeyAbbr2Penalty = 2.5f;
constexpr float kNineKeyAbbr3Penalty = 4.8f;
constexpr float kNineKeyAbbr4Penalty = 6.5f;
constexpr float kWordPenalty = 1.5f;
constexpr float kBackoffPenalty = 1.8f;
constexpr float kSingleCharBackoffPenalty = 2.0f;
// Calibrated boundary weight for cross-word preceding-context bigrams at pos=start0 (#815).
// Applied only when bigramLogProb > unigram (positive PMI) and capped so short words cannot shatter
// strong multi-syllable words while contextually fitting homophones rise into top candidates.
constexpr float kContextBigramWeight = 0.65f;
constexpr float kContextBigramMaxBonus = 4.0f;
constexpr float kPassthroughPenalty = 25.0f;
constexpr float kCnEnHybridCost = 13.0f;
constexpr float kCnEnAsciiCost = 18.0f;
constexpr float kCuratedLatnMinScore = -2.5f;  // CURATED_CN_EN (-2.0) vs auto-imported CC-CEDICT (-4.0)
constexpr float kLearnedBonus = 9.0f;
constexpr float kMyWordBonus = 11.0f;
constexpr float kUserWordBonus = 2.5f;
constexpr float kSubSpanLearnedBase = 0.8f;
constexpr float kSubSpanMyWordBonus = 2.0f;
constexpr float kSubSpanUserWordBonus = 0.5f;
constexpr float kMidAbbrSplitExtra = 3.5f;
constexpr int kBeamWidth = 12;
constexpr int kMaxWordSyls = 8;
constexpr int kMaxSinglePostings = 12;
constexpr int kMaxMultiPostings = 8;
constexpr int kMaxFullBest = 24;
constexpr int kMaxNineKeyFullBest = 10;
constexpr size_t kHeadFullMultiWords = 6;
constexpr float kCommonSingleCharFloor = -15.0f;
constexpr float kSyntheticVsWordMargin = 2.8f;
constexpr float kWordOverSyntheticMargin = 1.0f;
constexpr float kOneTwoTailWindow = 4.0f;
constexpr int kNineKeySinglePostings = 8;
constexpr int kNineKeyMultiPostings = 6;
constexpr int kMaxNineKeyTrieExpansions = 384;
constexpr int kMaxNineKeyUserExpansions = 256;
constexpr int kMaxNineKeyAbbrExpansions = 256;
constexpr int kMaxNineKeyAbbrLookups = 512;
constexpr size_t kMaxNineKeyArcsPerPos = 64;
constexpr size_t kMaxNineKeyArcsPerEnd = 8;
constexpr size_t kMaxNineKeySidebar = 32;

bool hasAbbrevToken(std::string_view code) {
  for (size_t i = 0; i < code.size();) {
    while (i < code.size() && code[i] == ' ') ++i;
    const size_t s = i;
    while (i < code.size() && code[i] != ' ') ++i;
    const std::string_view tok = code.substr(s, i - s);
    if (tok.empty()) continue;
    if (tok.size() == 1 && tok[0] != 'a' && tok[0] != 'e' && tok[0] != 'o' && tok[0] != 'm' && tok[0] != 'n')
      return true;
    if (tok == "zh" || tok == "ch" || tok == "sh") return true;
  }
  return false;
}

size_t utf8CpCount(std::string_view s) {
  size_t count = 0;
  for (unsigned char ch : s) {
    if ((ch & 0xC0u) != 0x80u) ++count;
  }
  return count;
}

std::string_view initialTextOf(uint8_t iid) {
  static constexpr const char *kInitText[27] = {
      "",  "a", "b", "c", "ch", "d", "e", "f", "g", "h", "j", "k", "l", "m",
      "n", "o", "p", "q", "r",  "s", "sh","t", "w", "x", "y", "z", "zh",
  };
  return iid < 27 ? std::string_view(kInitText[iid]) : std::string_view{};
}

int nineKeySingleInitials(char digit, uint8_t out[4]) {
  switch (digit) {
    case '2': out[0] = 1; out[1] = 2; out[2] = 3; return 3;             // a, b, c
    case '3': out[0] = 5; out[1] = 6; out[2] = 7; return 3;             // d, e, f
    case '4': out[0] = 8; out[1] = 9; return 2;                         // g, h
    case '5': out[0] = 10; out[1] = 11; out[2] = 12; return 3;          // j, k, l
    case '6': out[0] = 13; out[1] = 14; out[2] = 15; return 3;          // m, n, o
    case '7': out[0] = 16; out[1] = 17; out[2] = 18; out[3] = 19; return 4;  // p, q, r, s
    case '8': out[0] = 21; return 1;                                    // t
    case '9': out[0] = 22; out[1] = 23; out[2] = 24; out[3] = 25; return 4;  // w, x, y, z
    default: return 0;
  }
}

uint8_t nineKeyDigraphInitial(char d0, char d1) {
  if (d1 != '4') return 0;
  if (d0 == '2') return 4;   // ch
  if (d0 == '7') return 20;  // sh
  if (d0 == '9') return 26;  // zh
  return 0;
}

int expandAbbrInit(uint8_t iid, uint8_t out[2]) {
  out[0] = iid;
  if (iid == 25) { out[1] = 26; return 2; }  // z -> z, zh
  if (iid == 3) { out[1] = 4; return 2; }    // c -> c, ch
  if (iid == 19) { out[1] = 20; return 2; }  // s -> s, sh
  return 1;
}

enum ArcKind : uint8_t {
  kArcExact = 0,
  kArcFuzzy = 1,
  kArcPartialLast = 2,
  kArcInitial = 3,
  kArcSlip = 4,
};

size_t skipQuotes(std::string_view s, size_t pos) {
  while (pos < s.size() && s[pos] == '\'') ++pos;
  return pos;
}

std::string stripQuotes(std::string_view s) {
  std::string out;
  out.reserve(s.size());
  for (char c : s)
    if (c != '\'') out.push_back(c);
  return out;
}

}  // namespace

void PinyinLattice::init(const PinyinDict *dict, bool touch) {
  dict_ = dict;
  touch_ = touch;
  buildKeyboardModel();
  buildSlipMap();
  buildNineKeyMap();
  buildFuzzyMap();
}

void PinyinLattice::setTouch(bool touch) {
  if (touch_ == touch) return;
  touch_ = touch;
  buildKeyboardModel();
  buildSlipMap();
}

void PinyinLattice::setFuzzyMask(uint16_t mask) {
  if (fuzzyMask_ == mask && fuzzyBuilt_) return;
  fuzzyMask_ = mask;
  buildFuzzyMap();
}

void PinyinLattice::buildKeyboardModel() {
  static constexpr const char *kRows[3] = {"qwertyuiop", "asdfghjkl", "zxcvbnm"};
  const float indent[3] = {0.0f, touch_ ? 0.5f : 0.25f, touch_ ? 1.5f : 0.75f};
  const float rowPitch = touch_ ? (160.0f / 108.0f) : 1.0f;
  const float rSub = touch_ ? 0.021f : 0.0165f;
  const float rOmit = touch_ ? 0.0125f : 0.008f;
  const float rIns = touch_ ? 0.0042f : 0.0067f;
  const float rSwap = touch_ ? 0.0024f : 0.002f;

  cOmit_ = -std::log(rOmit);
  cInsert_ = -std::log(rIns);
  cSwap_ = -std::log(rSwap);
  const float cSub = -std::log(rSub);

  std::array<std::pair<float, float>, 26> pos{};
  for (int r = 0; r < 3; ++r) {
    for (int i = 0; kRows[r][i]; ++i) {
      pos[kRows[r][i] - 'a'] = {indent[r] + static_cast<float>(i), static_cast<float>(r) * rowPitch};
    }
  }

  for (int a = 0; a < 26; ++a) {
    nearKeys_[a].clear();
    std::array<float, 26> w{};
    float total = 0.0f;
    std::vector<std::pair<float, uint8_t>> ranked;
    for (int b = 0; b < 26; ++b) {
      if (a == b) continue;
      const float dx = pos[a].first - pos[b].first;
      const float dy = pos[a].second - pos[b].second;
      const float d2 = dx * dx + dy * dy;
      if (touch_) {
        w[b] = std::exp(-d2 / (2.0f * 0.55f * 0.55f)) + 1e-4f;
        if (d2 <= 1.85f * 1.85f) ranked.emplace_back(d2, static_cast<uint8_t>(b));
      } else {
        w[b] = d2 <= 1.25f * 1.25f ? 1.0f : 1e-3f;
        if (d2 <= 1.25f * 1.25f) ranked.emplace_back(d2, static_cast<uint8_t>(b));
      }
      total += w[b];
    }
    for (int b = 0; b < 26; ++b) {
      subCost_[a][b] = (a == b) ? 0.0f : (cSub - std::log(w[b] / total));
    }
    std::sort(ranked.begin(), ranked.end());
    for (size_t i = 0; i < ranked.size() && i < 6; ++i) nearKeys_[a].push_back(ranked[i].second);
  }
}

void PinyinLattice::buildSlipMap() {
  slipMap_.clear();
  if (!dict_ || !dict_->valid()) return;
  const uint16_t nSyl = dict_->syllableCount();
  slipMap_.reserve(4096);

  auto addSlip = [&](const std::string &typed, uint16_t targetId, float cost) {
    auto &vec = slipMap_[typed];
    for (auto &t : vec) {
      if (t.sylId == targetId) {
        t.cost = std::min(t.cost, cost);
        return;
      }
    }
    vec.push_back({targetId, cost});
  };

  for (uint16_t id = 1; id <= nSyl; ++id) {
    const std::string_view y = dict_->syllableText(id);
    const size_t len = y.size();
    // 1. Single-letter omission (never drop initial letter y[0]; len > 2 matches Rime's sebtype_corr).
    //    Phonetic confusions (z<->zh, c<->ch, s<->sh, n<->ng) are NOT given a special discount or insertion
    //    edge here when fuzzy pinyin is off (#779); enabled fuzzy pairs are handled by buildFuzzyMap().
    if (len > 2) {
      for (size_t i = 1; i < len; ++i) {
        std::string s;
        s.reserve(len - 1);
        s.append(y.substr(0, i));
        s.append(y.substr(i + 1));
        if (s != y) addSlip(s, id, cOmit_);
      }
    }
    // 2. Single-letter doubling
    for (size_t i = 0; i < len; ++i) {
      std::string s;
      s.reserve(len + 1);
      s.append(y.substr(0, i + 1));
      s.push_back(y[i]);
      s.append(y.substr(i + 1));
      if (s != y) addSlip(s, id, cInsert_);
    }
    // 3. Adjacent transposition
    for (size_t i = 0; i + 1 < len; ++i) {
      if (y[i] == y[i + 1]) continue;
      std::string s(y);
      std::swap(s[i], s[i + 1]);
      if (s != y) addSlip(s, id, cSwap_);
    }
  }
}

void PinyinLattice::buildFuzzyMap() {
  fuzzyStringMap_.clear();
  fuzzyBuilt_ = true;
  if (!dict_ || !dict_->valid() || fuzzyMask_ == 0) return;
  const uint16_t nSyl = dict_->syllableCount();
  fuzzyStringMap_.reserve(1024);

  for (uint16_t id = 1; id <= nSyl; ++id) {
    const SylEntry &e = dict_->syllable(id);
    const std::string_view s(e.text, e.len);

    // Collect typed initial variants that map TO canonical syllable `id` (including non-syllable spellings
    // such as "tin" -> "ting", "ten" -> "teng", "cua" -> "chua").
    std::vector<std::string> initVariants;
    initVariants.emplace_back(s);
    auto trySwapPrefix = [&](std::string_view from, std::string_view to) {
      if (s.starts_with(from)) {
        if (from.size() == 1 && (from[0] == 'z' || from[0] == 'c' || from[0] == 's') && s.size() >= 2 && s[1] == 'h')
          return;
        initVariants.push_back(std::string(to) + std::string(s.substr(from.size())));
      }
    };
    if (fuzzyMask_ & fuzzy::Z_ZH) {
      trySwapPrefix("z", "zh");
      trySwapPrefix("zh", "z");
    }
    if (fuzzyMask_ & fuzzy::C_CH) {
      trySwapPrefix("c", "ch");
      trySwapPrefix("ch", "c");
    }
    if (fuzzyMask_ & fuzzy::S_SH) {
      trySwapPrefix("s", "sh");
      trySwapPrefix("sh", "s");
    }
    if (fuzzyMask_ & fuzzy::L_N) {
      trySwapPrefix("l", "n");
      trySwapPrefix("n", "l");
    }
    if (fuzzyMask_ & fuzzy::F_H) {
      trySwapPrefix("f", "h");
      trySwapPrefix("h", "f");
    }
    if (fuzzyMask_ & fuzzy::R_L) {
      trySwapPrefix("r", "l");
      trySwapPrefix("l", "r");
    }
    if (fuzzyMask_ & fuzzy::K_G) {
      trySwapPrefix("k", "g");
      trySwapPrefix("g", "k");
    }

    // Apply final swaps to every initial variant
    std::vector<std::string> allVariants = initVariants;
    for (const std::string &v : initVariants) {
      auto addFinal = [&](std::string_view from, std::string_view to) {
        if (v.size() >= from.size() && std::string_view(v).ends_with(from)) {
          allVariants.push_back(v.substr(0, v.size() - from.size()) + std::string(to));
        }
      };
      const bool isIan = v.ends_with("ian") || v.ends_with("iang");
      const bool isUan = v.ends_with("uan") || v.ends_with("uang");
      if ((fuzzyMask_ & fuzzy::AN_ANG) && !isIan && !isUan) {
        addFinal("an", "ang");
        addFinal("ang", "an");
      }
      if (fuzzyMask_ & fuzzy::EN_ENG) {
        addFinal("en", "eng");
        addFinal("eng", "en");
      }
      if (fuzzyMask_ & fuzzy::IN_ING) {
        addFinal("in", "ing");
        addFinal("ing", "in");
      }
      if (fuzzyMask_ & fuzzy::IAN_IANG) {
        addFinal("ian", "iang");
        addFinal("iang", "ian");
      }
      if (fuzzyMask_ & fuzzy::UAN_UANG) {
        addFinal("uan", "uang");
        addFinal("uang", "uan");
      }
    }

    for (const std::string &typed : allVariants) {
      if (typed.empty() || typed == s) continue;
      auto &dst = fuzzyStringMap_[typed];
      if (std::ranges::none_of(dst, [id](const FuzzyTarget &ft) { return ft.sylId == id; })) {
        dst.push_back({id, kFuzzyCost});
      }
    }
  }
  buildNineKeyFuzzyMap();
}

void PinyinLattice::buildNineKeyMap() {
  sylBestUnigram_.clear();
  sylTrieExists_.clear();
  sylDigits_.clear();
  initBestUnigram_.fill(-15.0f);
  nineKeyExactMap_.clear();
  nineKeyPrefixMap_.clear();
  nineKeyPartialPrefixMap_.clear();
  if (!dict_ || !dict_->valid()) return;

  const uint16_t nSyl = dict_->syllableCount();
  sylBestUnigram_.assign(static_cast<size_t>(nSyl) + 1, -15.0f);
  sylTrieExists_.assign(static_cast<size_t>(nSyl) + 1, false);
  sylDigits_.resize(static_cast<size_t>(nSyl) + 1);

  for (uint16_t id = 1; id <= nSyl; ++id) {
    const std::string_view s = dict_->syllableText(id);
    std::string digits = toNineKeyDigits(s);
    if (digits.empty()) continue;
    sylDigits_[id] = digits;

    uint32_t target = 0;
    if (dict_->trieStep(0, id, target)) {
      sylTrieExists_[id] = true;
      const auto posts = dict_->postingsFor(target);
      if (!posts.empty()) {
        const uint32_t wid = postingWordId(posts[0]);
        sylBestUnigram_[id] = dict_->wordUnigram(wid) - postingReadingPenalty(posts[0]);
      } else {
        sylBestUnigram_[id] = -12.0f;
      }
      const uint8_t iid = dict_->syllable(id).initId;
      if (iid < initBestUnigram_.size()) {
        initBestUnigram_[iid] = std::max(initBestUnigram_[iid], sylBestUnigram_[id]);
      }
    }

    nineKeyExactMap_[digits].push_back(id);
    if (sylTrieExists_[id]) {
      for (size_t plen = 1; plen < digits.size(); ++plen) {
        nineKeyPrefixMap_[digits.substr(0, plen)].push_back(id);
      }
    }
  }

  // Precompute valid partial-syllable / single-letter prefixes (e.g. "h", "b", "c", "sh", "zho")
  // for every digit prefix so the sidebar and prefix-continuation locks work in O(1).
  std::unordered_map<std::string, float> partialBest;
  for (uint16_t id = 1; id <= nSyl; ++id) {
    if (!sylTrieExists_[id]) continue;
    const std::string_view s = dict_->syllableText(id);
    for (size_t plen = 1; plen < s.size(); ++plen) {
      const std::string_view pfx = s.substr(0, plen);
      const uint16_t exId = dict_->findSyllable(pfx);
      // Skip prefixes that are already common exact syllables (e.g. "xi", "ha", "a", "e", "o"),
      // while keeping rare 1-letter interjections (e.g. "m", "n") available as continuable prefixes.
      if (exId != 0 && exId < sylTrieExists_.size() && sylTrieExists_[exId] &&
          !(plen == 1 && sylBestUnigram_[exId] <= -9.0f)) {
        continue;
      }
      auto [it, ins] = partialBest.emplace(std::string(pfx), sylBestUnigram_[id]);
      if (!ins && sylBestUnigram_[id] > it->second) it->second = sylBestUnigram_[id];
    }
  }
  for (const auto &[pfx, bestUni] : partialBest) {
    const std::string dpfx = toNineKeyDigits(pfx);
    if (dpfx.empty()) continue;
    const auto [lo, hi] = dict_->syllablePrefixRange(pfx);
    if (lo <= hi) nineKeyPartialPrefixMap_[dpfx].push_back({pfx, lo, hi, bestUni});
  }
  for (auto &[_, vec] : nineKeyPartialPrefixMap_) {
    std::sort(vec.begin(), vec.end(), [](const NineKeyPartialPrefix &a, const NineKeyPartialPrefix &b) {
      if (std::abs(a.bestUni - b.bestUni) > 1e-4f) return a.bestUni > b.bestUni;
      return a.text < b.text;
    });
  }

  auto bySylQuality = [&](uint16_t a, uint16_t b) {
    if (sylTrieExists_[a] != sylTrieExists_[b]) return sylTrieExists_[a] > sylTrieExists_[b];
    if (sylBestUnigram_[a] != sylBestUnigram_[b]) return sylBestUnigram_[a] > sylBestUnigram_[b];
    return a < b;
  };
  for (auto &[_, vec] : nineKeyExactMap_) std::sort(vec.begin(), vec.end(), bySylQuality);
  for (auto &[_, vec] : nineKeyPrefixMap_) std::sort(vec.begin(), vec.end(), bySylQuality);
}

void PinyinLattice::buildNineKeyFuzzyMap() {
  nineKeyFuzzyMap_.clear();
  if (!dict_ || !dict_->valid() || fuzzyStringMap_.empty()) return;
  for (const auto &[typed, targets] : fuzzyStringMap_) {
    const std::string digits = toNineKeyDigits(typed);
    if (digits.empty()) continue;
    const auto exactIt = nineKeyExactMap_.find(digits);
    auto &dst = nineKeyFuzzyMap_[digits];
    for (const auto &ft : targets) {
      if (ft.sylId >= sylTrieExists_.size() || !sylTrieExists_[ft.sylId]) continue;
      if (exactIt != nineKeyExactMap_.end() &&
          std::ranges::find(exactIt->second, ft.sylId) != exactIt->second.end()) {
        continue;
      }
      auto existing = std::ranges::find_if(dst, [&](const FuzzyTarget &x) { return x.sylId == ft.sylId; });
      if (existing != dst.end()) {
        existing->cost = std::min(existing->cost, ft.cost);
      } else {
        dst.push_back(ft);
      }
    }
  }
  for (auto &[_, vec] : nineKeyFuzzyMap_) {
    std::sort(vec.begin(), vec.end(), [&](const FuzzyTarget &a, const FuzzyTarget &b) {
      const float sa = sylBestUnigram_[a.sylId] - a.cost;
      const float sb = sylBestUnigram_[b.sylId] - b.cost;
      return sa != sb ? sa > sb : a.sylId < b.sylId;
    });
  }
}

std::vector<std::vector<PinyinLattice::SylArc>> PinyinLattice::parseSyllables(std::string_view input,
                                                                              bool allowSlips) const {
  const size_t n = input.size();
  std::vector<std::vector<SylArc>> dag(n + 1);
  if (!dict_ || !dict_->valid() || n == 0) return dag;

  for (size_t pos = 0; pos < n; ++pos) {
    if (input[pos] == '\'') continue;
    // Find max span length without crossing '\'' (up to 7 chars for doubling slips)
    size_t maxLen = 0;
    while (pos + maxLen < n && maxLen < 7 && input[pos + maxLen] != '\'') ++maxLen;

    // 1. Exact & Fuzzy syllable arcs (len 1..6; fuzzyStringMap_ also matches fuzzy-only spellings like "tin" -> "ting")
    for (size_t len = 1; len <= std::min<size_t>(maxLen, 6); ++len) {
      const std::string_view sub = input.substr(pos, len);
      const uint16_t end = static_cast<uint16_t>(pos + len);
      const uint16_t nextP = static_cast<uint16_t>(skipQuotes(input, end));
      const uint16_t sid = dict_->findSyllable(sub);
      if (sid != 0) {
        dag[pos].push_back({static_cast<uint16_t>(pos), end, nextP, sid, 1, 0, dict_->syllable(sid).initId, 0.0f,
                            kArcExact, 0});
      }
      if (!fuzzyStringMap_.empty()) {
        std::string key(sub);
        if (auto it = fuzzyStringMap_.find(key); it != fuzzyStringMap_.end()) {
          for (const auto &ft : it->second) {
            if (ft.sylId == sid) continue;
            dag[pos].push_back({static_cast<uint16_t>(pos), end, nextP, ft.sylId, 1, 0,
                                dict_->syllable(ft.sylId).initId, ft.cost, kArcFuzzy, 0});
          }
        }
      }
    }

    // 2. Partial-last-syllable arc (only when reaching exact end of input with no trailing '\'').
    //    - For multi-letter spans (len 2..5): allowed whenever NOT an exact syllable. When the span can also
    //      be split into two exact syllables (e.g. "tia" = ti+a, "xio" = xi+o, "yua" = yu+a), add an extra cost
    //      so real multi-syllable words like "xuexio"->"学习哦" / "quyua"->"区域啊" beat forced partial compounds
    //      ("血胸"/"屈原") while common unfinished syllables ("tia"->"天", "xua"->"选", "jintiantia"->"今天天",
    //      "womenqua"->"我们全") still beat awkward split readings ("提啊"/"去啊").
    //    - For 1-letter spans (including exact 1-letter syllables m/n/a/e/o): allow prefix range when longer
    //      syllables start with it, so "wom"->"我们", "shenm"->"什么", "bann"->"半年", "nae"->"哪儿", "faa"->"法案"
    //      work (buildWordLattice restricts exact-1-letter partial-last to multi-syllable words; exact vowels
    //      a/e/o pay a modest extra cost so exact vowel splits compete fairly against partial-last compounds).
    if (pos + maxLen == n && maxLen >= 1 && maxLen <= 5) {
      const std::string_view sub = input.substr(pos, maxLen);
      const uint16_t exactId = dict_->findSyllable(sub);
      bool canSplitExact = false;
      if (exactId == 0 && maxLen >= 2) {
        for (size_t k = 1; k < maxLen; ++k) {
          if (dict_->findSyllable(sub.substr(0, k)) != 0 && dict_->findSyllable(sub.substr(k)) != 0) {
            canSplitExact = true;
            break;
          }
        }
      }
      if (exactId == 0 || maxLen == 1) {
        const auto [lo, hi] = dict_->syllablePrefixRange(sub);
        if (lo <= hi && (exactId == 0 || lo < hi)) {
          float cost = kPartialLastCost;
          if (canSplitExact) {
            cost += 3.0f;
          } else if (maxLen == 1 && exactId != 0 && sub[0] != 'm' && sub[0] != 'n') {
            cost += 1.5f;
          }
          dag[pos].push_back({static_cast<uint16_t>(pos), static_cast<uint16_t>(n), static_cast<uint16_t>(n), exactId,
                              lo, hi, initialIdOf(sub), cost, kArcPartialLast, 0});
        }
      }
    }

    // 3. Initial arcs (for abbreviations like zd, wm, chsh): greedy zh/ch/sh digraph or single consonant/vowel
    {
      const bool isDigraph = maxLen >= 2 && input[pos + 1] == 'h' &&
                             (input[pos] == 'z' || input[pos] == 'c' || input[pos] == 's');
      const size_t initLen = isDigraph ? 2 : 1;
      const uint8_t iid = initialIdOf(input.substr(pos, initLen));
      if (iid != 0) {
        const uint16_t end = static_cast<uint16_t>(pos + initLen);
        const uint16_t nextP = static_cast<uint16_t>(skipQuotes(input, end));
        dag[pos].push_back(
            {static_cast<uint16_t>(pos), end, nextP, 0, 1, 0, iid, 0.0f, kArcInitial, 0});
      }
    }

    // 4. Pass 2 Slip arcs (omission, doubling, swap, and 1-char QWERTY spatial substitution)
    if (allowSlips) {
      for (size_t len = 1; len <= maxLen; ++len) {
        const std::string_view sub = input.substr(pos, len);
        if (len == 1 && dict_->findSyllable(sub) != 0) continue;
        const uint16_t end = static_cast<uint16_t>(pos + len);
        const uint16_t nextP = static_cast<uint16_t>(skipQuotes(input, end));
        std::unordered_map<uint16_t, float> bestSlip;

        // Omission / doubling / transposition from precomputed slipMap_
        if (auto it = slipMap_.find(std::string(sub)); it != slipMap_.end()) {
          for (const auto &st : it->second) {
            auto [bit, ins] = bestSlip.emplace(st.sylId, st.cost);
            if (!ins && st.cost < bit->second) bit->second = st.cost;
          }
        }

        // Spatial 1-char substitution (len 2..6)
        if (len >= 2 && len <= 6) {
          std::string cand(sub);
          for (size_t k = 0; k < len; ++k) {
            const char orig = sub[k];
            if (orig < 'a' || orig > 'z') continue;
            const int typedIdx = orig - 'a';
            for (uint8_t aimedIdx : nearKeys_[typedIdx]) {
              cand[k] = static_cast<char>('a' + aimedIdx);
              const uint16_t tid = dict_->findSyllable(cand);
              if (tid != 0 && dict_->syllableText(tid) != sub) {
                const float cost = subCost_[aimedIdx][typedIdx];
                auto [bit, ins] = bestSlip.emplace(tid, cost);
                if (!ins && cost < bit->second) bit->second = cost;
              }
            }
            cand[k] = orig;
          }
        }

        std::vector<std::pair<uint16_t, float>> sortedSlips(bestSlip.begin(), bestSlip.end());
        std::sort(sortedSlips.begin(), sortedSlips.end(),
                  [](const auto &a, const auto &b) { return a.first < b.first; });
        for (const auto &[tid, cost] : sortedSlips) {
          dag[pos].push_back({static_cast<uint16_t>(pos), end, nextP, tid, 1, 0, dict_->syllable(tid).initId, cost,
                              kArcSlip, 1});
        }
      }
    }
  }
  return dag;
}

std::vector<std::vector<PinyinLattice::WordArc>> PinyinLattice::buildWordLattice(
    std::string_view input, const std::vector<std::vector<SylArc>> &sylDag, const UserStore *store, bool allowSlips,
    uint8_t maxWordEdits, bool correctionsOnly, uint32_t prevWordId) const {
  const size_t n = input.size();
  std::vector<std::vector<WordArc>> lattice(n + 1);
  if (!dict_ || !dict_->valid() || n == 0) return lattice;

  const size_t start0 = skipQuotes(input, 0);

  // Track which byte positions are reachable from start0 so we only expand valid positions
  std::vector<bool> reachable(n + 1, false);
  reachable[start0] = true;
  for (size_t pos = start0; pos < n; ++pos) {
    if (!reachable[pos]) continue;
    for (const auto &sa : sylDag[pos]) {
      if (sa.nextPos <= n) reachable[sa.nextPos] = true;
    }
    if (pos + 1 <= n && sylDag[pos].empty()) reachable[skipQuotes(input, pos + 1)] = true;
  }

  // Track positions strictly inside a valid exact syllable so non-initial abbreviations cannot
  // cheaply split an exact full syllable (e.g. "shui xi n g" competing with "shui xing").
  std::vector<bool> insideExactSyl(n + 1, false);
  for (size_t pos = start0; pos < n; ++pos) {
    for (const auto &sa : sylDag[pos]) {
      if (sa.kind == kArcExact && sa.end > pos + 1) {
        for (size_t k = pos + 1; k < sa.end && k <= n; ++k) insideExactSyl[k] = true;
      }
    }
  }

  const std::string compact = stripQuotes(input);
  const bool isCommonSingleSyl = isCommonExactSingleSyllable(sylDag, start0, n);

  // Helper to append a word arc avoiding exact duplicates at same (start, end, text)
  auto addArc = [&](size_t pos, WordArc arc) {
    auto &vec = lattice[pos];
    for (auto &ex : vec) {
      if (ex.end == arc.end && ex.text == arc.text) {
        const float exVal = ex.unigram - ex.extraCost + ex.userBonus;
        const float nwVal = arc.unigram - arc.extraCost + arc.userBonus;
        if (nwVal > exVal || (arc.learned && !ex.learned)) ex = std::move(arc);
        return;
      }
    }
    vec.push_back(std::move(arc));
  };

  // 1. Static Trie DFS walk + UserStore exact lookup from every reachable position
  struct WalkFrame {
    uint32_t trieTarget;
    size_t pos;
    uint8_t depth;
    uint8_t edits;
    float cost;
    bool exactFull;
    std::string preedit;
    std::string code;
  };
  std::vector<WalkFrame> stack;
  stack.reserve(64);

  for (size_t startPos = start0; startPos < n; ++startPos) {
    if (!reachable[startPos] || input[startPos] == '\'') continue;

    // 1a. Trie walk
    stack.clear();
    stack.push_back({0, startPos, 0, 0, 0.0f, true, {}, {}});
    while (!stack.empty()) {
      WalkFrame f = std::move(stack.back());
      stack.pop_back();
      if (f.pos >= n || f.depth >= kMaxWordSyls) continue;
      if (f.trieTarget & kTrieLeafBit) continue;

      for (const auto &sa : sylDag[f.pos]) {
        if (sa.kind == kArcInitial) continue;
        if (sa.kind == kArcSlip && (!allowSlips || f.edits + sa.edits > maxWordEdits)) continue;
        // Allow up to maxWordEdits inside a single multi-char word (1 for normal typing, 2 for correctionsOnly).
        const uint8_t nextEdits = static_cast<uint8_t>(f.edits + sa.edits);
        const uint8_t nextDepth = static_cast<uint8_t>(f.depth + 1);

        if (sa.kind == kArcPartialLast) {
          // In correctionsOnly, allow partial-last only on clean (0-edit) paths so real partial-last inputs
          // (b, chunj, buh, muq, ranh) parse with hasSlip=false without slip+partial hybrids (xar->夏日, bsb->爸爸).
          if (correctionsOnly && f.edits > 0) continue;
          // For 1-letter exact syllables (m/n/a/e/o), only allow partial-last expansion inside
          // multi-syllable words (e.g. wom->我们, shenm->什么) so standalone a/e/o stay exact.
          if (sa.sylId != 0 && nextDepth == 1) continue;
          // Range scan in trie for partial last syllable [loSyl, hiSyl]
          struct PartialHit {
            float uni;
            float pen;
            uint32_t wordId;
            uint16_t sylId;
          };
          std::vector<PartialHit> hits;
          dict_->trieRange(f.trieTarget, sa.loSyl, sa.hiSyl, [&](uint16_t sid, uint32_t tgt) {
            if (sid == sa.sylId) return;
            const auto posts = dict_->postingsFor(tgt);
            const size_t cap = nextDepth == 1 ? 4 : 3;
            for (size_t i = 0; i < posts.size() && i < cap; ++i) {
              const uint32_t wid = postingWordId(posts[i]);
              hits.push_back({dict_->wordUnigram(wid), postingReadingPenalty(posts[i]), wid, sid});
            }
          });
          if (!hits.empty()) {
            std::sort(hits.begin(), hits.end(), [](const PartialHit &a, const PartialHit &b) {
              const float sa = a.uni - a.pen;
              const float sb = b.uni - b.pen;
              if (sa != sb) return sa > sb;
              return a.wordId != b.wordId ? a.wordId < b.wordId : a.sylId < b.sylId;
            });
            const size_t keep = nextDepth == 1 ? kMaxSinglePostings : kMaxMultiPostings;
            const std::string_view rawSpan = input.substr(sa.start, sa.end - sa.start);
            const std::string pre = f.preedit.empty() ? std::string(rawSpan) : (f.preedit + " " + std::string(rawSpan));
            const float partialExtra =
                (nextDepth == 1 && startPos > start0 && rawSpan.size() == 1)
                    ? 5.0f
                    : (startPos > start0 && rawSpan.size() == 1 && insideExactSyl[sa.start] ? 4.5f : 0.0f);
            for (size_t i = 0; i < hits.size() && i < keep; ++i) {
              const std::string_view sylTxt = dict_->syllableText(hits[i].sylId);
              const std::string code = f.code.empty() ? std::string(sylTxt) : (f.code + " " + std::string(sylTxt));
              const uint32_t bgWid = (nextDepth == 1 && hits[i].pen > 0.5f) ? UINT32_MAX : hits[i].wordId;
              addArc(startPos,
                     {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, bgWid, dict_->wordText(hits[i].wordId),
                      pre, code, hits[i].uni, f.cost + sa.cost + hits[i].pen + partialExtra, 0.0f, nextDepth, nextEdits,
                      nextDepth > 1, false, false, false});
            }
          }
          continue;
        }

        // Exact, Fuzzy, or Slip syllable
        uint32_t nextTarget = 0;
        if (!dict_->trieStep(f.trieTarget, sa.sylId, nextTarget)) continue;

        const std::string_view rawSpan = input.substr(sa.start, sa.end - sa.start);
        const std::string_view sylTxt = dict_->syllableText(sa.sylId);
        std::string nextPre = f.preedit.empty() ? std::string(rawSpan) : (f.preedit + " " + std::string(rawSpan));
        std::string nextCode = f.code.empty() ? std::string(sylTxt) : (f.code + " " + std::string(sylTxt));
        const bool nextExact = f.exactFull && (sa.kind == kArcExact);
        const float nextCost = f.cost + sa.cost;

        const auto posts = dict_->postingsFor(nextTarget);
        const size_t cap =
            correctionsOnly ? (nextDepth == 1 ? 6 : 4) : (nextDepth == 1 ? kMaxSinglePostings : kMaxMultiPostings);
        for (size_t i = 0; i < posts.size() && i < cap; ++i) {
          const uint32_t wid = postingWordId(posts[i]);
          const float uni = dict_->wordUnigram(wid);
          const float rpen = postingReadingPenalty(posts[i]);
          // Do not apply primary-reading word bigrams (e.g. P(和|prev), P(了|prev)) to a single character
          // accessed via a secondary/rare reading (e.g. 和/huo, 了/liao, 的/di, 都/du).
          const uint32_t bgWid = (nextDepth == 1 && rpen > 0.5f) ? UINT32_MAX : wid;
          addArc(startPos,
                 {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, bgWid, dict_->wordText(wid), nextPre, nextCode,
                  uni, nextCost + rpen, 0.0f, nextDepth, nextEdits, nextDepth > 1, false, nextExact, false});
        }
        // Admit up to 4 additional context-bigram-matched postings beyond `cap` at pos=start0 so contextually
        // predicted lower-unigram homophones can enter the lattice before zh_lm runs (#815).
        if (startPos == start0 && prevWordId != UINT32_MAX && !correctionsOnly && posts.size() > cap) {
          const size_t scanEnd = std::min<size_t>(posts.size(), cap + 32);
          size_t addedBg = 0;
          for (size_t i = cap; i < scanEnd && addedBg < 4; ++i) {
            const uint32_t wid = postingWordId(posts[i]);
            const float rpen = postingReadingPenalty(posts[i]);
            const uint32_t bgWid = (nextDepth == 1 && rpen > 0.5f) ? UINT32_MAX : wid;
            if (bgWid == UINT32_MAX) continue;
            const float uni = dict_->wordUnigram(wid);
            if (contextBigramBonus(prevWordId, bgWid, uni) <= 0.0f) continue;
            addArc(startPos,
                   {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, bgWid, dict_->wordText(wid), nextPre, nextCode,
                    uni, nextCost + rpen, 0.0f, nextDepth, nextEdits, nextDepth > 1, false, nextExact, false});
            ++addedBg;
          }
        }

        // Continue walking deeper if internal node
        if (!(nextTarget & kTrieLeafBit) && nextDepth < kMaxWordSyls && sa.nextPos < n) {
          // Prune slip explosion while allowing up to maxWordEdits inside multi-syllable words
          if (nextEdits <= maxWordEdits) {
            stack.push_back({nextTarget, sa.nextPos, nextDepth, nextEdits, nextCost, nextExact, std::move(nextPre),
                             std::move(nextCode)});
          }
        }
      }
    }

    // 1b. UserStore exact syllable matches (arbitrary length, pruned by UserStore::hasCodePrefix in O(1))
    if (store) {
      struct UserFrame {
        size_t pos;
        uint32_t trieTarget;
        uint8_t depth;
        uint8_t edits;
        float cost;
        float minSylUni;
        bool exactFull;
        std::string preedit;
        std::string code;
      };
      std::vector<UserFrame> ustack;
      ustack.push_back({startPos, 0, 0, 0, 0.0f, 0.0f, true, {}, {}});
      while (!ustack.empty()) {
        UserFrame uf = std::move(ustack.back());
        ustack.pop_back();
        if (uf.pos >= n || uf.depth >= 32) continue;
        for (const auto &sa : sylDag[uf.pos]) {
          if (sa.kind != kArcExact && sa.kind != kArcFuzzy &&
              !(allowSlips && sa.kind == kArcSlip && uf.edits + sa.edits <= maxWordEdits)) {
            continue;
          }
          const uint8_t nextEdits = static_cast<uint8_t>(uf.edits + sa.edits);
          const std::string_view sylTxt = dict_->syllableText(sa.sylId);
          std::string nextCode = uf.code.empty() ? std::string(sylTxt) : (uf.code + " " + std::string(sylTxt));
          if (!store->hasCodePrefix(nextCode)) continue;
          uint32_t nextTrie = UINT32_MAX;
          if (uf.trieTarget != UINT32_MAX && !(uf.trieTarget & kTrieLeafBit)) {
            if (!dict_->trieStep(uf.trieTarget, sa.sylId, nextTrie)) nextTrie = UINT32_MAX;
          }
          const float sylUni =
              (sa.sylId < sylBestUnigram_.size()) ? sylBestUnigram_[sa.sylId] : -12.0f;
          const float nextMinSylUni = uf.depth == 0 ? sylUni : std::min(uf.minSylUni, sylUni);
          const uint8_t nextDepth = static_cast<uint8_t>(uf.depth + 1);
          const std::string_view rawSpan = input.substr(sa.start, sa.end - sa.start);
          std::string nextPre = uf.preedit.empty() ? std::string(rawSpan) : (uf.preedit + " " + std::string(rawSpan));
          const bool nextExact = uf.exactFull && (sa.kind == kArcExact);
          const bool isFullSpan = (startPos == start0 && sa.nextPos == n);
          const auto matches = store->lookupExact(nextCode);
          for (size_t mi = 0; mi < matches.size(); ++mi) {
            const auto &um = matches[mi];
            const float rankTie = -static_cast<float>(mi) * 0.01f;
            uint32_t dictWid = UINT32_MAX;
            float dictUni = 0.0f;
            bool inDict = false;
            if (nextTrie != UINT32_MAX) {
              for (uint32_t packed : dict_->postingsFor(nextTrie)) {
                const uint32_t wid = postingWordId(packed);
                if (dict_->wordText(wid) == um.text) {
                  const float rpen = postingReadingPenalty(packed);
                  dictUni = dict_->wordUnigram(wid) - rpen;
                  dictWid = (nextDepth == 1 && rpen > 0.5f) ? UINT32_MAX : wid;
                  inDict = true;
                  break;
                }
              }
            }
            float baseUni = -2.0f;
            float bonus = 0.0f;
            if (isFullSpan) {
              bonus = (um.myWord ? kMyWordBonus : um.learned ? kLearnedBonus : kUserWordBonus) + rankTie;
            } else {
              // Anchor sub-span learned/user arcs to dictionary unigram scale with a modest preference
              // boost so a learned prefix (e.g. 水洗 or 身) never overwhelms real full-span dictionary words.
              const float oovUni = std::clamp(nextMinSylUni - 2.5f, -14.0f, -6.0f);
              baseUni = inDict ? dictUni : oovUni;
              const float freqBoost =
                  (um.learned && !um.myWord)
                      ? std::min(1.0f, 0.25f * std::log1p(static_cast<float>(std::max(um.commits, 0))))
                      : 0.0f;
              bonus = (um.myWord ? kSubSpanMyWordBonus
                                 : um.learned ? (kSubSpanLearnedBase + freqBoost) : kSubSpanUserWordBonus) +
                      rankTie;
            }
            addArc(startPos, {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, dictWid, um.text, nextPre, nextCode,
                              baseUni, uf.cost + sa.cost, bonus, nextDepth, nextEdits, nextDepth > 1, um.learned,
                              nextExact, false});
          }
          if (nextDepth < 32 && sa.nextPos < n) {
            ustack.push_back({sa.nextPos, nextTrie, nextDepth, nextEdits, uf.cost + sa.cost, nextMinSylUni, nextExact,
                              std::move(nextPre), std::move(nextCode)});
          }
        }
      }
    }

    // 2. Abbreviation Index (2..4 consecutive Initial arcs) — also enabled in correctionsOnly (matching
    //    Rime's sebtype_corr abbrev algebra) so abbreviations parse with 0 slips instead of bogus typo fixes.
    {
      struct AbbrFrame {
        size_t pos;
        uint8_t len;
        uint8_t inits[4];
        std::string preedit;
      };
      std::vector<AbbrFrame> astack;
      astack.push_back({startPos, 0, {}, {}});
      while (!astack.empty()) {
        AbbrFrame af = std::move(astack.back());
        astack.pop_back();
        if (af.pos >= n || af.len >= 4) continue;
        for (const auto &sa : sylDag[af.pos]) {
          if (sa.kind != kArcInitial) continue;
          AbbrFrame nxt = af;
          nxt.inits[nxt.len++] = sa.initId;
          const std::string_view rawSpan = input.substr(sa.start, sa.end - sa.start);
          nxt.preedit = af.preedit.empty() ? std::string(rawSpan) : (af.preedit + " " + std::string(rawSpan));
          nxt.pos = sa.nextPos;

          if (nxt.len >= 2) {
            // Single-letter z/c/s initials also abbreviate zh/ch/sh syllables (e.g. "zd" -> 知道),
            // while typed digraphs ch/sh/zh match only themselves ("chsh" -> 城市).
            auto expandInit = [](uint8_t iid, uint8_t out[2]) -> int {
              out[0] = iid;
              if (iid == 25) { out[1] = 26; return 2; }  // z -> z, zh
              if (iid == 3) { out[1] = 4; return 2; }    // c -> c, ch
              if (iid == 19) { out[1] = 20; return 2; }  // s -> s, sh
              return 1;
            };
            uint8_t opts[4][2] = {};
            int cnt[4] = {};
            for (int i = 0; i < nxt.len; ++i) cnt[i] = expandInit(nxt.inits[i], opts[i]);
            const int totalCombos = cnt[0] * (nxt.len > 1 ? cnt[1] : 1) * (nxt.len > 2 ? cnt[2] : 1) *
                                    (nxt.len > 3 ? cnt[3] : 1);
            for (int combo = 0; combo < totalCombos; ++combo) {
              uint8_t seq[4] = {};
              int rem = combo;
              for (int i = 0; i < nxt.len; ++i) {
                seq[i] = opts[i][rem % cnt[i]];
                rem /= cnt[i];
              }
              const uint32_t key = packAbbrKey(seq, nxt.len);
              const auto wids = dict_->abbrLookup(key);
              const size_t cap = std::min<size_t>(wids.size(), 6);
              const float splitExtra = (startPos > start0 && insideExactSyl[startPos]) ? kMidAbbrSplitExtra : 0.0f;
              const float abbrCost = (nxt.len >= 3 ? 2.0f : kAbbrPenalty) + splitExtra;
              for (size_t i = 0; i < cap; ++i) {
                const uint32_t wid = wids[i];
                addArc(startPos, {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, wid, dict_->wordText(wid),
                                  nxt.preedit, nxt.preedit, dict_->wordUnigram(wid), abbrCost, 0.0f, nxt.len, 0,
                                  true, false, false, false});
              }
              // Only apply UserStore abbreviation matches across the FULL span (matching 9-key), and avoid
              // pinning non-MyWord learned abbreviations ahead of common exact single syllables (e.g. de/an).
              if (store && startPos == start0 && sa.nextPos == n) {
                const auto amatches = store->lookupAbbr(key);
                for (size_t mi = 0; mi < amatches.size(); ++mi) {
                  const auto &um = amatches[mi];
                  const float rankTie = -static_cast<float>(mi) * 0.01f;
                  if (isCommonSingleSyl && !um.myWord) {
                    const float bonus = (um.learned ? kSubSpanLearnedBase : kSubSpanUserWordBonus) + rankTie;
                    addArc(startPos, {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, UINT32_MAX, um.text,
                                      nxt.preedit, um.code, -11.0f, abbrCost, bonus, nxt.len, 0, true, false, false,
                                      false});
                  } else {
                    const float bonus =
                        (um.myWord ? kMyWordBonus : um.learned ? kLearnedBonus : kUserWordBonus) + rankTie;
                    addArc(startPos, {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, UINT32_MAX, um.text,
                                      nxt.preedit, um.code, -2.0f, 0.2f, bonus, nxt.len, 0, true, um.learned, false,
                                      false});
                  }
                }
              }
            }
          }
          if (nxt.len < 4 && nxt.pos < n) astack.push_back(std::move(nxt));
        }
      }
    }

    // 3. Fallback single-char initial arc (for orphan single-letter initial like 'd' in 'dhao' or 'z' alone)
    if (lattice[startPos].empty()) {
      for (const auto &sa : sylDag[startPos]) {
        if (sa.kind != kArcInitial) continue;
        const std::string_view rawSpan = input.substr(sa.start, sa.end - sa.start);
        const auto [lo, hi] = dict_->syllablePrefixRange(rawSpan);
        if (lo <= hi) {
          float bestEff = -1e9f;
          uint32_t bestWid = UINT32_MAX;
          uint16_t bestSid = 0;
          dict_->trieRange(0, lo, hi, [&](uint16_t sid, uint32_t tgt) {
            const auto posts = dict_->postingsFor(tgt);
            if (!posts.empty()) {
              const uint32_t wid = postingWordId(posts[0]);
              const float eff = dict_->wordUnigram(wid) - postingReadingPenalty(posts[0]);
              if (eff > bestEff) bestEff = eff, bestWid = wid, bestSid = sid;
            }
          });
          if (bestWid != UINT32_MAX) {
            addArc(startPos,
                   {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, bestWid, dict_->wordText(bestWid),
                    std::string(rawSpan), std::string(dict_->syllableText(bestSid)), bestEff, 7.5f, 0.0f, 1, 0, false,
                    false, false, false});
          }
        }
      }
    }

    // 4. Guaranteed full-span coverage (#563): raw ASCII passthrough if no arc leaves startPos
    if (lattice[startPos].empty()) {
      const uint16_t end = static_cast<uint16_t>(startPos + 1);
      const uint16_t nextP = static_cast<uint16_t>(skipQuotes(input, end));
      const std::string ch(1, input[startPos]);
      addArc(startPos, {static_cast<uint16_t>(startPos), end, nextP, UINT32_MAX, ch, ch, ch, -15.0f,
                        kPassthroughPenalty, 0.0f, 1, 0, false, false, false, true});
    }
  }

  // 5. Full-span custom codes (My words like qqzz -> sebword) & Pinned Han shortcuts (d->的, ig->一个, umu->有没有)
  if (!correctionsOnly && !compact.empty()) {
    if (store) {
      const auto customMatches = store->lookupCustomCode(compact);
      for (size_t mi = 0; mi < customMatches.size(); ++mi) {
        const auto &um = customMatches[mi];
        const float rankTie = -static_cast<float>(mi) * 0.01f;
        const float bonus = (um.myWord ? kMyWordBonus : kUserWordBonus) + rankTie;
        addArc(start0, {static_cast<uint16_t>(start0), static_cast<uint16_t>(n), static_cast<uint16_t>(n), UINT32_MAX,
                        um.text, compact, um.code, -2.0f, 0.0f, bonus, 1, 0, true, um.learned, true, false});
      }
    }
    for (const auto &lm : dict_->lookupLatin(compact)) {
      if (lm.kind == 2) {  // Pinned Han shortcut
        addArc(start0, {static_cast<uint16_t>(start0), static_cast<uint16_t>(n), static_cast<uint16_t>(n), UINT32_MAX,
                        std::string(lm.text), compact, compact, lm.score, 0.0f, 6.0f, 1, 0, true, false, true, false});
      } else if (lm.kind == 1 && lm.score >= kCuratedLatnMinScore) {
        // Curated CN-EN hybrid (T恤, A股, B超, U盘) & curated ASCII (WiFi, KTV) (#804); leave lower-scored
        // auto-imported CC-CEDICT entries (-4.0) on the trailing auxiliary path so they never hijack Han words.
        const bool hasHan = std::ranges::any_of(utf8Codepoints(lm.text), isHan);
        const float latnCost = hasHan ? kCnEnHybridCost : kCnEnAsciiCost;
        WordArc arc{static_cast<uint16_t>(start0), static_cast<uint16_t>(n), static_cast<uint16_t>(n), UINT32_MAX,
                    std::string(lm.text), compact, {}, lm.score, latnCost, 0.0f, 1, 0, true, false, false, false};
        arc.isLatin = true;
        addArc(start0, std::move(arc));
      }
    }
  }

  // 6. Synthetic `个`-split verb-object arc (3..4 full syllables with interior `ge`, #484: jiangeshen -> 健个身)
  const uint16_t geId = dict_->findSyllable("ge");
  if (!correctionsOnly && geId != 0 && n >= 6 && n <= 24) {
    struct SylSeq {
      size_t pos;
      std::vector<uint16_t> sids;
      std::string preedit;
    };
    std::vector<SylSeq> seqs;
    seqs.push_back({start0, {}, {}});
    std::vector<SylSeq> full34;
    while (!seqs.empty()) {
      SylSeq cur = std::move(seqs.back());
      seqs.pop_back();
      if (cur.pos == n) {
        if (cur.sids.size() == 3 || cur.sids.size() == 4) full34.push_back(std::move(cur));
        continue;
      }
      if (cur.sids.size() >= 4) continue;
      for (const auto &sa : sylDag[cur.pos]) {
        if (sa.kind != kArcExact) continue;
        SylSeq nxt = cur;
        nxt.pos = sa.nextPos;
        nxt.sids.push_back(sa.sylId);
        const std::string_view rawSpan = input.substr(sa.start, sa.end - sa.start);
        nxt.preedit = cur.preedit.empty() ? std::string(rawSpan) : (cur.preedit + " " + std::string(rawSpan));
        seqs.push_back(std::move(nxt));
      }
    }
    for (const auto &seq : full34) {
      for (size_t i = 1; i + 1 < seq.sids.size(); ++i) {
        if (seq.sids[i] != geId) continue;
        // Walk trie with seq.sids excluding index i
        uint32_t target = 0;
        bool ok = true;
        for (size_t j = 0; j < seq.sids.size(); ++j) {
          if (j == i) continue;
          if ((target & kTrieLeafBit) || !dict_->trieStep(target, seq.sids[j], target)) {
            ok = false;
            break;
          }
        }
        if (!ok) continue;
        const auto posts = dict_->postingsFor(target);
        const size_t cap = std::min<size_t>(posts.size(), 10);
        for (size_t p = 0; p < cap; ++p) {
          const uint32_t wid = postingWordId(posts[p]);
          if (dict_->wordCharLen(wid) != seq.sids.size() - 1) continue;
          const std::string baseText = dict_->wordText(wid);
          const auto cps = utf8Codepoints(baseText);
          if (cps.size() != seq.sids.size() - 1) continue;
          // Skip non-verb function/adjective prefixes that never undergo V-个-O splitting (e.g. 不叫->不个叫, 大都->大个都)
          static constexpr char32_t kNonVerbStart[] = {
              U'不', U'没', U'很', U'太', U'最', U'更', U'都', U'就', U'也', U'才', U'再', U'又', U'还', U'已', U'大', U'小', U'这', U'那',
          };
          if (std::ranges::find(kNonVerbStart, cps[0]) != std::end(kNonVerbStart)) continue;
          std::string splitText;
          for (size_t k = 0; k < cps.size(); ++k) {
            if (k == i) splitText += "个";
            appendUtf8(cps[k], splitText);
          }
          std::string code;
          for (uint16_t sid : seq.sids) {
            if (!code.empty()) code += ' ';
            code += dict_->syllableText(sid);
          }
          const float uni = dict_->wordUnigram(wid);
          const float pen = postingReadingPenalty(posts[p]) + 0.35f;
          addArc(start0, {static_cast<uint16_t>(start0), static_cast<uint16_t>(n), static_cast<uint16_t>(n), UINT32_MAX,
                          std::move(splitText), seq.preedit, std::move(code), uni, pen, 0.0f,
                          static_cast<uint8_t>(seq.sids.size()), 0, true, false, true, false});
        }
      }
    }
  }

  return lattice;
}

float PinyinLattice::contextBigramBonus(uint32_t prevWordId, uint32_t wordId, float unigram) const {
  if (!dict_ || prevWordId == UINT32_MAX || wordId == UINT32_MAX) return 0.0f;
  if (auto bg = dict_->bigramLogProb(prevWordId, wordId)) {
    const float gain = *bg - unigram;
    if (gain > 0.0f) return std::min(kContextBigramMaxBonus, kContextBigramWeight * gain);
  }
  return 0.0f;
}

std::vector<DecodedCandidate> PinyinLattice::runViterbiNBest(std::string_view input,
                                                             const std::vector<std::vector<WordArc>> &arcs, int kBest,
                                                             int maxEdits, bool requireEdit,
                                                             uint32_t prevWordId) const {
  const size_t n = input.size();
  const size_t start0 = skipQuotes(input, 0);

  struct State {
    float score = -std::numeric_limits<float>::infinity();
    uint32_t prevWordId = UINT32_MAX;
    int prevPos = -1;
    int prevStateIdx = -1;
    int arcIdx = -1;
    uint8_t edits = 0;
    uint8_t prevSylCount = 0;
  };

  // Forward Viterbi: at each pos, keep top kBeamWidth states
  std::vector<std::vector<State>> dp(n + 1);
  dp[start0].push_back({0.0f, prevWordId, -1, -1, -1, 0, 0});

  auto arcTransitionScore = [&](const State &st, const WordArc &arc) -> float {
    float lm = arc.unigram;
    bool backedOff = false;
    if (st.prevPos >= 0) {
      if (st.prevWordId != UINT32_MAX && arc.wordId != UINT32_MAX) {
        if (auto bg = dict_->bigramLogProb(st.prevWordId, arc.wordId)) lm = *bg;
        else {
          lm = arc.unigram - kBackoffPenalty;
          backedOff = true;
        }
      } else {
        lm = arc.unigram - kBackoffPenalty;
        backedOff = true;
      }
    } else if (st.prevWordId != UINT32_MAX && arc.wordId != UINT32_MAX) {
      lm += contextBigramBonus(st.prevWordId, arc.wordId, arc.unigram);
    }
    if (backedOff && st.prevSylCount == 1 && arc.sylCount == 1) lm -= kSingleCharBackoffPenalty;
    return lm - kWordPenalty - arc.extraCost + arc.userBonus;
  };

  const bool unlimitedEdits = (maxEdits < 0);
  const int beamCap = unlimitedEdits ? 8 : kBeamWidth;
  for (size_t pos = start0; pos < n; ++pos) {
    if (dp[pos].empty()) continue;
    // Prune dp[pos] to top beamCap distinct states (ignoring edits when unlimitedEdits is set)
    if (dp[pos].size() > static_cast<size_t>(beamCap)) {
      std::stable_sort(dp[pos].begin(), dp[pos].end(), [](const State &a, const State &b) { return a.score > b.score; });
      std::vector<State> pruned;
      pruned.reserve(beamCap);
      for (const auto &s : dp[pos]) {
        bool dup = false;
        for (const auto &p : pruned) {
          if (p.prevWordId == s.prevWordId &&
              (p.prevWordId != UINT32_MAX || (p.prevSylCount == 1) == (s.prevSylCount == 1)) &&
              (unlimitedEdits || p.edits == s.edits)) {
            dup = true;
            break;
          }
        }
        if (!dup) {
          pruned.push_back(s);
          if (static_cast<int>(pruned.size()) >= beamCap) break;
        }
      }
      dp[pos] = std::move(pruned);
    }

    for (int si = 0; si < static_cast<int>(dp[pos].size()); ++si) {
      const State &st = dp[pos][si];
      for (int ai = 0; ai < static_cast<int>(arcs[pos].size()); ++ai) {
        const WordArc &arc = arcs[pos][ai];
        if (!unlimitedEdits && st.edits + arc.edits > maxEdits) continue;
        const float nextScore = st.score + arcTransitionScore(st, arc);
        const uint8_t nextE = static_cast<uint8_t>(std::min<int>(255, st.edits + arc.edits));
        dp[arc.nextPos].push_back({nextScore, arc.wordId, static_cast<int>(pos), si, ai, nextE, arc.sylCount});
      }
    }
  }

  if (dp[n].empty()) return {};

  // Sort terminal states at position n
  std::stable_sort(dp[n].begin(), dp[n].end(), [](const State &a, const State &b) { return a.score > b.score; });

  auto buildCandidate = [&](const std::vector<std::pair<int, int>> &revArcs, float score) {
    DecodedCandidate cand;
    cand.score = score;
    cand.rawEnd = n;
    cand.sentence = revArcs.size() > 1;
    cand.exactFull = !revArcs.empty();
    cand.learned = (revArcs.size() == 1);
    bool prevSep = false;
    uint32_t prevWordId = UINT32_MAX;
    uint8_t prevSylCount = 0;
    for (auto it = revArcs.rbegin(); it != revArcs.rend(); ++it) {
      const WordArc &a = arcs[it->first][it->second];
      const bool hasBg = (prevWordId != UINT32_MAX && a.wordId != UINT32_MAX &&
                          dict_->bigramLogProb(prevWordId, a.wordId).has_value());
      if (prevSylCount == 1 && a.sylCount == 1 && !hasBg) cand.hasSingleCharBackoff = true;
      if (revArcs.size() >= 2 && std::next(it) == revArcs.rend()) {
        if (a.sylCount == 1 && !hasBg) cand.backedOffTailCharId = a.wordId;
        if (a.sylCount >= 2 && prevSylCount == 1 && a.wordId != UINT32_MAX) cand.singlePrevTailWordId = a.wordId;
      }
      prevWordId = a.wordId;
      prevSylCount = a.sylCount;
      if (it == revArcs.rbegin()) {
        cand.firstWordBytes = static_cast<uint8_t>(std::min<size_t>(a.text.size(), 255));
        cand.firstWordSyls = a.sylCount;
      }
      cand.lastWordBytes = static_cast<uint8_t>(std::min<size_t>(a.text.size(), 255));
      cand.text += a.text;
      if (!cand.preedit.empty()) cand.preedit += (prevSep ? '\'' : ' ');
      cand.preedit += a.preedit;
      prevSep = a.endsWithSep;
      if (!cand.canonicalCode.empty()) cand.canonicalCode += ' ';
      cand.canonicalCode += a.canonicalCode;
      if (!a.exactFull) cand.exactFull = false;
      if (!a.learned) cand.learned = false;
      if (a.edits > 0) cand.hasSlip = true;
      if (a.hasPassthrough) cand.hasPassthrough = true;
    }
    return cand;
  };

  std::vector<DecodedCandidate> results;
  std::unordered_set<std::string> seenTexts;

  // 1. Reconstruct top direct forward Viterbi paths in O(N) without any expansion budget limit so even
  //    very long compositions (100+ syllables) ALWAYS produce guaranteed full-span candidates (#563),
  //    reserving tail slots beyond forwardCap for backward A* when kBest > forwardCap.
  const int forwardCap = std::min(kBest, 16);
  auto reconstructDirect = [&](size_t i) {
    if (requireEdit && dp[n][i].edits == 0) return;
    std::vector<std::pair<int, int>> rev;
    int pos = static_cast<int>(n);
    int si = static_cast<int>(i);
    while (pos > static_cast<int>(start0)) {
      const State &st = dp[pos][si];
      if (st.prevPos < 0 || st.arcIdx < 0 || st.prevStateIdx < 0) {
        rev.clear();
        break;
      }
      rev.emplace_back(st.prevPos, st.arcIdx);
      pos = st.prevPos;
      si = st.prevStateIdx;
    }
    if (pos == static_cast<int>(start0) && !rev.empty()) {
      DecodedCandidate cand = buildCandidate(rev, dp[n][i].score);
      if (seenTexts.insert(cand.text).second) results.push_back(std::move(cand));
    }
  };
  for (size_t i = 0; i < dp[n].size() && static_cast<int>(results.size()) < forwardCap; ++i) reconstructDirect(i);

  // 2. Bounded backward A* N-Best search for true global N-best paths (recovering alternative earlier-span
  //    words like 长按/新进/指示/自导 that forward Viterbi collapsed under a higher-scoring prefix).
  if (static_cast<int>(results.size()) < kBest) {
    struct BackNode {
      float fScore;
      float suffixScore;
      int pos;
      int stateIdx;
      uint8_t suffixEdits;
      uint64_t order;
      std::vector<std::pair<int, int>> revArcs;
      bool operator<(const BackNode &o) const { return fScore != o.fScore ? fScore < o.fScore : order > o.order; }
    };

    std::priority_queue<BackNode> pq;
    uint64_t nextOrder = 0;
    std::unordered_set<uint64_t> seededTermArcs;
    const size_t maxSeeds = static_cast<size_t>(std::max(kBest * 2, 32));
    for (size_t i = 0; i < dp[n].size() && seededTermArcs.size() < maxSeeds; ++i) {
      const State &st = dp[n][i];
      if (st.prevPos < 0 || st.arcIdx < 0) continue;
      const uint64_t key =
          (static_cast<uint64_t>(static_cast<uint32_t>(st.prevPos)) << 32) | static_cast<uint32_t>(st.arcIdx);
      if (!seededTermArcs.insert(key).second) continue;
      pq.push({st.score, 0.0f, static_cast<int>(n), static_cast<int>(i), 0, nextOrder++, {}});
    }

    int expansions = 0;
    const int maxExpansions = std::clamp(static_cast<int>(n) * 16, 256, 1024);

    while (!pq.empty() && static_cast<int>(results.size()) < kBest && expansions < maxExpansions) {
      BackNode cur = std::move(const_cast<BackNode &>(pq.top()));
      pq.pop();
      ++expansions;

      if (cur.pos == static_cast<int>(start0)) {
        if (requireEdit && cur.suffixEdits == 0) continue;
        DecodedCandidate cand = buildCandidate(cur.revArcs, cur.fScore);
        if (seenTexts.insert(cand.text).second) results.push_back(std::move(cand));
        continue;
      }

      const State &st = dp[cur.pos][cur.stateIdx];
      if (st.prevPos < 0 || st.arcIdx < 0) continue;

      const WordArc &a = arcs[st.prevPos][st.arcIdx];
      const auto &prevStates = dp[st.prevPos];
      for (int psi = 0; psi < static_cast<int>(prevStates.size()) && psi < beamCap; ++psi) {
        const State &pst = prevStates[psi];
        if (!unlimitedEdits && pst.edits + a.edits + cur.suffixEdits > maxEdits) continue;
        const float stepScore = arcTransitionScore(pst, a);
        const float newSuffix = cur.suffixScore + stepScore;
        const float newF = pst.score + newSuffix;
        auto rev = cur.revArcs;
        rev.emplace_back(st.prevPos, st.arcIdx);
        pq.push({newF, newSuffix, st.prevPos, psi, static_cast<uint8_t>(cur.suffixEdits + a.edits), nextOrder++,
                 std::move(rev)});
      }
    }
  }
  // Backfill remaining slots from direct forward Viterbi paths if backward A* hit its expansion cap early.
  for (size_t i = 0; i < dp[n].size() && static_cast<int>(results.size()) < kBest; ++i) reconstructDirect(i);

  std::stable_sort(results.begin(), results.end(),
                   [](const DecodedCandidate &a, const DecodedCandidate &b) { return a.score > b.score; });
  return results;
}

bool PinyinLattice::isCommonExactSingleSyllable(const std::vector<std::vector<SylArc>> &dag, size_t start0,
                                                size_t n) const {
  if (start0 >= dag.size()) return false;
  for (const auto &sa : dag[start0]) {
    if (sa.kind == kArcExact && sa.nextPos == n && sa.sylId < sylBestUnigram_.size() &&
        sylBestUnigram_[sa.sylId] > -12.0f) {
      return true;
    }
  }
  return false;
}

bool PinyinLattice::isSuspect(const DecodedCandidate &top, std::string_view /*input*/) {
  if (top.hasPassthrough) return true;
  // Check for orphan non-final single-letter initial mixed with full syllables (sebtype_typo.lua:144)
  bool lone = false, full = false;
  std::string_view last;
  size_t i = 0;
  const std::string_view pre = top.preedit;
  while (i < pre.size()) {
    while (i < pre.size() && (pre[i] == ' ' || pre[i] == '\'')) ++i;
    size_t s = i;
    while (i < pre.size() && pre[i] != ' ' && pre[i] != '\'') ++i;
    if (i > s) {
      if (!last.empty()) {
        if (last.size() == 1 && last[0] != 'a' && last[0] != 'e' && last[0] != 'o') lone = true;
        if (last.size() > 1) full = true;
      }
      last = pre.substr(s, i - s);
    }
  }
  return lone && (full || last.size() > 1);
}

std::vector<DecodedCandidate> PinyinLattice::decode(std::string_view activeInput, const UserStore *store,
                                                    int maxCandidates, bool includeEmoji, uint32_t prevWordId) const {
  std::vector<DecodedCandidate> out;
  if (!dict_ || !dict_->valid() || activeInput.empty() || maxCandidates <= 0) return out;

  const size_t n = activeInput.size();
  const size_t start0 = skipQuotes(activeInput, 0);
  if (start0 >= n) return out;

  // --- Pass 1: Exact + Fuzzy + PartialLast + Abbr + UserStore + 个-split ---
  const auto dag1 = parseSyllables(activeInput, false);
  const auto lattice1 = buildWordLattice(activeInput, dag1, store, false, 2, false, prevWordId);
  auto full = runViterbiNBest(activeInput, lattice1, kMaxFullBest, 0, false, prevWordId);

  // --- Pass 2: Slip lattice if Pass 1 looks suspect() ---
  std::vector<std::vector<SylArc>> dag2;
  std::vector<std::vector<WordArc>> lattice2;
  if (full.empty() || isSuspect(full[0], activeInput)) {
    dag2 = parseSyllables(activeInput, true);
    lattice2 = buildWordLattice(activeInput, dag2, store, true, 1, false, prevWordId);
    auto corr = runViterbiNBest(activeInput, lattice2, 4, 2, true, prevWordId);
    if (!corr.empty()) {
      // Merge Pass 2 candidates ahead of fragmented Pass 1 candidates if higher scoring (never overriding exactFull)
      const bool p1Exact = !full.empty() && full[0].exactFull && !full[0].sentence && !full[0].hasPassthrough;
      std::vector<DecodedCandidate> merged;
      if (p1Exact) {
        merged = std::move(full);
        for (auto &c : corr) merged.push_back(std::move(c));
      } else {
        std::vector<bool> used(corr.size(), false);
        for (size_t i = 0; i < corr.size(); ++i) {
          if (full.empty() || corr[i].score > full[0].score) {
            merged.push_back(std::move(corr[i]));
            used[i] = true;
          }
        }
        for (auto &f : full) merged.push_back(std::move(f));
        for (size_t i = 0; i < corr.size(); ++i) {
          if (!used[i]) merged.push_back(std::move(corr[i]));
        }
      }
      full = std::move(merged);
    }
  }
  // Never emit raw-ASCII-passthrough mashups (e.g. 同学u, 体系u, 平台u, v新, 香港u昂) as candidates (#804);
  // passthrough arcs only serve Pass 2 slip triggering above, and purely unparseable inputs (e.g. "vvv") get
  // a single raw fallback at the end of decode() when no real candidate exists.
  std::erase_if(full, [](const DecodedCandidate &c) { return c.hasPassthrough; });
  const bool pass2Won = !lattice2.empty() && !full.empty() && full[0].hasSlip;

  std::unordered_set<std::string> seen;
  auto pushUnique = [&](DecodedCandidate c) {
    if (static_cast<int>(out.size()) >= maxCandidates) return;
    if (seen.insert(c.text).second) out.push_back(std::move(c));
  };

  // Pin exact full-span learned / My words at rank 0 (#510), ordered by My-word priority then learned recency/rank.
  {
    std::vector<const WordArc *> pinned;
    for (const auto &a : lattice1[start0]) {
      if (a.nextPos == n && a.learned) pinned.push_back(&a);
    }
    std::sort(pinned.begin(), pinned.end(), [](const WordArc *a, const WordArc *b) {
      const float sa = a->userBonus - a->extraCost;
      const float sb = b->userBonus - b->extraCost;
      return sa != sb ? sa > sb : a->text < b->text;
    });
    for (const WordArc *a : pinned) {
      pushUnique({a->text, {}, a->preedit, a->canonicalCode, n, a->unigram + a->userBonus, true, false, a->exactFull,
                  false, false});
    }
  }

  const std::string compact = stripQuotes(activeInput);
  const bool isCommonSingleSyl = isCommonExactSingleSyllable(dag1, start0, n);

  // Collect all full-span single-word arcs from lattice1[start0] (plus Pass 2 slip full-span words when Pass 2 won).
  std::vector<const WordArc *> fullArcs;
  bool hasExactSingleWord = false;
  bool hasSlipSingleWord = false;
  bool hasLatinSingleWord = false;
  float bestSingleWordScore = -std::numeric_limits<float>::infinity();
  float bestExactSingleWordScore = -std::numeric_limits<float>::infinity();
  float bestLatinSingleWordScore = -std::numeric_limits<float>::infinity();
  const WordArc *bestExactSingleWordArc = nullptr;
  auto startArcEff = [&](const WordArc &a) -> float {
    return a.unigram + contextBigramBonus(prevWordId, a.wordId, a.unigram) - a.extraCost + a.userBonus;
  };
  for (const auto &a : lattice1[start0]) {
    if (a.nextPos == n && !a.hasPassthrough) {
      fullArcs.push_back(&a);
      const float arcScore = startArcEff(a) - kWordPenalty;
      bestSingleWordScore = std::max(bestSingleWordScore, arcScore);
      if (a.isLatin) {
        hasLatinSingleWord = true;
        bestLatinSingleWordScore = std::max(bestLatinSingleWordScore, arcScore);
      }
      if (a.exactFull) {
        hasExactSingleWord = true;
        if (!bestExactSingleWordArc || arcScore > bestExactSingleWordScore) {
          bestExactSingleWordScore = arcScore;
          bestExactSingleWordArc = &a;
        }
      }
    }
  }
  if (pass2Won) {
    for (const auto &a : lattice2[start0]) {
      if (a.nextPos == n && !a.hasPassthrough && a.edits > 0) {
        fullArcs.push_back(&a);
        hasSlipSingleWord = true;
        bestSingleWordScore = std::max(bestSingleWordScore, startArcEff(a) - kWordPenalty);
      }
    }
  }
  std::stable_sort(fullArcs.begin(), fullArcs.end(),
                   [&](const WordArc *a, const WordArc *b) { return startArcEff(*a) > startArcEff(*b); });

  // Helper to enumerate all full-span trie postings lazily when needed for deep paging or single-syllable heads.
  auto collectDeepFull = [&]() {
    struct DeepFrame {
      uint32_t trieTarget;
      size_t pos;
      uint8_t depth;
      uint8_t edits;
      float cost;
      bool exactFull;
      std::string preedit;
      std::string code;
    };
    std::vector<DecodedCandidate> deepFull;
    auto walkDag = [&](const std::vector<std::vector<SylArc>> &dag, uint8_t maxEdits, bool requireSlip) {
      std::vector<DeepFrame> dstack;
      dstack.push_back({0, start0, 0, 0, 0.0f, true, {}, {}});
      while (!dstack.empty()) {
        DeepFrame f = std::move(dstack.back());
        dstack.pop_back();
        if (f.pos == n && f.depth > 0) {
          if (requireSlip && f.edits == 0) continue;
          const auto posts = dict_->postingsFor(f.trieTarget);
          for (uint32_t packed : posts) {
            const uint32_t wid = postingWordId(packed);
            const float uni = dict_->wordUnigram(wid);
            const float rpen = postingReadingPenalty(packed);
            const uint32_t bgWid = (f.depth == 1 && rpen > 0.5f) ? UINT32_MAX : wid;
            const float eff = uni + contextBigramBonus(prevWordId, bgWid, uni) - rpen - f.cost;
            deepFull.push_back({dict_->wordText(wid), {}, f.preedit, f.code, n, eff, false, false, f.exactFull,
                                f.edits > 0, false});
          }
          continue;
        }
        if (f.pos >= n || f.depth >= kMaxWordSyls || (f.trieTarget & kTrieLeafBit)) continue;
        for (const auto &sa : dag[f.pos]) {
          if (sa.kind != kArcExact && sa.kind != kArcFuzzy &&
              !(maxEdits > 0 && sa.kind == kArcSlip && f.edits + sa.edits <= maxEdits)) {
            continue;
          }
          uint32_t nextTgt = 0;
          if (!dict_->trieStep(f.trieTarget, sa.sylId, nextTgt)) continue;
          const std::string_view rawSpan = activeInput.substr(sa.start, sa.end - sa.start);
          const std::string_view sylTxt = dict_->syllableText(sa.sylId);
          std::string nextPre = f.preedit.empty() ? std::string(rawSpan) : (f.preedit + " " + std::string(rawSpan));
          std::string nextCode = f.code.empty() ? std::string(sylTxt) : (f.code + " " + std::string(sylTxt));
          dstack.push_back({nextTgt, sa.nextPos, static_cast<uint8_t>(f.depth + 1),
                            static_cast<uint8_t>(f.edits + sa.edits), f.cost + sa.cost,
                            f.exactFull && (sa.kind == kArcExact), std::move(nextPre), std::move(nextCode)});
        }
      }
    };
    walkDag(dag1, 0, false);
    if (pass2Won && !dag2.empty()) walkDag(dag2, 1, true);
    std::stable_sort(deepFull.begin(), deepFull.end(),
                     [](const DecodedCandidate &a, const DecodedCandidate &b) { return a.score > b.score; });
    return deepFull;
  };

  size_t topSyls = 0;
  if (!full.empty()) {
    bool inTok = false;
    for (char c : full[0].preedit) {
      const bool isAl = (c != ' ' && c != '\'');
      if (isAl && !inTok) ++topSyls;
      inTok = isAl;
    }
  }

  std::vector<DecodedCandidate> deepFullCache;
  bool deepFullBuilt = false;
  auto ensureDeepFull = [&]() -> const std::vector<DecodedCandidate> & {
    if (!deepFullBuilt) {
      deepFullCache = collectDeepFull();
      deepFullBuilt = true;
    }
    return deepFullCache;
  };

  std::vector<DecodedCandidate> deferredOneTwo;
  std::vector<DecodedCandidate> deferredSent;
  if (isCommonSingleSyl) {
    // On a common exact single syllable (e.g. "de", "ang"), surface up to 4 common exact readings first
    // so multi-char abbreviations ("第二"/"点儿") and partial-last compounds ("安国"/"鞍钢") never cut
    // ahead of everyday single characters like "地" or "肮", then emit the rest of fullArcs in pure score
    // order so exact multi-syllable words ("西安", "提案", "预案") and strong partial-last words ("华南",
    // "戛纳") keep their natural ranks instead of being buried behind rare characters.
    size_t exactEmitted = 0;
    for (const WordArc *a : fullArcs) {
      if (!a->exactFull) continue;
      const float eff = startArcEff(*a);
      if (exactEmitted >= 4 || eff < kCommonSingleCharFloor) break;
      const size_t before = out.size();
      pushUnique({a->text, {}, a->preedit, a->canonicalCode, n, eff, a->learned, false, a->exactFull, a->edits > 0,
                  false});
      if (out.size() > before) ++exactEmitted;
    }
    // Follow with all remaining full-span arcs in natural score order (and any Pass 2 slip candidates).
    for (const WordArc *a : fullArcs) {
      pushUnique({a->text, {}, a->preedit, a->canonicalCode, n, startArcEff(*a), a->learned,
                  false, a->exactFull, a->edits > 0, false});
    }
    for (const auto &c : full) {
      if (!c.sentence) pushUnique(c);
    }
  } else {
    // Multi-syllable / abbreviation / partial-last input:
    // Avoid flooding page 1 with up to 10 synthetic multi-arc cartesian character combos (#760).
    const bool hasFullSingleWord = hasExactSingleWord || hasSlipSingleWord;
    const bool pureSentence = !full.empty() && full[0].sentence && !hasFullSingleWord;
    if (pureSentence) {
      // Multi-word sentence/phrase with no full-span dictionary word:
      // 4+ syllables keep 4 Viterbi sentences for chinese.cpp's kScored=4 window before interleaving prefixes;
      // 3-syllable phrases preserve 1+2 vs 2+1 structural diversity (#779) while keeping only 2 sentences ahead
      // of prefixes on page 1 (and surfacing up to 3 distinct-suffix 1+2 candidates at the front of Tier 3 for
      // chinese.cpp's LM reranker); 2-syllable phrases keep only the single best composed phrase.
      if (topSyls == 3) {
        // Symmetric 1+2 vs 2+1 structural diversity with quality floor (#779):
        // Enumerate both exact 1+2 (deduped by trailing 2-char word) and exact 2+1 (deduped by leading 2-char word),
        // identify full[0]'s structure, and inject the structurally opposite pattern at slot 1 only when it sits
        // within kOneTwoHeadFloor of full[0].score (falling back to full[1] otherwise).
        constexpr float kOneTwoHeadFloor = 4.5f;
        std::unordered_map<std::string, DecodedCandidate> bestByWord2;
        std::unordered_map<std::string, DecodedCandidate> bestByWord1;
        auto bestStructScore = [&](const std::unordered_map<std::string, DecodedCandidate> &m,
                                   const std::string &txt) {
          float best = -std::numeric_limits<float>::infinity();
          for (const auto &[_, c] : m) {
            if (c.text == txt && c.score > best) best = c.score;
          }
          return best;
        };
        for (const auto &a1 : lattice1[start0]) {
          if (!a1.exactFull || a1.hasPassthrough || a1.nextPos >= n) continue;
          if (a1.sylCount == 1) {
            for (const auto &a2 : lattice1[a1.nextPos]) {
              if (a2.sylCount != 2 || !a2.exactFull || a2.hasPassthrough || a2.nextPos != n) continue;
              float lm2 = a2.unigram - kBackoffPenalty;
              if (a1.wordId != UINT32_MAX && a2.wordId != UINT32_MAX) {
                if (auto bg = dict_->bigramLogProb(a1.wordId, a2.wordId)) lm2 = *bg;
              }
              const float sc = (startArcEff(a1) - kWordPenalty) +
                               (lm2 - kWordPenalty - a2.extraCost + a2.userBonus);
              auto it = bestByWord2.find(a2.text);
              if (it == bestByWord2.end() || sc > it->second.score) {
                DecodedCandidate c;
                c.text = a1.text + a2.text;
                c.preedit = a1.preedit + " " + a2.preedit;
                c.canonicalCode = a1.canonicalCode + " " + a2.canonicalCode;
                c.rawEnd = n;
                c.score = sc;
                c.sentence = true;
                c.exactFull = true;
                bestByWord2[a2.text] = std::move(c);
              }
            }
          } else if (a1.sylCount == 2) {
            for (const auto &a2 : lattice1[a1.nextPos]) {
              if (a2.sylCount != 1 || !a2.exactFull || a2.hasPassthrough || a2.nextPos != n) continue;
              float lm2 = a2.unigram - kBackoffPenalty;
              if (a1.wordId != UINT32_MAX && a2.wordId != UINT32_MAX) {
                if (auto bg = dict_->bigramLogProb(a1.wordId, a2.wordId)) lm2 = *bg;
              }
              const float sc = (startArcEff(a1) - kWordPenalty) +
                               (lm2 - kWordPenalty - a2.extraCost + a2.userBonus);
              auto it = bestByWord1.find(a1.text);
              if (it == bestByWord1.end() || sc > it->second.score) {
                DecodedCandidate c;
                c.text = a1.text + a2.text;
                c.preedit = a1.preedit + " " + a2.preedit;
                c.canonicalCode = a1.canonicalCode + " " + a2.canonicalCode;
                c.rawEnd = n;
                c.score = sc;
                c.sentence = true;
                c.exactFull = true;
                bestByWord1[a1.text] = std::move(c);
              }
            }
          }
        }
        auto sortPool = [](std::unordered_map<std::string, DecodedCandidate> &m) {
          std::vector<DecodedCandidate> v;
          v.reserve(m.size());
          for (auto &[_, c] : m) v.push_back(std::move(c));
          std::stable_sort(v.begin(), v.end(), [](const DecodedCandidate &a, const DecodedCandidate &b) {
            return a.score != b.score ? a.score > b.score : a.text < b.text;
          });
          return v;
        };
        const float topOneTwoSc = bestStructScore(bestByWord2, full[0].text);
        const float topTwoOneSc = bestStructScore(bestByWord1, full[0].text);
        const bool topIsOneTwo = std::isfinite(topOneTwoSc) && (!std::isfinite(topTwoOneSc) || topOneTwoSc >= topTwoOneSc);
        std::vector<DecodedCandidate> oneTwo = sortPool(bestByWord2);
        std::vector<DecodedCandidate> twoOne = sortPool(bestByWord1);
        std::vector<DecodedCandidate> &opposite = topIsOneTwo ? twoOne : oneTwo;

        pushUnique(full[0]);
        bool emittedOppositeHead = false;
        size_t oppIdx = 0;
        const float headFloor = full[0].score - kOneTwoHeadFloor;
        for (; oppIdx < opposite.size(); ++oppIdx) {
          if (opposite[oppIdx].text == full[0].text) continue;
          if (opposite[oppIdx].score < headFloor) break;
          pushUnique(opposite[oppIdx]);
          emittedOppositeHead = true;
          ++oppIdx;
          break;
        }
        if (!emittedOppositeHead && full.size() > 1) pushUnique(full[1]);
        // Keep up to 2 more distinct-word candidates at the front of Tier 3 for chinese.cpp's 4-slot LM window:
        // - When full[0] is 2+1 (the common case, e.g. 打下人), keep up to 2 more distinct-word 1+2 candidates
        //   (e.g. 大下人, 大虾仁) within kOneTwoTailWindow of opposite[0].
        // - When full[0] is already 1+2 (e.g. 大击退 on dajitui), keep 1 next distinct-word 1+2 (e.g. 大鸡腿)
        //   and 1 next distinct-word 2+1 so both segmentation structures get 2 slots in the LM window.
        if (topIsOneTwo) {
          const float sameFloor = full[0].score - kOneTwoTailWindow;
          for (const auto &c : oneTwo) {
            if (c.text == full[0].text) continue;
            if (c.score < sameFloor) break;
            deferredOneTwo.push_back(c);
            break;
          }
          if (emittedOppositeHead && !opposite.empty()) {
            const float oppFloor = std::max(opposite[0].score - kOneTwoTailWindow,
                                            full[0].score - (kOneTwoHeadFloor + kOneTwoTailWindow));
            for (; oppIdx < opposite.size() && deferredOneTwo.size() < 2; ++oppIdx) {
              if (opposite[oppIdx].score < oppFloor) break;
              if (opposite[oppIdx].text != full[0].text) deferredOneTwo.push_back(std::move(opposite[oppIdx]));
            }
          }
        } else if (emittedOppositeHead && !opposite.empty()) {
          const float tailFloor =
              std::max(opposite[0].score - kOneTwoTailWindow, full[0].score - (kOneTwoHeadFloor + kOneTwoTailWindow));
          for (; oppIdx < opposite.size() && deferredOneTwo.size() < 2; ++oppIdx) {
            if (opposite[oppIdx].score < tailFloor) break;
            if (opposite[oppIdx].text != full[0].text) deferredOneTwo.push_back(std::move(opposite[oppIdx]));
          }
        }
      } else {
        constexpr float kHeadSentenceFloor = 3.5f;
        constexpr float kHeadMaxScoreGap = 10.0f;
        const size_t headSent = (topSyls >= 4) ? 4u : 1u;
        size_t sentEmitted = 0;
        bool emittedBackedOffTailChar = false;
        std::unordered_set<uint32_t> seenSinglePrevTailWords;
        std::unordered_map<std::string, int> seenPrefixNoLastChar;
        auto prefixNoLastChar = [](const DecodedCandidate &c) -> std::string {
          if (c.lastWordBytes == 0 || c.lastWordBytes >= c.text.size()) return {};
          // Only collapse candidates differing solely in a single-character trailing word,
          // preserving distinct multi-character trailing words.
          if (c.lastWordBytes > 4) return {};
          return c.text.substr(0, c.text.size() - c.lastWordBytes);
        };
        std::vector<DecodedCandidate> deferredDupTail;
        std::vector<DecodedCandidate> deferredWeakBackoff;
        for (size_t i = 0; i < full.size(); ++i) {
          if (full[i].sentence) {
            if (sentEmitted >= headSent) {
              deferredSent.push_back(full[i]);
              continue;
            }
            if (sentEmitted > 0 && full[i].score < full[0].score - kHeadMaxScoreGap) {
              deferredWeakBackoff.push_back(full[i]);
              continue;
            }
            if (sentEmitted > 0 && !full[0].hasSingleCharBackoff && full[i].hasSingleCharBackoff &&
                full[i].score < full[0].score - kHeadSentenceFloor) {
              deferredWeakBackoff.push_back(full[i]);
              continue;
            }
            // Cap sentences ending in a backed-off / weak-bigram single character to 1 in the 4-slot LM head,
            // dedup 1-char + <2+-char word> endings by trailing word, and cap 1-char tail-only clones
            // to 2 so distinct earlier-span words reach the LM window.
            if (headSent > 1 && full[i].backedOffTailCharId != UINT32_MAX) {
              if (emittedBackedOffTailChar) {
                deferredDupTail.push_back(full[i]);
                continue;
              }
              emittedBackedOffTailChar = true;
            } else if (headSent > 1 && full[i].singlePrevTailWordId != UINT32_MAX &&
                       !seenSinglePrevTailWords.insert(full[i].singlePrevTailWordId).second) {
              deferredDupTail.push_back(full[i]);
              continue;
            }
            if (headSent > 1) {
              if (const std::string pfx = prefixNoLastChar(full[i]); !pfx.empty()) {
                if (seenPrefixNoLastChar[pfx] >= 2) {
                  deferredDupTail.push_back(full[i]);
                  continue;
                }
                ++seenPrefixNoLastChar[pfx];
              }
            }
            ++sentEmitted;
          }
          pushUnique(full[i]);
        }
        // Backfill remaining head slots from deferred duplicate-tail sentences if needed.
        size_t dupIdx = 0;
        while (sentEmitted < headSent && dupIdx < deferredDupTail.size()) {
          pushUnique(deferredDupTail[dupIdx++]);
          ++sentEmitted;
        }
        // If all 4 head slots share the exact same prefix-without-last-word (or, on 4-syllable phrases, the exact
        // same leading 2+-char word), swap only slot 3 with the best candidate having a distinct leading/prefix word
        // within a tight score window so genuinely distinct homophones reach chinese.sblm without disturbing slots 0..2.
        if (headSent >= 4 && out.size() >= 4) {
          auto pfxNoLast = [](const DecodedCandidate &c) -> std::string_view {
            if (c.lastWordBytes == 0 || c.lastWordBytes >= c.text.size()) return {};
            return std::string_view(c.text).substr(0, c.text.size() - c.lastWordBytes);
          };
          auto leadWord = [](const DecodedCandidate &c) -> std::string_view {
            if (c.firstWordSyls < 2 || c.firstWordBytes == 0 || c.firstWordBytes >= c.text.size()) return {};
            return std::string_view(c.text).substr(0, c.firstWordBytes);
          };
          const std::string_view p0 = pfxNoLast(out[0]);
          const std::string_view lw0 = (topSyls == 4) ? leadWord(out[0]) : std::string_view{};
          const bool allSamePrefix =
              !p0.empty() && pfxNoLast(out[1]) == p0 && pfxNoLast(out[2]) == p0 && pfxNoLast(out[3]) == p0;
          const bool allSameLead =
              !lw0.empty() && out[1].text.starts_with(lw0) && out[2].text.starts_with(lw0) &&
              out[3].text.starts_with(lw0);
          if (allSamePrefix || allSameLead) {
            constexpr float kDistinctPrefixGap = 8.5f;
            for (const auto &c : full) {
              if (!c.sentence || seen.contains(c.text)) continue;
              if (c.score < full[0].score - kDistinctPrefixGap) break;
              const bool distinct = allSameLead ? !c.text.starts_with(lw0)
                                                : (!pfxNoLast(c).empty() && pfxNoLast(c) != p0);
              if (distinct) {
                deferredSent.push_back(std::move(out[3]));
                seen.erase(deferredSent.back().text);
                out[3] = c;
                seen.insert(out[3].text);
                break;
              }
            }
          }
        }
        // When fuzzy pinyin is ON on a 4+ syllable pure sentence, ensure up to 2 diverse exact-reading sentences
        // stay inside the top-headSent LM window so fuzzy near-duplicate clones cannot lock them out.
        if (fuzzyMask_ != 0 && headSent > 1 && !out.empty()) {
          const size_t headCheck = std::min(out.size(), headSent);
          size_t exactCount = 0;
          std::unordered_set<std::string> exactSeenPrefix;
          for (size_t hi = 0; hi < headCheck; ++hi) {
            if (out[hi].exactFull) {
              ++exactCount;
              if (auto pfx = prefixNoLastChar(out[hi]); !pfx.empty()) exactSeenPrefix.insert(std::move(pfx));
            }
          }
          const size_t targetExact = std::min<size_t>(2, headSent - 1);
          if (exactCount < targetExact) {
            const size_t need = targetExact - exactCount;
            std::vector<DecodedCandidate> exactCands;
            std::vector<DecodedCandidate> exFallback;
            std::unordered_set<uint32_t> exSingleTail;
            auto pickExactFrom = [&](const std::vector<DecodedCandidate> &src) {
              for (const auto &c : src) {
                if (!c.exactFull || seen.contains(c.text)) continue;
                if (std::ranges::any_of(exactCands, [&](const DecodedCandidate &e) { return e.text == c.text; }))
                  continue;
                if (c.backedOffTailCharId != UINT32_MAX) {
                  if (exFallback.size() < need) exFallback.push_back(c);
                  continue;
                }
                if (c.singlePrevTailWordId != UINT32_MAX && !exSingleTail.insert(c.singlePrevTailWordId).second) {
                  continue;
                }
                const std::string pfx = prefixNoLastChar(c);
                if (!pfx.empty() && !exactSeenPrefix.insert(pfx).second) {
                  if (exFallback.size() < need) exFallback.push_back(c);
                  continue;
                }
                exactCands.push_back(c);
                if (exactCands.size() >= need) break;
              }
            };
            pickExactFrom(full);
            if (exactCands.size() < need) {
              std::vector<std::vector<WordArc>> exactLat(lattice1.size());
              for (size_t p = 0; p < lattice1.size(); ++p) {
                for (const auto &a : lattice1[p]) {
                  if (a.exactFull) exactLat[p].push_back(a);
                }
              }
              auto exactFull = runViterbiNBest(activeInput, exactLat, kMaxFullBest, 0, false, prevWordId);
              pickExactFrom(exactFull);
            }
            for (auto &fb : exFallback) {
              if (exactCands.size() >= need) break;
              if (std::ranges::none_of(exactCands, [&](const DecodedCandidate &e) { return e.text == fb.text; }))
                exactCands.push_back(std::move(fb));
            }
            // Replace non-exact slots from the tail of out[1..headCheck-1] (never displacing out[0] or exact items).
            size_t ei = 0;
            while (ei < exactCands.size() && out.size() < headSent) {
              pushUnique(std::move(exactCands[ei++]));
            }
            for (size_t slot = headCheck; ei < exactCands.size() && slot > 1; --slot) {
              const size_t idx = slot - 1;
              if (idx < out.size() && !out[idx].exactFull) {
                deferredSent.push_back(std::move(out[idx]));
                seen.erase(deferredSent.back().text);
                out[idx] = std::move(exactCands[ei++]);
                seen.insert(out[idx].text);
              }
            }
          }
        }
        for (; dupIdx < deferredDupTail.size(); ++dupIdx) deferredSent.push_back(std::move(deferredDupTail[dupIdx]));
        for (auto &c : deferredWeakBackoff) deferredSent.push_back(std::move(c));
      }
      if (!hasExactSingleWord || fuzzyMask_ != 0) {
        for (const WordArc *a : fullArcs) {
          if (out.size() >= kHeadFullMultiWords) break;
          pushUnique({a->text, {}, a->preedit, a->canonicalCode, n, startArcEff(*a), a->learned,
                      false, a->exactFull, a->edits > 0, false});
        }
      }
    } else {
      // Real full-span word(s) exist (or Pass 2 slip fixes):
      // Emit up to kHeadFullMultiWords high-confidence real full-span words first, allowing at most 1
      // competitive composed sentence rather than cartesian character combos or fragmented Pass 1 garbage.
      // When fuzzy is off and an exact full-span dictionary word exists (e.g. 存款机, 自导), prefer the real
      // dictionary word at slot 0 unless a composed sentence beats that exact word's own score by > kWordOverSyntheticMargin (#779).
      if (bestExactSingleWordArc && fuzzyMask_ == 0 && !full.empty() && full[0].sentence &&
          full[0].score < bestExactSingleWordScore + kWordOverSyntheticMargin) {
        const WordArc *a = bestExactSingleWordArc;
        pushUnique({a->text, {}, a->preedit, a->canonicalCode, n, startArcEff(*a), a->learned,
                    false, a->exactFull, a->edits > 0, false});
      }
      const bool hasExactMultiSylWord =
          hasExactSingleWord && bestExactSingleWordArc &&
          bestExactSingleWordArc->preedit.find(' ') != std::string::npos;
      bool emittedSynthetic = false;
      for (const auto &c : full) {
        if (out.size() >= kHeadFullMultiWords) break;
        if (hasExactMultiSylWord && fuzzyMask_ == 0 && !c.exactFull && !c.hasSlip && !c.canonicalCode.empty()) continue;
        if (c.sentence) {
          if (emittedSynthetic) continue;
          if (hasFullSingleWord) {
            const bool matchesMode = hasExactSingleWord ? c.exactFull : c.hasSlip;
            if (!matchesMode || c.score < bestSingleWordScore - kSyntheticVsWordMargin) continue;
          } else if (hasLatinSingleWord && c.score < bestLatinSingleWordScore - kSyntheticVsWordMargin) {
            continue;
          }
          emittedSynthetic = true;
        }
        pushUnique(c);
      }
      for (const WordArc *a : fullArcs) {
        if (out.size() >= kHeadFullMultiWords) break;
        if (hasExactSingleWord && !a->exactFull) continue;
        pushUnique({a->text, {}, a->preedit, a->canonicalCode, n, startArcEff(*a), a->learned,
                    false, a->exactFull, a->edits > 0, false});
      }
      if (!hasExactSingleWord || fuzzyMask_ != 0) {
        for (const WordArc *a : fullArcs) {
          if (out.size() >= kHeadFullMultiWords) break;
          pushUnique({a->text, {}, a->preedit, a->canonicalCode, n, startArcEff(*a), a->learned,
                      false, a->exactFull, a->edits > 0, false});
        }
      }
      // When fuzzy pinyin is ON and an exact full-span dictionary word exists (e.g. 走位, 姿势, 公式, 自导),
      // guarantee the best exact full-span word stays inside the top 3 so it always reaches chinese.cpp's LM
      // window and never gets buried behind a wall of fuzzy homophones (#779).
      if (hasExactSingleWord && fuzzyMask_ != 0 && !out.empty()) {
        const size_t topCheck = std::min<size_t>(out.size(), 3);
        const bool hasExactTop = std::any_of(out.begin(), out.begin() + static_cast<ptrdiff_t>(topCheck),
                                             [](const DecodedCandidate &c) { return c.exactFull && !c.sentence; });
        if (!hasExactTop) {
          for (const WordArc *a : fullArcs) {
            if (!a->exactFull) continue;
            DecodedCandidate exactCand{a->text, {}, a->preedit, a->canonicalCode, n,
                                       startArcEff(*a), a->learned, false, true,
                                       a->edits > 0, false};
            const auto existing = std::ranges::find(out, exactCand.text, &DecodedCandidate::text);
            const size_t insertAt = std::min<size_t>(2, out.size());
            if (existing != out.end()) {
              if (static_cast<size_t>(existing - out.begin()) >= 3) {
                DecodedCandidate moved = std::move(*existing);
                out.erase(existing);
                out.insert(out.begin() + static_cast<ptrdiff_t>(std::min(insertAt, out.size())), std::move(moved));
              }
            } else {
              seen.insert(exactCand.text);
              out.insert(out.begin() + static_cast<ptrdiff_t>(insertAt), std::move(exactCand));
              if (static_cast<int>(out.size()) > maxCandidates) out.resize(static_cast<size_t>(maxCandidates));
            }
            break;
          }
        }
      }
    }
  }

  // Compute split-aligned prefix candidates once for Tier 4 so prefixes descend monotonically by character
  // length (3-char -> 2-char -> 1-char) after all full-span candidates are emitted in Tiers 1 and 3 (#848).
  // When Pass 2 slip decoding won (#773), include Pass 2 aligned prefix arcs matching out[0]'s slip reading
  // so the slip-corrected first syllable (e.g. huagn/haung -> 黄/皇) surfaces ahead of unaligned Pass 1 scraps (hua/ha).
  // Always populate aligned/unaligned even on single syllables so Tier 4 preserves split prefixes in deep paging.
  std::vector<const WordArc *> aligned, unaligned;
  std::string topFirstCanon;
  bool hasCanonSlipPrefix = false;
  {
    std::unordered_set<size_t> topEnds;
    std::unordered_map<size_t, uint8_t> endToSylCount;
    std::vector<std::pair<size_t, size_t>> preEndPairs;
    if (!out.empty()) {
      size_t curPos = start0;
      const std::string &topPre = out[0].preedit;
      uint8_t sylIdx = 0;
      for (size_t i = 0; i < topPre.size();) {
        while (i < topPre.size() && (topPre[i] == ' ' || topPre[i] == '\'')) ++i;
        size_t s = i;
        while (i < topPre.size() && topPre[i] != ' ' && topPre[i] != '\'') ++i;
        if (i > s) {
          ++sylIdx;
          curPos += (i - s);
          const size_t rawEnd = curPos;
          if (rawEnd < n) {
            topEnds.insert(rawEnd);
            endToSylCount[rawEnd] = sylIdx;
          }
          curPos = skipQuotes(activeInput, curPos);
          if (curPos < n) {
            topEnds.insert(curPos);
            endToSylCount[curPos] = sylIdx;
          }
          preEndPairs.emplace_back(rawEnd, curPos);
        }
      }
    }
    std::unordered_map<size_t, std::string> endToCanonPrefix;
    if (!out.empty() && pass2Won && out[0].hasSlip && !out[0].canonicalCode.empty()) {
      std::vector<std::string_view> codeToks;
      const std::string_view code = out[0].canonicalCode;
      for (size_t i = 0; i < code.size();) {
        while (i < code.size() && code[i] == ' ') ++i;
        const size_t s = i;
        while (i < code.size() && code[i] != ' ') ++i;
        if (i > s) codeToks.push_back(code.substr(s, i - s));
      }
      if (!codeToks.empty()) topFirstCanon.assign(codeToks[0]);
      if (codeToks.size() == preEndPairs.size()) {
        std::string accum;
        for (size_t k = 0; k + 1 < codeToks.size(); ++k) {
          if (!accum.empty()) accum += ' ';
          accum.append(codeToks[k]);
          if (preEndPairs[k].first < n) endToCanonPrefix[preEndPairs[k].first] = accum;
          if (preEndPairs[k].second < n) endToCanonPrefix[preEndPairs[k].second] = accum;
        }
      }
      hasCanonSlipPrefix = !endToCanonPrefix.empty();
    }
    auto expectedCanonFor = [&](const WordArc &a) -> const std::string * {
      auto it = endToCanonPrefix.find(a.end);
      if (it == endToCanonPrefix.end()) it = endToCanonPrefix.find(a.nextPos);
      return it == endToCanonPrefix.end() ? nullptr : &it->second;
    };
    auto expectedSylCountFor = [&](const WordArc &a) -> uint8_t {
      auto it = endToSylCount.find(a.end);
      if (it == endToSylCount.end()) it = endToSylCount.find(a.nextPos);
      return it == endToSylCount.end() ? 0 : it->second;
    };
    std::unordered_set<uint16_t> pass1AlignedEnds;
    const bool alignAllPrefixes = out.empty();
    const bool hasExactMultiSylParse =
        !out.empty() && out[0].exactFull && out[0].rawEnd == n && out[0].preedit.find(' ') != std::string::npos;
    for (const auto &a : lattice1[start0]) {
      if (a.nextPos >= n || a.hasPassthrough) continue;
      if (hasExactMultiSylParse && !a.exactFull && hasAbbrevToken(a.canonicalCode)) continue;
      if (hasExactMultiSylParse && a.sylCount == 1 && !a.learned &&
          (a.unigram - a.extraCost + a.userBonus) < kCommonSingleCharFloor) {
        continue;
      }
      if (alignAllPrefixes || topEnds.count(a.end) || topEnds.count(a.nextPos)) {
        if (const std::string *expected = expectedCanonFor(a); expected && a.canonicalCode != *expected) {
          unaligned.push_back(&a);
          continue;
        }
        // Require matching syllable count on exact multi-syllable parses so mid-syllable re-splits ending
        // at the same byte offset (e.g. "wei ji an" -> 魏积安 on "wei jian wei") stay unaligned (#848).
        if (!alignAllPrefixes && hasExactMultiSylParse && a.sylCount > 1) {
          const uint8_t expSyls = expectedSylCountFor(a);
          if (expSyls > 0 && a.sylCount != expSyls) {
            unaligned.push_back(&a);
            continue;
          }
        }
        aligned.push_back(&a);
        pass1AlignedEnds.insert(a.end);
      } else {
        unaligned.push_back(&a);
      }
    }
    if (!out.empty() && pass2Won && !lattice2.empty() && out[0].hasSlip && !endToCanonPrefix.empty()) {
      for (const auto &a : lattice2[start0]) {
        if (a.nextPos >= n || a.hasPassthrough || a.edits == 0) continue;
        if (!topEnds.count(a.end) && !topEnds.count(a.nextPos)) continue;
        if (pass1AlignedEnds.count(a.end)) continue;
        const std::string *expected = expectedCanonFor(a);
        if (!expected || a.canonicalCode != *expected) continue;
        aligned.push_back(&a);
      }
    }
    auto byLenScore = [](const WordArc *a, const WordArc *b) {
      const size_t ca = utf8CpCount(a->text);
      const size_t cb = utf8CpCount(b->text);
      if (ca != cb) return ca > cb;
      if (a->end != b->end) return a->end > b->end;
      return (a->unigram - a->extraCost + a->userBonus) > (b->unigram - b->extraCost + b->userBonus);
    };
    std::stable_sort(aligned.begin(), aligned.end(), byLenScore);
    std::stable_sort(unaligned.begin(), unaligned.end(), byLenScore);
  }

  // Tier 3: Remaining full-span candidates BEFORE any shorter prefixes so full-span candidates are never
  // split by shorter prefixes (#843, #848). On pure composed sentences, keep a bounded head of competitive
  // full-span sentences (3-syl: up to 4 incl. 1+2/2+1 diversity and close alternatives like 你好嘛; 4+-syl:
  // up to 2 deferredSent so total <= 6 matches PC's kScoredPc window) without dumping low-quality clones.
  const bool hasExactMultiSylParseT3 =
      !out.empty() && out[0].exactFull && out[0].rawEnd == n && out[0].preedit.find(' ') != std::string::npos;
  const bool pureSentenceT3 = !out.empty() && out[0].sentence && !isCommonSingleSyl;
  if (static_cast<int>(out.size()) < maxCandidates) {
    if (pureSentenceT3) {
      for (auto &c : deferredOneTwo) {
        if (static_cast<int>(out.size()) >= maxCandidates) break;
        pushUnique(std::move(c));
      }
      if (topSyls == 3 && !full.empty()) {
        // Fill up to 4 total competitive 3-char sentences (e.g. nihaoma -> 你好嘛) before prefixes.
        constexpr float kHeadPureSent3Gap = 10.0f;
        for (const auto &c : full) {
          if (out.size() >= 4u || static_cast<int>(out.size()) >= maxCandidates) break;
          if (c.score < full[0].score - kHeadPureSent3Gap) break;
          if (hasExactMultiSylParseT3 && !c.exactFull && hasAbbrevToken(c.canonicalCode)) continue;
          if (hasExactMultiSylParseT3 && fuzzyMask_ == 0 && !c.exactFull && !c.hasSlip && !c.canonicalCode.empty())
            continue;
          pushUnique(c);
        }
      }
      constexpr size_t kMaxDeferredSent = 2u;
      size_t deferredSentEmitted = 0;
      for (auto &c : deferredSent) {
        if (deferredSentEmitted >= kMaxDeferredSent || static_cast<int>(out.size()) >= maxCandidates) break;
        const size_t before = out.size();
        pushUnique(std::move(c));
        if (out.size() > before) ++deferredSentEmitted;
      }
    }
    const bool hasExactMultiSylParse = hasExactMultiSylParseT3;
    for (const WordArc *a : fullArcs) {
      if (static_cast<int>(out.size()) >= maxCandidates) break;
      if (hasExactMultiSylParse && !a->exactFull && hasAbbrevToken(a->canonicalCode)) continue;
      if (hasExactMultiSylParse && fuzzyMask_ == 0 && !a->exactFull && a->edits == 0 && !a->isLatin) continue;
      pushUnique({a->text, {}, a->preedit, a->canonicalCode, n, a->unigram - a->extraCost + a->userBonus, a->learned,
                  false, a->exactFull, a->edits > 0, false});
    }
    for (const auto &c : ensureDeepFull()) {
      if (static_cast<int>(out.size()) >= maxCandidates) break;
      if (hasExactMultiSylParse && fuzzyMask_ == 0 && !c.exactFull && !c.hasSlip && !c.canonicalCode.empty()) continue;
      pushUnique(c);
    }

    // Also enumerate all remaining full-span abbreviation matches (2..4 initials) so abbreviation paging never truncates at 6.
    if (!hasExactMultiSylParse && static_cast<int>(out.size()) < maxCandidates) {
      struct AbbrWalk {
        size_t pos;
        uint8_t len;
        uint8_t inits[4];
        std::string preedit;
      };
      std::vector<AbbrWalk> astack;
      astack.push_back({start0, 0, {}, {}});
      std::vector<DecodedCandidate> deepAbbr;
      while (!astack.empty()) {
        AbbrWalk aw = std::move(astack.back());
        astack.pop_back();
        if (aw.pos == n && aw.len >= 2) {
          auto expandInit = [](uint8_t iid, uint8_t optsOut[2]) -> int {
            optsOut[0] = iid;
            if (iid == 25) { optsOut[1] = 26; return 2; }
            if (iid == 3) { optsOut[1] = 4; return 2; }
            if (iid == 19) { optsOut[1] = 20; return 2; }
            return 1;
          };
          uint8_t opts[4][2] = {};
          int cnt[4] = {};
          for (int i = 0; i < aw.len; ++i) cnt[i] = expandInit(aw.inits[i], opts[i]);
          const int combos = cnt[0] * (aw.len > 1 ? cnt[1] : 1) * (aw.len > 2 ? cnt[2] : 1) *
                             (aw.len > 3 ? cnt[3] : 1);
          for (int c = 0; c < combos; ++c) {
            uint8_t seq[4] = {};
            int rem = c;
            for (int i = 0; i < aw.len; ++i) {
              seq[i] = opts[i][rem % cnt[i]];
              rem /= cnt[i];
            }
            const uint32_t key = packAbbrKey(seq, aw.len);
            const float abbrCost = aw.len >= 3 ? 2.0f : kAbbrPenalty;
            for (uint32_t wid : dict_->abbrLookup(key)) {
              deepAbbr.push_back({dict_->wordText(wid), {}, aw.preedit, aw.preedit, n,
                                  dict_->wordUnigram(wid) - abbrCost, false, false, false, false, false});
            }
          }
          continue;
        }
        if (aw.pos >= n || aw.len >= 4) continue;
        for (const auto &sa : dag1[aw.pos]) {
          if (sa.kind != kArcInitial) continue;
          AbbrWalk nxt = aw;
          nxt.inits[nxt.len++] = sa.initId;
          const std::string_view rawSpan = activeInput.substr(sa.start, sa.end - sa.start);
          nxt.preedit = aw.preedit.empty() ? std::string(rawSpan) : (aw.preedit + " " + std::string(rawSpan));
          nxt.pos = sa.nextPos;
          astack.push_back(std::move(nxt));
        }
      }
      std::stable_sort(deepAbbr.begin(), deepAbbr.end(),
                       [](const DecodedCandidate &a, const DecodedCandidate &b) { return a.score > b.score; });
      for (auto &c : deepAbbr) {
        if (static_cast<int>(out.size()) >= maxCandidates) break;
        pushUnique(std::move(c));
      }
    }
  }

  // Tier 4: Prefix candidates in strictly descending character length (e.g. 3-char -> 2-char -> 1-char),
  // with aligned prefixes before unaligned prefixes within each length tier, followed by first-syllable
  // single characters beyond kMaxSinglePostings (score >= -15.0) inside the 1-char tier so every everyday
  // character stays reachable on OOV inputs without ever breaking monotonic length order (#760, #848).
  if (static_cast<int>(out.size()) < maxCandidates) {
    const bool hasExactMultiSylParse = hasExactMultiSylParseT3;
    const bool skipUnalignedMulti = hasExactMultiSylParse || (pass2Won && hasCanonSlipPrefix);
    const size_t maxAllowedPrefixLen = (!out.empty() && !isCommonSingleSyl) ? utf8CpCount(out[0].text) : SIZE_MAX;

    std::vector<DecodedCandidate> deepFirstSyl;
    float deepFirstFloor = kCommonSingleCharFloor;
    if (!out.empty() && !isCommonSingleSyl && static_cast<int>(out.size()) < maxCandidates) {
      const std::string &topPre = out[0].preedit;
      size_t s = 0;
      while (s < topPre.size() && (topPre[s] == ' ' || topPre[s] == '\'')) ++s;
      size_t e = s;
      while (e < topPre.size() && topPre[e] != ' ' && topPre[e] != '\'') ++e;
      const size_t firstLen = e - s;
      if (firstLen > 0 && start0 + firstLen < n) {
        const size_t firstEnd = start0 + firstLen;
        for (const auto &sa : dag1[start0]) {
          if ((sa.kind != kArcExact && sa.kind != kArcFuzzy) || sa.end != firstEnd || sa.nextPos >= n) continue;
          uint32_t tgt = 0;
          if (!dict_->trieStep(0, sa.sylId, tgt)) continue;
          const std::string rawSpan(activeInput.substr(sa.start, sa.end - sa.start));
          const std::string sylTxt(dict_->syllableText(sa.sylId));
          const auto posts = dict_->postingsFor(tgt);
          for (uint32_t packed : posts) {
            const uint32_t wid = postingWordId(packed);
            const float eff = dict_->wordUnigram(wid) - postingReadingPenalty(packed) - sa.cost;
            deepFirstSyl.push_back({dict_->wordText(wid), {}, rawSpan, sylTxt, sa.nextPos, eff, false, false,
                                    sa.kind == kArcExact, false, false});
          }
        }
        if (deepFirstSyl.empty() && pass2Won && !dag2.empty() && out[0].hasSlip && !topFirstCanon.empty()) {
          float minSlipCost = std::numeric_limits<float>::infinity();
          for (const auto &sa : dag2[start0]) {
            if (sa.kind != kArcSlip || sa.end != firstEnd || sa.nextPos >= n) continue;
            const std::string_view sylTxt = dict_->syllableText(sa.sylId);
            if (sylTxt != topFirstCanon) continue;
            uint32_t tgt = 0;
            if (!dict_->trieStep(0, sa.sylId, tgt)) continue;
            minSlipCost = std::min(minSlipCost, sa.cost);
            const std::string rawSpan(activeInput.substr(sa.start, sa.end - sa.start));
            const auto posts = dict_->postingsFor(tgt);
            for (uint32_t packed : posts) {
              const uint32_t wid = postingWordId(packed);
              const float eff = dict_->wordUnigram(wid) - postingReadingPenalty(packed) - sa.cost;
              deepFirstSyl.push_back({dict_->wordText(wid), {}, rawSpan, std::string(sylTxt), sa.nextPos, eff, false,
                                      false, false, true, false});
            }
          }
          if (std::isfinite(minSlipCost)) deepFirstFloor = kCommonSingleCharFloor - minSlipCost;
        }
        std::stable_sort(deepFirstSyl.begin(), deepFirstSyl.end(),
                         [](const DecodedCandidate &a, const DecodedCandidate &b) { return a.score > b.score; });
      }
    }

    size_t maxPrefixLen = 1;
    for (const WordArc *a : aligned) maxPrefixLen = std::max(maxPrefixLen, utf8CpCount(a->text));
    if (!skipUnalignedMulti) {
      for (const WordArc *a : unaligned) maxPrefixLen = std::max(maxPrefixLen, utf8CpCount(a->text));
    }
    maxPrefixLen = std::min(maxPrefixLen, maxAllowedPrefixLen);

    // Emit multi-character prefixes (len >= 2) strictly from longest down to 2-char.
    for (size_t len = maxPrefixLen; len >= 2 && static_cast<int>(out.size()) < maxCandidates; --len) {
      for (const WordArc *a : aligned) {
        if (static_cast<int>(out.size()) >= maxCandidates) break;
        if (utf8CpCount(a->text) != len) continue;
        pushUnique({a->text, {}, a->preedit, a->canonicalCode, a->nextPos, a->unigram - a->extraCost + a->userBonus,
                    a->learned, false, a->exactFull, a->edits > 0, false});
      }
      if (!skipUnalignedMulti) {
        for (const WordArc *a : unaligned) {
          if (static_cast<int>(out.size()) >= maxCandidates) break;
          if (utf8CpCount(a->text) != len) continue;
          pushUnique({a->text, {}, a->preedit, a->canonicalCode, a->nextPos, a->unigram - a->extraCost + a->userBonus,
                      a->learned, false, a->exactFull, false, false});
        }
      }
    }

    // Emit 1-character prefixes: aligned 1-char, common first-syllable deep chars, unaligned 1-char, then rare tail.
    for (const WordArc *a : aligned) {
      if (static_cast<int>(out.size()) >= maxCandidates) break;
      if (utf8CpCount(a->text) != 1) continue;
      pushUnique({a->text, {}, a->preedit, a->canonicalCode, a->nextPos, a->unigram - a->extraCost + a->userBonus,
                  a->learned, false, a->exactFull, a->edits > 0, false});
    }
    size_t deepFirstIdx = 0;
    size_t deepFirstAdded = 0;
    for (; deepFirstIdx < deepFirstSyl.size() && deepFirstAdded < 16 &&
           deepFirstSyl[deepFirstIdx].score >= deepFirstFloor;
         ++deepFirstIdx) {
      if (static_cast<int>(out.size()) >= maxCandidates) break;
      const size_t before = out.size();
      pushUnique(std::move(deepFirstSyl[deepFirstIdx]));
      if (out.size() > before) ++deepFirstAdded;
    }
    for (const WordArc *a : unaligned) {
      if (static_cast<int>(out.size()) >= maxCandidates) break;
      if (utf8CpCount(a->text) != 1) continue;
      pushUnique({a->text, {}, a->preedit, a->canonicalCode, a->nextPos, a->unigram - a->extraCost + a->userBonus,
                  a->learned, false, a->exactFull, false, false});
    }
    for (; deepFirstIdx < deepFirstSyl.size(); ++deepFirstIdx) {
      if (static_cast<int>(out.size()) >= maxCandidates) break;
      // On exact multi-syllable parses, keep all common first-syllable characters (>= deepFirstFloor)
      // reachable in deep paging while still excluding ultra-rare/ext-A tail characters (< deepFirstFloor, #843, #877).
      if (hasExactMultiSylParse && deepFirstSyl[deepFirstIdx].score < deepFirstFloor) break;
      pushUnique(std::move(deepFirstSyl[deepFirstIdx]));
    }
    // Single-syllable inputs keep any remaining non-sentence full-span candidates in deep paging as before.
    if (isCommonSingleSyl) {
      for (const auto &c : full) {
        if (static_cast<int>(out.size()) >= maxCandidates) break;
        pushUnique(c);
      }
    }
  }

  // --- English & CN-EN auxiliary candidates (demoted below exact Han matches) ---
  if (!compact.empty() && static_cast<int>(out.size()) < maxCandidates) {
    const auto latn = dict_->lookupLatin(compact);
    for (const auto &lm : latn) {
      if (lm.kind == 2) continue;  // pinned Han shortcuts already handled above
      pushUnique({std::string(lm.text), {}, compact, {}, n, lm.score, false, false, false, false, false});
    }
  }

  // Guaranteed non-empty fallback (#563) when input has no valid Han, prefix, or Latin/CN-EN candidates (e.g. "vvv").
  if (out.empty() && !compact.empty()) {
    pushUnique({compact, {}, compact, {}, n, -100.0f, false, true, false, false, true});
  }

  // --- Emoji candidates (when emoji=true, place primary emoji right after top Han candidate and any secondary
  // emojis after the top 4 slots so homophones stay inside top-3 and zh_lm's kScored=4 window) ---
  // Insert unconditionally before truncating so candidate indices are prefix-consistent for any maxCandidates.
  if (includeEmoji && !out.empty()) {
    const auto emojis = dict_->lookupEmoji(out[0].text);
    if (!emojis.empty()) {
      const std::string topPre = out[0].preedit;
      const size_t topRawEnd = out[0].rawEnd;
      const float topScore = out[0].score;
      size_t inserted = 0;
      for (const std::string &emo : emojis) {
        if (!seen.insert(emo).second) continue;
        const size_t insertAt = inserted == 0 ? std::min<size_t>(1, out.size()) : std::min<size_t>(4 + inserted - 1, out.size());
        out.insert(out.begin() + static_cast<ptrdiff_t>(insertAt),
                   {emo, {}, topPre, {}, topRawEnd, topScore - 0.1f, false, false, false, false, false});
        ++inserted;
      }
      if (static_cast<int>(out.size()) > maxCandidates) out.resize(static_cast<size_t>(maxCandidates));
    }
  }

  return out;
}

std::vector<DecodedCandidate> PinyinLattice::decodeCorrections(std::string_view activeInput, int maxCandidates) const {
  if (!dict_ || !dict_->valid() || activeInput.empty() || maxCandidates <= 0) return {};
  const std::string compact = stripQuotes(activeInput);
  if (compact.empty()) return {};
  // Skip corrections when the entire input is a full-span 2-initial dictionary abbreviation
  // (e.g. wr / wr' -> 微软, bs -> 不是, zhr -> 主任) and not a single-syllable prefix, since a 1-char
  // neighbor-key typo (而/吧/这) can otherwise outscore a 2-char ABBR word. Longer abbreviations
  // (3..4 initials) and partial-last prefixes compete directly inside correctionsOnly with hasSlip=false.
  const auto [pLo, pHi] = dict_->syllablePrefixRange(compact);
  if (pLo > pHi) {
    const auto dag1 = parseSyllables(activeInput, false);
    const size_t n = activeInput.size();
    const size_t start0 = skipQuotes(activeInput, 0);
    struct AbbrWalk {
      size_t pos;
      uint8_t len;
      uint8_t inits[2];
    };
    std::vector<AbbrWalk> astack;
    astack.push_back({start0, 0, {}});
    while (!astack.empty()) {
      AbbrWalk aw = astack.back();
      astack.pop_back();
      if (aw.pos == n && aw.len == 2) {
        auto expandInit = [](uint8_t iid, uint8_t optsOut[2]) -> int {
          optsOut[0] = iid;
          if (iid == 25) { optsOut[1] = 26; return 2; }
          if (iid == 3) { optsOut[1] = 4; return 2; }
          if (iid == 19) { optsOut[1] = 20; return 2; }
          return 1;
        };
        uint8_t opts[2][2] = {};
        int cnt[2] = {};
        for (int i = 0; i < 2; ++i) cnt[i] = expandInit(aw.inits[i], opts[i]);
        for (int a = 0; a < cnt[0]; ++a) {
          for (int b = 0; b < cnt[1]; ++b) {
            uint8_t seq[2] = {opts[0][a], opts[1][b]};
            if (!dict_->abbrLookup(packAbbrKey(seq, 2)).empty()) return {};
          }
        }
        continue;
      }
      if (aw.pos >= n || aw.len >= 2) continue;
      for (const auto &sa : dag1[aw.pos]) {
        if (sa.kind != kArcInitial) continue;
        AbbrWalk nxt = aw;
        nxt.inits[nxt.len++] = sa.initId;
        nxt.pos = sa.nextPos;
        astack.push_back(nxt);
      }
    }
  }
  const auto dag2 = parseSyllables(activeInput, true);
  // Cost-priced slip lattice (matching Rime's sebtype_corr): exact parses compete with slips on equal footing
  // without a hard edit count cap so multi-syllable fuzzy inputs (e.g. zengfuzaosang -> 政府招商)
  // decode in O(N) while clean exact inputs (e.g. daguo -> 大国, toutai -> 投胎) never emit bogus corrections.
  const auto lattice2 = buildWordLattice(activeInput, dag2, nullptr, true, 2, true);
  auto best = runViterbiNBest(activeInput, lattice2, maxCandidates, -1, false);
  if (best.empty() || !best[0].hasSlip || best[0].hasPassthrough) return {};
  std::erase_if(best, [](const DecodedCandidate &c) { return !c.hasSlip || c.hasPassthrough; });
  return best;
}

// ============================================================================
// 9-key (T9 / 九宫格) Pinyin Lattice Decoder & Syllable-Prefix Sidebar (#739)
// ============================================================================

std::vector<std::vector<PinyinLattice::SylArc>> PinyinLattice::parseNineKeySyllables(
    std::string_view input, const std::vector<LockedSyllable> &lockedSyls) const {
  const size_t n = input.size();
  std::vector<std::vector<SylArc>> dag(n + 1);
  if (!dict_ || !dict_->valid() || n == 0) return dag;

  // Map locked syllable spans and next lock boundary for every byte position
  std::vector<const LockedSyllable *> lockedAt(n, nullptr);
  std::vector<bool> insideLocked(n, false);
  std::vector<size_t> nextLockStart(n + 1, n);
  for (const auto &ls : lockedSyls) {
    if (ls.rawStart >= n || ls.rawEnd > n || ls.rawStart >= ls.rawEnd) continue;
    lockedAt[ls.rawStart] = &ls;
    const size_t blockFrom = ls.isPrefix ? (ls.rawStart + 1) : ls.rawStart;
    for (size_t p = blockFrom; p < ls.rawEnd; ++p) insideLocked[p] = true;
  }
  {
    size_t nextL = n;
    for (size_t p = n; p-- > 0;) {
      nextLockStart[p] = nextL;
      if (lockedAt[p]) nextL = p;
    }
  }

  auto hasExactTrieMatch = [&](std::string_view sub) -> bool {
    auto it = nineKeyExactMap_.find(std::string(sub));
    if (it == nineKeyExactMap_.end() || it->second.empty()) return false;
    return sylTrieExists_[it->second[0]];
  };

  for (size_t pos = 0; pos < n; ++pos) {
    if (input[pos] == '\'') continue;
    if (const LockedSyllable *ls = lockedAt[pos]) {
      const uint16_t start = static_cast<uint16_t>(ls->rawStart);
      const uint16_t end = static_cast<uint16_t>(ls->rawEnd);
      const uint16_t nextP = static_cast<uint16_t>(std::min(ls->nextPos, n));
      if (!ls->isPrefix && ls->sylId != 0) {
        dag[pos].push_back({start, end, nextP, ls->sylId, 1, 0, ls->initId, 0.0f, kArcExact, 0, true});
        continue;
      }
      // Partial-syllable or single-letter prefix lock (e.g. "h", "b", "sh", "zho"):
      // allow following digits without an intervening '\'' to continue completing the locked syllable,
      // and expand all dictionary syllables starting with ls->text when at the end of input.
      const auto [pLo, pHi] = dict_->syllablePrefixRange(ls->text);
      const size_t minLen = ls->rawEnd - ls->rawStart;
      const bool explicitSepAfter = ls->nextPos > ls->rawEnd;
      const size_t limit = explicitSepAfter ? ls->rawEnd : std::min(n, nextLockStart[pos]);
      size_t maxLen = 0;
      while (pos + maxLen < limit && maxLen < 6 && input[pos + maxLen] != '\'') ++maxLen;

      bool anyExactMatch = false;
      if (pLo <= pHi) {
        for (size_t len = minLen; len <= maxLen; ++len) {
          const std::string sub(input.substr(pos, len));
          const uint16_t ePos = static_cast<uint16_t>(pos + len);
          const uint16_t nPos = static_cast<uint16_t>(skipQuotes(input, ePos));
          if (auto it = nineKeyExactMap_.find(sub); it != nineKeyExactMap_.end()) {
            for (uint16_t sid : it->second) {
              if (sid < pLo || sid > pHi) continue;
              if (sylTrieExists_[sid]) anyExactMatch = true;
              dag[pos].push_back({start, ePos, nPos, sid, 1, 0, dict_->syllable(sid).initId, 0.0f, kArcExact, 0,
                                  explicitSepAfter});
            }
          }
          if (!nineKeyFuzzyMap_.empty()) {
            if (auto fit = nineKeyFuzzyMap_.find(sub); fit != nineKeyFuzzyMap_.end()) {
              size_t added = 0;
              for (const auto &ft : fit->second) {
                if (ft.sylId < pLo || ft.sylId > pHi) continue;
                dag[pos].push_back({start, ePos, nPos, ft.sylId, 1, 0, dict_->syllable(ft.sylId).initId, ft.cost,
                                    kArcFuzzy, 0, explicitSepAfter});
                if (++added >= 4) break;
              }
            }
          }
        }
        // Prefix-constrained partial-last arc (covers both lone "4"->lock "h" and mid-syllable "42"->lock "h")
        if (pos + maxLen == n && maxLen >= minLen && maxLen <= 5) {
          const float pCost = anyExactMatch ? (kPartialLastCost + 0.5f) : kPartialLastCost;
          dag[pos].push_back({start, static_cast<uint16_t>(n), static_cast<uint16_t>(n), 0, pLo, pHi, ls->initId,
                              pCost, kArcPartialLast, 0, false});
        }
      }
      // Keep initial arc available for short abbreviations (e.g. 9->lock w + 6 -> 我们) or explicit separator
      if (ls->initId != 0 && ls->text == initialTextOf(ls->initId) && (n <= 8 || explicitSepAfter || !anyExactMatch)) {
        dag[pos].push_back({start, end, nextP, 0, 1, 0, ls->initId, 0.0f, kArcInitial, 0, explicitSepAfter});
      }
      continue;
    }
    if (insideLocked[pos]) continue;

    // Span cannot cross '\'' or any subsequent locked syllable start
    const size_t limit = std::min(n, nextLockStart[pos]);
    size_t maxLen = 0;
    while (pos + maxLen < limit && maxLen < 6 && input[pos + maxLen] != '\'') ++maxLen;
    if (maxLen == 0) continue;

    bool anyExactAtPos = false;

    // 1. Exact & Fuzzy syllable arcs (len 1..maxLen)
    for (size_t len = 1; len <= maxLen; ++len) {
      const std::string sub(input.substr(pos, len));
      const uint16_t end = static_cast<uint16_t>(pos + len);
      const uint16_t nextP = static_cast<uint16_t>(skipQuotes(input, end));
      if (auto it = nineKeyExactMap_.find(sub); it != nineKeyExactMap_.end()) {
        for (uint16_t sid : it->second) {
          if (sylTrieExists_[sid]) anyExactAtPos = true;
          dag[pos].push_back({static_cast<uint16_t>(pos), end, nextP, sid, 1, 0, dict_->syllable(sid).initId, 0.0f,
                              kArcExact, 0, false});
        }
      }
      if (!nineKeyFuzzyMap_.empty()) {
        if (auto fit = nineKeyFuzzyMap_.find(sub); fit != nineKeyFuzzyMap_.end()) {
          size_t added = 0;
          for (const auto &ft : fit->second) {
            dag[pos].push_back({static_cast<uint16_t>(pos), end, nextP, ft.sylId, 1, 0,
                                dict_->syllable(ft.sylId).initId, ft.cost, kArcFuzzy, 0, false});
            if (++added >= 4) break;
          }
        }
      }
    }

    // 2. Partial-last syllable arc (only when reaching exact end of input with no trailing '\'').
    //    Unlike 26-key, a 9-key span can be an exact syllable for one letter choice (e.g. "46" -> "hm")
    //    while simultaneously being a prefix for another ("ho" -> "hou" in "72646" -> "然后"), so allow
    //    partial-last whenever longer syllables share this digit prefix, pricing it above common exact matches.
    if (pos + maxLen == n && maxLen >= 1 && maxLen <= 5) {
      const std::string_view sub = input.substr(pos, maxLen);
      auto exactIt = nineKeyExactMap_.find(std::string(sub));
      const bool hasExact = exactIt != nineKeyExactMap_.end() && !exactIt->second.empty() &&
                            sylTrieExists_[exactIt->second[0]];
      const float bestExactUni = hasExact ? sylBestUnigram_[exactIt->second[0]] : -15.0f;
      bool canSplitExact = false;
      if (!hasExact && maxLen >= 2) {
        for (size_t k = 1; k < maxLen; ++k) {
          if (hasExactTrieMatch(sub.substr(0, k)) && hasExactTrieMatch(sub.substr(k))) {
            canSplitExact = true;
            break;
          }
        }
      }
      auto pit = nineKeyPrefixMap_.find(std::string(sub));
      if (pit != nineKeyPrefixMap_.end() && !pit->second.empty()) {
        float cost = kPartialLastCost;
        if (canSplitExact) {
          cost += 3.0f;
        } else if (maxLen == 1 && hasExact) {
          // Digit '6' covers m/n/o (allow smooth partial completion like 966 -> 我们),
          // while '2'/'3' (a/e) pay the same +1.5f vowel split guard as 26-key.
          cost += (sub[0] == '6') ? 0.5f : 1.5f;
        } else if (hasExact && bestExactUni > -9.0f) {
          // Only penalize when a common exact syllable exists (skip rare interjections like "hm" on "46")
          cost += 1.0f;
        }
        const uint16_t skipStandaloneFlag = (maxLen == 1 && hasExact) ? 1 : 0;
        dag[pos].push_back({static_cast<uint16_t>(pos), static_cast<uint16_t>(n), static_cast<uint16_t>(n),
                            skipStandaloneFlag, 1, dict_->syllableCount(), 0, cost, kArcPartialLast, 0, false});
      }
    }

    // 3. Initial arcs (for abbreviations on short inputs <= 8 digits, or fallback coverage when no exact syllable exists)
    if (n <= 8 || !anyExactAtPos) {
      uint8_t inits[4] = {};
      const int cnt = nineKeySingleInitials(input[pos], inits);
      const uint16_t end1 = static_cast<uint16_t>(pos + 1);
      const uint16_t next1 = static_cast<uint16_t>(skipQuotes(input, end1));
      for (int i = 0; i < cnt; ++i) {
        dag[pos].push_back({static_cast<uint16_t>(pos), end1, next1, 0, 1, 0, inits[i], 0.0f, kArcInitial, 0, false});
      }
      if (n <= 8 && maxLen >= 2) {
        if (const uint8_t dig = nineKeyDigraphInitial(input[pos], input[pos + 1]); dig != 0) {
          const uint16_t end2 = static_cast<uint16_t>(pos + 2);
          const uint16_t next2 = static_cast<uint16_t>(skipQuotes(input, end2));
          dag[pos].push_back({static_cast<uint16_t>(pos), end2, next2, 0, 1, 0, dig, 0.0f, kArcInitial, 0, false});
        }
      }
    }
  }
  return dag;
}

std::vector<std::vector<PinyinLattice::WordArc>> PinyinLattice::buildNineKeyWordLattice(
    std::string_view input, const std::vector<std::vector<SylArc>> &sylDag,
    const std::vector<LockedSyllable> &lockedSyls, const UserStore *store, size_t unlockedStart) const {
  const size_t n = input.size();
  std::vector<std::vector<WordArc>> lattice(n + 1);
  if (!dict_ || !dict_->valid() || n == 0) return lattice;

  const size_t start0 = skipQuotes(input, 0);

  // Track reachable byte positions from start0
  std::vector<bool> reachable(n + 1, false);
  reachable[start0] = true;
  for (size_t pos = start0; pos < n; ++pos) {
    if (!reachable[pos]) continue;
    for (const auto &sa : sylDag[pos]) {
      if (sa.nextPos <= n) reachable[sa.nextPos] = true;
    }
    if (pos + 1 <= n && sylDag[pos].empty()) reachable[skipQuotes(input, pos + 1)] = true;
  }

  auto learnedOutranks = [](const WordArc &a, const WordArc &b) -> bool {
    if (a.myWord != b.myWord) return a.myWord > b.myWord;
    if (a.myWord) {
      if (a.userWeight != b.userWeight) return a.userWeight > b.userWeight;
      return a.extraCost < b.extraCost;
    }
    if (a.userCommits != b.userCommits) return a.userCommits > b.userCommits;
    if (a.userLastTime != b.userLastTime) return a.userLastTime > b.userLastTime;
    return (a.userBonus - a.extraCost) > (b.userBonus - b.extraCost);
  };

  // O(1) dedup per startPos keyed by (end, text)
  std::unordered_map<std::string, size_t> posDedup;
  posDedup.reserve(128);
  std::string dedupKey;
  auto addArc = [&](size_t pos, WordArc arc) {
    dedupKey.clear();
    dedupKey.push_back(static_cast<char>(arc.end & 0xFFu));
    dedupKey.push_back(static_cast<char>((arc.end >> 8) & 0xFFu));
    dedupKey.append(arc.text);
    auto &vec = lattice[pos];
    if (auto it = posDedup.find(dedupKey); it != posDedup.end()) {
      auto &ex = vec[it->second];
      const float exVal = ex.unigram - ex.extraCost + ex.userBonus;
      const float nwVal = arc.unigram - arc.extraCost + arc.userBonus;
      if ((arc.learned && !ex.learned) || (arc.learned && ex.learned && learnedOutranks(arc, ex)) ||
          (!ex.learned && nwVal > exVal)) {
        ex = std::move(arc);
      }
      return;
    }
    posDedup.emplace(dedupKey, vec.size());
    vec.push_back(std::move(arc));
  };

  auto joinPreedit = [](const std::string &prev, bool prevSep, std::string_view next) {
    if (prev.empty()) return std::string(next);
    std::string out;
    out.reserve(prev.size() + 1 + next.size());
    out.append(prev);
    out.push_back(prevSep ? '\'' : ' ');
    out.append(next);
    return out;
  };

  struct WalkFrame {
    uint32_t trieTarget;
    size_t pos;
    uint8_t depth;
    float cost;
    bool exactFull;
    bool prevSep;
    uint16_t uSylId;
    uint16_t uEnd;
    uint16_t uNext;
    std::string preedit;
    std::string code;
  };
  std::deque<WalkFrame> queue;

  for (size_t startPos = start0; startPos < n; ++startPos) {
    if (!reachable[startPos] || input[startPos] == '\'') continue;
    posDedup.clear();

    // 1a. Bounded Static Trie BFS walk from startPos (BFS ensures depth-1/2 words are never starved by deep branches)
    queue.clear();
    queue.push_back({0, startPos, 0, 0.0f, true, false, 0, 0, 0, {}, {}});
    int expansions = 0;
    while (!queue.empty() && expansions < kMaxNineKeyTrieExpansions) {
      WalkFrame f = std::move(queue.front());
      queue.pop_front();
      ++expansions;
      if (f.pos >= n || f.depth >= kMaxWordSyls) continue;
      if (f.trieTarget & kTrieLeafBit) continue;

      for (const auto &sa : sylDag[f.pos]) {
        if (sa.kind == kArcInitial || sa.kind == kArcSlip) continue;
        const uint8_t nextDepth = static_cast<uint8_t>(f.depth + 1);
        const bool curSep = sa.locked || (sa.nextPos > sa.end);

        if (sa.kind == kArcPartialLast) {
          // For 1-digit exact syllables (2=a, 3=e, 6=o/m/n), only expand partial-last inside multi-syllable words.
          if (sa.sylId != 0 && nextDepth == 1) continue;
          const std::string_view sub = input.substr(sa.start, sa.end - sa.start);
          struct PartialHit {
            float uni;
            float pen;
            uint32_t wordId;
            uint16_t sylId;
          };
          std::vector<PartialHit> hits;
          const uint16_t nSyl = dict_->syllableCount();
          const uint16_t loSyl = sa.loSyl <= sa.hiSyl ? sa.loSyl : 1;
          const uint16_t hiSyl = sa.loSyl <= sa.hiSyl ? sa.hiSyl : nSyl;
          const bool constrainedPrefix = (loSyl > 1 || hiSyl < nSyl);
          if (f.trieTarget == 0) {
            if (constrainedPrefix) {
              // Prefix-locked span (e.g. "4"->lock "h", "946"->lock "zho"): inspect all matching syllables in [loSyl, hiSyl]
              dict_->trieRange(0, loSyl, hiSyl, [&](uint16_t sid, uint32_t tgt) {
                if (sid >= sylDigits_.size()) return;
                const std::string &sd = sylDigits_[sid];
                if (sd.size() < sub.size() || !std::string_view(sd).starts_with(sub)) return;
                const auto posts = dict_->postingsFor(tgt);
                for (size_t i = 0; i < posts.size() && i < 4; ++i) {
                  const uint32_t wid = postingWordId(posts[i]);
                  hits.push_back({dict_->wordUnigram(wid), postingReadingPenalty(posts[i]), wid, sid});
                }
              });
            } else if (auto pit = nineKeyPrefixMap_.find(std::string(sub)); pit != nineKeyPrefixMap_.end()) {
              const size_t maxSylCheck = std::min<size_t>(pit->second.size(), 24);
              for (size_t si = 0; si < maxSylCheck; ++si) {
                const uint16_t sid = pit->second[si];
                uint32_t tgt = 0;
                if (!dict_->trieStep(0, sid, tgt)) continue;
                const auto posts = dict_->postingsFor(tgt);
                for (size_t i = 0; i < posts.size() && i < 3; ++i) {
                  const uint32_t wid = postingWordId(posts[i]);
                  hits.push_back({dict_->wordUnigram(wid), postingReadingPenalty(posts[i]), wid, sid});
                }
              }
            }
          } else {
            dict_->trieRange(f.trieTarget, loSyl, hiSyl, [&](uint16_t sid, uint32_t tgt) {
              if (sid >= sylDigits_.size()) return;
              const std::string &sd = sylDigits_[sid];
              if (sd.size() <= sub.size() || !std::string_view(sd).starts_with(sub)) return;
              const auto posts = dict_->postingsFor(tgt);
              for (size_t i = 0; i < posts.size() && i < 3; ++i) {
                const uint32_t wid = postingWordId(posts[i]);
                hits.push_back({dict_->wordUnigram(wid), postingReadingPenalty(posts[i]), wid, sid});
              }
            });
          }
          if (!hits.empty()) {
            std::sort(hits.begin(), hits.end(), [](const PartialHit &a, const PartialHit &b) {
              const float sa = a.uni - a.pen;
              const float sb = b.uni - b.pen;
              if (sa != sb) return sa > sb;
              return a.wordId != b.wordId ? a.wordId < b.wordId : a.sylId < b.sylId;
            });
            const size_t keep =
                (nextDepth == 1 && constrainedPrefix) ? kMaxSinglePostings
                                                      : (nextDepth == 1 ? kNineKeySinglePostings : kNineKeyMultiPostings);
            const float partialExtra = (nextDepth == 1 && startPos > start0 && sub.size() == 1) ? 5.0f : 0.0f;
            for (size_t i = 0; i < hits.size() && i < keep; ++i) {
              const std::string_view sylTxt = dict_->syllableText(hits[i].sylId);
              const std::string_view shownPart = sylTxt.substr(0, std::min(sylTxt.size(), sub.size()));
              const std::string pre = joinPreedit(f.preedit, f.prevSep, shownPart);
              const std::string code = f.code.empty() ? std::string(sylTxt) : (f.code + " " + std::string(sylTxt));
              const uint32_t bgWid = (nextDepth == 1 && hits[i].pen > 0.5f) ? UINT32_MAX : hits[i].wordId;
              addArc(startPos,
                     {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, bgWid, dict_->wordText(hits[i].wordId),
                      pre, code, hits[i].uni, f.cost + sa.cost + hits[i].pen + partialExtra, 0.0f, nextDepth, 0,
                      nextDepth > 1, false, false, false, curSep, f.uSylId, f.uEnd, f.uNext});
            }
          }
          continue;
        }

        // Exact or Fuzzy syllable
        uint32_t nextTarget = 0;
        if (!dict_->trieStep(f.trieTarget, sa.sylId, nextTarget)) continue;

        const std::string_view sylTxt = dict_->syllableText(sa.sylId);
        std::string nextPre = joinPreedit(f.preedit, f.prevSep, sylTxt);
        std::string nextCode = f.code.empty() ? std::string(sylTxt) : (f.code + " " + std::string(sylTxt));
        const bool nextExact = f.exactFull && (sa.kind == kArcExact);
        const float nextCost = f.cost + sa.cost;
        const uint16_t uSylId = (sa.start == unlockedStart && sa.kind == kArcExact) ? sa.sylId : f.uSylId;
        const uint16_t uEnd = (sa.start == unlockedStart && sa.kind == kArcExact) ? sa.end : f.uEnd;
        const uint16_t uNext = (sa.start == unlockedStart && sa.kind == kArcExact) ? sa.nextPos : f.uNext;

        const auto posts = dict_->postingsFor(nextTarget);
        const size_t cap = (startPos == start0 && sa.nextPos == n && nextDepth == 1)
                               ? kMaxSinglePostings
                               : (nextDepth == 1 ? kNineKeySinglePostings : kNineKeyMultiPostings);
        for (size_t i = 0; i < posts.size() && i < cap; ++i) {
          const uint32_t wid = postingWordId(posts[i]);
          const float uni = dict_->wordUnigram(wid);
          const float rpen = postingReadingPenalty(posts[i]);
          const uint32_t bgWid = (nextDepth == 1 && rpen > 0.5f) ? UINT32_MAX : wid;
          addArc(startPos,
                 {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, bgWid, dict_->wordText(wid), nextPre, nextCode,
                  uni, nextCost + rpen, 0.0f, nextDepth, 0, nextDepth > 1, false, nextExact, false, curSep, uSylId,
                  uEnd, uNext});
        }

        if (!(nextTarget & kTrieLeafBit) && nextDepth < kMaxWordSyls && sa.nextPos < n) {
          queue.push_back({nextTarget, sa.nextPos, nextDepth, nextCost, nextExact, curSep, uSylId, uEnd, uNext,
                           std::move(nextPre), std::move(nextCode)});
        }
      }
    }

    // 1b. UserStore exact syllable matches (pruned in O(1) by UserStore::hasCodePrefix)
    if (store) {
      struct UserFrame {
        size_t pos;
        uint32_t trieTarget;
        uint8_t depth;
        float cost;
        float minSylUni;
        bool exactFull;
        bool prevSep;
        uint16_t uSylId;
        uint16_t uEnd;
        uint16_t uNext;
        std::string preedit;
        std::string code;
      };
      std::vector<UserFrame> ustack;
      ustack.push_back({startPos, 0, 0, 0.0f, 0.0f, true, false, 0, 0, 0, {}, {}});
      int uExp = 0;
      while (!ustack.empty() && uExp < kMaxNineKeyUserExpansions) {
        UserFrame uf = std::move(ustack.back());
        ustack.pop_back();
        ++uExp;
        if (uf.pos >= n || uf.depth >= 32) continue;
        for (const auto &sa : sylDag[uf.pos]) {
          if (sa.kind != kArcExact && sa.kind != kArcFuzzy) continue;
          const std::string_view sylTxt = dict_->syllableText(sa.sylId);
          std::string nextCode = uf.code.empty() ? std::string(sylTxt) : (uf.code + " " + std::string(sylTxt));
          if (!store->hasCodePrefix(nextCode)) continue;
          uint32_t nextTrie = UINT32_MAX;
          if (uf.trieTarget != UINT32_MAX && !(uf.trieTarget & kTrieLeafBit)) {
            if (!dict_->trieStep(uf.trieTarget, sa.sylId, nextTrie)) nextTrie = UINT32_MAX;
          }
          const float sylUni =
              (sa.sylId < sylBestUnigram_.size()) ? sylBestUnigram_[sa.sylId] : -12.0f;
          const float nextMinSylUni = uf.depth == 0 ? sylUni : std::min(uf.minSylUni, sylUni);
          const uint8_t nextDepth = static_cast<uint8_t>(uf.depth + 1);
          const bool curSep = sa.locked || (sa.nextPos > sa.end);
          std::string nextPre = joinPreedit(uf.preedit, uf.prevSep, sylTxt);
          const bool nextExact = uf.exactFull && (sa.kind == kArcExact);
          const bool isFullSpan = (startPos == start0 && sa.nextPos == n);
          const uint16_t uSylId = (sa.start == unlockedStart && sa.kind == kArcExact) ? sa.sylId : uf.uSylId;
          const uint16_t uEnd = (sa.start == unlockedStart && sa.kind == kArcExact) ? sa.end : uf.uEnd;
          const uint16_t uNext = (sa.start == unlockedStart && sa.kind == kArcExact) ? sa.nextPos : uf.uNext;
          const auto matches = store->lookupExact(nextCode);
          for (size_t mi = 0; mi < matches.size(); ++mi) {
            const auto &um = matches[mi];
            const float rankTie = -static_cast<float>(mi) * 0.01f;
            uint32_t dictWid = UINT32_MAX;
            float dictUni = 0.0f;
            bool inDict = false;
            if (nextTrie != UINT32_MAX) {
              for (uint32_t packed : dict_->postingsFor(nextTrie)) {
                const uint32_t wid = postingWordId(packed);
                if (dict_->wordText(wid) == um.text) {
                  const float rpen = postingReadingPenalty(packed);
                  dictUni = dict_->wordUnigram(wid) - rpen;
                  dictWid = (nextDepth == 1 && rpen > 0.5f) ? UINT32_MAX : wid;
                  inDict = true;
                  break;
                }
              }
            }
            float baseUni = -2.0f;
            float bonus = 0.0f;
            if (isFullSpan) {
              const float freqBoost = um.learned && !um.myWord
                                          ? std::min(2.0f, 0.25f * std::log1p(static_cast<float>(std::max(um.commits, 0))))
                                          : 0.0f;
              bonus = (um.myWord ? kMyWordBonus : um.learned ? kLearnedBonus : kUserWordBonus) + freqBoost + rankTie;
            } else {
              const float oovUni = std::clamp(nextMinSylUni - 2.5f, -14.0f, -6.0f);
              baseUni = inDict ? dictUni : oovUni;
              const float freqBoost = um.learned && !um.myWord
                                          ? std::min(1.0f, 0.25f * std::log1p(static_cast<float>(std::max(um.commits, 0))))
                                          : 0.0f;
              bonus = (um.myWord ? kSubSpanMyWordBonus
                                 : um.learned ? (kSubSpanLearnedBase + freqBoost) : kSubSpanUserWordBonus) +
                      rankTie;
            }
            addArc(startPos,
                   {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, dictWid, um.text, nextPre, nextCode, baseUni,
                    uf.cost + sa.cost, bonus, nextDepth, 0, nextDepth > 1, um.learned, nextExact, false, curSep, uSylId,
                    uEnd, uNext, um.myWord, um.commits, um.lastTime, um.weight});
          }
          if (nextDepth < 32 && sa.nextPos < n) {
            ustack.push_back({sa.nextPos, nextTrie, nextDepth, uf.cost + sa.cost, nextMinSylUni, nextExact, curSep,
                              uSylId, uEnd, uNext, std::move(nextPre), std::move(nextCode)});
          }
        }
      }
    }

    // 2. Abbreviation Index (2..4 consecutive Initial arcs, enabled for short 9-key inputs n <= 8)
    if (n <= 8) {
      const uint8_t maxAbbrLen = (startPos == start0) ? 4 : (n <= 6 ? 3 : 2);
      struct AbbrFrame {
        size_t pos;
        uint8_t len;
        bool prevSep;
        uint8_t inits[4];
        std::string preedit;
      };
      std::vector<AbbrFrame> astack;
      astack.push_back({startPos, 0, false, {}, {}});
      int aExp = 0;
      int aLookups = 0;
      while (!astack.empty() && aExp < kMaxNineKeyAbbrExpansions && aLookups < kMaxNineKeyAbbrLookups) {
        AbbrFrame af = std::move(astack.back());
        astack.pop_back();
        ++aExp;
        if (af.pos >= n || af.len >= maxAbbrLen) continue;
        for (const auto &sa : sylDag[af.pos]) {
          if (sa.kind != kArcInitial) continue;
          AbbrFrame nxt = af;
          nxt.inits[nxt.len++] = sa.initId;
          const std::string_view initTxt = initialTextOf(sa.initId);
          nxt.preedit = joinPreedit(af.preedit, af.prevSep, initTxt);
          const bool curSep = sa.locked || (sa.nextPos > sa.end);
          nxt.prevSep = curSep;
          nxt.pos = sa.nextPos;

          if (nxt.len >= 2) {
            uint8_t opts[4][2] = {};
            int cnt[4] = {};
            for (int i = 0; i < nxt.len; ++i) cnt[i] = expandAbbrInit(nxt.inits[i], opts[i]);
            const int totalCombos = cnt[0] * (nxt.len > 1 ? cnt[1] : 1) * (nxt.len > 2 ? cnt[2] : 1) *
                                    (nxt.len > 3 ? cnt[3] : 1);
            for (int combo = 0; combo < totalCombos && aLookups < kMaxNineKeyAbbrLookups; ++combo) {
              ++aLookups;
              uint8_t seq[4] = {};
              int rem = combo;
              for (int i = 0; i < nxt.len; ++i) {
                seq[i] = opts[i][rem % cnt[i]];
                rem /= cnt[i];
              }
              const uint32_t key = packAbbrKey(seq, nxt.len);
              const auto wids = dict_->abbrLookup(key);
              const size_t cap = std::min<size_t>(wids.size(), 6);
              const float abbrCost =
                  nxt.len >= 4 ? kNineKeyAbbr4Penalty : (nxt.len == 3 ? kNineKeyAbbr3Penalty : kNineKeyAbbr2Penalty);
              for (size_t i = 0; i < cap; ++i) {
                const uint32_t wid = wids[i];
                addArc(startPos, {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, wid, dict_->wordText(wid),
                                  nxt.preedit, nxt.preedit, dict_->wordUnigram(wid), abbrCost, 0.0f, nxt.len, 0, true,
                                  false, false, false, curSep, 0, 0, 0});
              }
              // In 9-key, only apply UserStore abbreviation matches across the FULL span and charge the proper
              // 9-key abbreviation penalty so learned words (e.g. 我们) never glue onto trailing digits (966 -> 我们哦).
              if (store && startPos == start0 && sa.nextPos == n) {
                const auto amatches = store->lookupAbbr(key);
                for (size_t mi = 0; mi < amatches.size(); ++mi) {
                  const auto &um = amatches[mi];
                  const float rankTie = -static_cast<float>(mi) * 0.01f;
                  const float bonus = (um.myWord ? kMyWordBonus : 1.5f) + rankTie;
                  addArc(startPos, {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, UINT32_MAX, um.text,
                                    nxt.preedit, um.code, -2.0f, abbrCost, bonus, nxt.len, 0, true, um.myWord, false,
                                    false, curSep, 0, 0, 0, um.myWord, um.commits, um.lastTime, um.weight});
                }
              }
            }
          }
          if (nxt.len < maxAbbrLen && nxt.pos < n) astack.push_back(std::move(nxt));
        }
      }
    }

    // 3. Fallback single-char initial arc (e.g. lone '4' -> 好/个, or orphan digit with no exact syllable)
    if (lattice[startPos].empty()) {
      for (const auto &sa : sylDag[startPos]) {
        if (sa.kind != kArcInitial) continue;
        const std::string_view initTxt = initialTextOf(sa.initId);
        const auto [lo, hi] = dict_->syllablePrefixRange(initTxt);
        if (lo <= hi) {
          float bestEff = -1e9f;
          uint32_t bestWid = UINT32_MAX;
          uint16_t bestSid = 0;
          dict_->trieRange(0, lo, hi, [&](uint16_t sid, uint32_t tgt) {
            const auto posts = dict_->postingsFor(tgt);
            if (!posts.empty()) {
              const uint32_t wid = postingWordId(posts[0]);
              const float eff = dict_->wordUnigram(wid) - postingReadingPenalty(posts[0]);
              if (eff > bestEff) bestEff = eff, bestWid = wid, bestSid = sid;
            }
          });
          if (bestWid != UINT32_MAX) {
            const bool curSep = sa.locked || (sa.nextPos > sa.end);
            addArc(startPos, {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, bestWid, dict_->wordText(bestWid),
                              std::string(initTxt), std::string(dict_->syllableText(bestSid)), bestEff, 7.5f, 0.0f, 1,
                              0, false, false, false, false, curSep, 0, 0, 0});
          }
        }
      }
    }

    // 4. Guaranteed full-span coverage: raw digit passthrough if no arc leaves startPos
    if (lattice[startPos].empty()) {
      const uint16_t end = static_cast<uint16_t>(startPos + 1);
      const uint16_t nextP = static_cast<uint16_t>(skipQuotes(input, end));
      const std::string ch(1, input[startPos]);
      addArc(startPos, {static_cast<uint16_t>(startPos), end, nextP, UINT32_MAX, ch, ch, ch, -15.0f,
                        kPassthroughPenalty, 0.0f, 1, 0, false, false, false, true, nextP > end, 0, 0, 0});
    }

    // 5. Beam-prune lattice[startPos] to bound Viterbi work on long 20-30 digit inputs while preserving
    //    all learned arcs and top candidates at every distinct end position.
    if (lattice[startPos].size() > kMaxNineKeyArcsPerPos) {
      auto &vec = lattice[startPos];
      std::stable_sort(vec.begin(), vec.end(), [](const WordArc &a, const WordArc &b) {
        if (a.learned != b.learned) return a.learned > b.learned;
        return (a.unigram - a.extraCost + a.userBonus) > (b.unigram - b.extraCost + b.userBonus);
      });
      std::vector<WordArc> pruned;
      pruned.reserve(kMaxNineKeyArcsPerPos);
      std::unordered_map<uint16_t, size_t> perEnd;
      for (auto &a : vec) {
        auto &cnt = perEnd[a.end];
        if (a.learned || cnt < kMaxNineKeyArcsPerEnd) {
          ++cnt;
          pruned.push_back(std::move(a));
          if (pruned.size() >= kMaxNineKeyArcsPerPos) break;
        }
      }
      vec = std::move(pruned);
    }
  }

  // 6. Full-span custom My words / user words (e.g. qqzz -> 7799 -> sebword) when no syllables are locked
  //    and no explicit interior '\'' separator is present (so 94126 respects xi'an over a My word on xian).
  if (lockedSyls.empty() && store) {
    size_t trimEnd = n;
    while (trimEnd > start0 && input[trimEnd - 1] == '\'') --trimEnd;
    const std::string_view trimmed = input.substr(start0, trimEnd - start0);
    const bool hasInteriorSep = trimmed.find('\'') != std::string_view::npos;
    if (!hasInteriorSep && !trimmed.empty()) {
      const auto customMatches = store->lookupNineKeyCustomCode(std::string(trimmed));
      if (!customMatches.empty()) {
        posDedup.clear();
        for (size_t i = 0; i < lattice[start0].size(); ++i) {
          dedupKey.clear();
          dedupKey.push_back(static_cast<char>(lattice[start0][i].end & 0xFFu));
          dedupKey.push_back(static_cast<char>((lattice[start0][i].end >> 8) & 0xFFu));
          dedupKey.append(lattice[start0][i].text);
          posDedup.emplace(dedupKey, i);
        }
        for (size_t mi = 0; mi < customMatches.size(); ++mi) {
          const auto &um = customMatches[mi];
          const float rankTie = -static_cast<float>(mi) * 0.01f;
          const float bonus = (um.myWord ? kMyWordBonus : kUserWordBonus) + rankTie;
          addArc(start0, {static_cast<uint16_t>(start0), static_cast<uint16_t>(n), static_cast<uint16_t>(n),
                          UINT32_MAX, um.text, um.code.empty() ? std::string(trimmed) : um.code, um.code, -2.0f, 0.0f,
                          bonus, 1, 0, true, um.learned, true, false, false, 0, 0, 0, um.myWord, um.commits,
                          um.lastTime, um.weight});
        }
      }
    }
  }

  // 7. Bounded synthetic `个`-split verb-object arc (3..4 full syllables with interior `ge`, e.g. 5426437436 -> 健个身)
  const uint16_t geId = dict_->findSyllable("ge");
  if (geId != 0 && n >= 6 && n <= 20) {
    struct SylSeq {
      size_t pos;
      bool prevSep;
      std::vector<uint16_t> sids;
      std::string preedit;
    };
    std::vector<SylSeq> seqs;
    seqs.push_back({start0, false, {}, {}});
    std::vector<SylSeq> full34;
    int seqExp = 0;
    while (!seqs.empty() && seqExp < 128) {
      SylSeq cur = std::move(seqs.back());
      seqs.pop_back();
      ++seqExp;
      if (cur.pos == n) {
        if (cur.sids.size() == 3 || cur.sids.size() == 4) full34.push_back(std::move(cur));
        continue;
      }
      if (cur.sids.size() >= 4) continue;
      for (const auto &sa : sylDag[cur.pos]) {
        if (sa.kind != kArcExact || !sylTrieExists_[sa.sylId]) continue;
        SylSeq nxt = cur;
        nxt.pos = sa.nextPos;
        nxt.sids.push_back(sa.sylId);
        nxt.preedit = joinPreedit(cur.preedit, cur.prevSep, dict_->syllableText(sa.sylId));
        nxt.prevSep = sa.locked || (sa.nextPos > sa.end);
        seqs.push_back(std::move(nxt));
      }
    }
    if (!full34.empty()) {
      posDedup.clear();
      for (size_t i = 0; i < lattice[start0].size(); ++i) {
        dedupKey.clear();
        dedupKey.push_back(static_cast<char>(lattice[start0][i].end & 0xFFu));
        dedupKey.push_back(static_cast<char>((lattice[start0][i].end >> 8) & 0xFFu));
        dedupKey.append(lattice[start0][i].text);
        posDedup.emplace(dedupKey, i);
      }
      for (const auto &seq : full34) {
        for (size_t i = 1; i + 1 < seq.sids.size(); ++i) {
          if (seq.sids[i] != geId) continue;
          uint32_t target = 0;
          bool ok = true;
          for (size_t j = 0; j < seq.sids.size(); ++j) {
            if (j == i) continue;
            if ((target & kTrieLeafBit) || !dict_->trieStep(target, seq.sids[j], target)) {
              ok = false;
              break;
            }
          }
          if (!ok) continue;
          const auto posts = dict_->postingsFor(target);
          const size_t cap = std::min<size_t>(posts.size(), 6);
          for (size_t p = 0; p < cap; ++p) {
            const uint32_t wid = postingWordId(posts[p]);
            if (dict_->wordCharLen(wid) != seq.sids.size() - 1) continue;
            const std::string baseText = dict_->wordText(wid);
            const auto cps = utf8Codepoints(baseText);
            if (cps.size() != seq.sids.size() - 1) continue;
            static constexpr char32_t kNonVerbStart[] = {
                U'不', U'没', U'很', U'太', U'最', U'更', U'都', U'就', U'也',
                U'才', U'再', U'又', U'还', U'已', U'大', U'小', U'这', U'那',
            };
            if (std::ranges::find(kNonVerbStart, cps[0]) != std::end(kNonVerbStart)) continue;
            std::string splitText;
            for (size_t k = 0; k < cps.size(); ++k) {
              if (k == i) splitText += "个";
              appendUtf8(cps[k], splitText);
            }
            std::string code;
            for (uint16_t sid : seq.sids) {
              if (!code.empty()) code += ' ';
              code += dict_->syllableText(sid);
            }
            const float uni = dict_->wordUnigram(wid);
            const float pen = postingReadingPenalty(posts[p]) + 0.35f;
            addArc(start0, {static_cast<uint16_t>(start0), static_cast<uint16_t>(n), static_cast<uint16_t>(n),
                            UINT32_MAX, std::move(splitText), seq.preedit, std::move(code), uni, pen, 0.0f,
                            static_cast<uint8_t>(seq.sids.size()), 0, true, false, true, false, false, 0, 0, 0});
          }
        }
      }
    }
  }

  return lattice;
}

std::vector<NineKeySidebarEntry> PinyinLattice::computeNineKeySidebar(
    std::string_view input, const std::vector<std::vector<SylArc>> &sylDag,
    const std::vector<std::vector<WordArc>> &lattice, const std::vector<LockedSyllable> &lockedSyls,
    size_t unlockedStart, std::string_view topLeadingToken) const {
  const size_t n = input.size();
  if (!dict_ || !dict_->valid() || unlockedStart >= n) return {};

  const size_t start0 = skipQuotes(input, 0);
  const float kNegInf = -1e30f;

  // Check if we are continuing an active partial-syllable prefix lock at unlockedStart
  std::string_view activePrefix;
  if (!lockedSyls.empty() && lockedSyls.back().isPrefix && lockedSyls.back().nextPos == lockedSyls.back().rawEnd &&
      lockedSyls.back().rawStart == unlockedStart) {
    activePrefix = lockedSyls.back().text;
  }

  // Forward best score from start0 to every position <= unlockedStart (handles locked syllables cleanly)
  std::vector<float> fwdBest(unlockedStart + 1, kNegInf);
  if (start0 <= unlockedStart) fwdBest[start0] = 0.0f;
  for (size_t pos = start0; pos < unlockedStart; ++pos) {
    if (fwdBest[pos] <= kNegInf * 0.5f) continue;
    for (const auto &a : lattice[pos]) {
      if (a.nextPos <= unlockedStart) {
        const float step = a.unigram - kWordPenalty - a.extraCost + a.userBonus - (pos > start0 ? kBackoffPenalty : 0.0f);
        fwdBest[a.nextPos] = std::max(fwdBest[a.nextPos], fwdBest[pos] + step);
      }
    }
  }

  // Backward best score & clean-reachability from n down to unlockedStart
  std::vector<float> backBest(n + 1, kNegInf);
  std::vector<bool> backClean(n + 1, false);
  backBest[n] = 0.0f;
  backClean[n] = true;
  for (size_t pos = n; pos-- > unlockedStart;) {
    for (const auto &a : lattice[pos]) {
      if (a.nextPos > n || backBest[a.nextPos] <= kNegInf * 0.5f) continue;
      const bool clean = !a.hasPassthrough && backClean[a.nextPos];
      const float val = a.unigram - kWordPenalty - a.extraCost + a.userBonus - kBackoffPenalty + backBest[a.nextPos];
      if ((clean && !backClean[pos]) || (clean == backClean[pos] && val > backBest[pos])) {
        backClean[pos] = clean;
        backBest[pos] = val;
      }
    }
  }

  struct ScoredEntry {
    NineKeySidebarEntry entry;
    bool isExact = true;
    bool clean = false;
    float score = -1e30f;
  };
  std::unordered_map<uint16_t, ScoredEntry> bySyl;
  std::unordered_set<std::string> seenTexts;

  // 1. Seed every exact syllable matching a prefix of the unlocked span (that has dict entries).
  //    Rare 1-letter interjections (e.g. "m", "n" with unigram <= -9.0) are offered as continuable
  //    partial prefixes in step 3 instead of dead-end complete locks.
  const float prefixBase = fwdBest[unlockedStart] > kNegInf * 0.5f ? fwdBest[unlockedStart] : 0.0f;
  for (const auto &sa : sylDag[unlockedStart]) {
    if (sa.kind != kArcExact || sa.sylId == 0 || sa.sylId >= sylTrieExists_.size() || !sylTrieExists_[sa.sylId]) {
      continue;
    }
    const std::string_view txt = dict_->syllableText(sa.sylId);
    if (txt.size() == 1 && sylBestUnigram_[sa.sylId] <= -9.0f) continue;
    if (!activePrefix.empty() && !txt.starts_with(activePrefix)) continue;
    const bool clean = sa.nextPos <= n && backClean[sa.nextPos];
    const float sc = clean ? (prefixBase + sylBestUnigram_[sa.sylId] - kWordPenalty - kBackoffPenalty + backBest[sa.nextPos])
                           : (prefixBase + sylBestUnigram_[sa.sylId] - 30.0f);
    NineKeySidebarEntry e{std::string(txt), sa.start, sa.end, sa.nextPos, sa.sylId, sa.initId, false};
    auto [it, ins] = bySyl.emplace(sa.sylId, ScoredEntry{std::move(e), true, clean, sc});
    if (!ins && ((clean && !it->second.clean) || (clean == it->second.clean && sc > it->second.score))) {
      it->second.clean = clean;
      it->second.score = sc;
    }
  }

  // 2. Boost exact syllables with forward-backward path scores from all WordArcs covering unlockedStart
  for (size_t pos = start0; pos <= unlockedStart; ++pos) {
    if (fwdBest[pos] <= kNegInf * 0.5f) continue;
    for (const auto &a : lattice[pos]) {
      if (a.unlockedSylId == 0 || a.nextPos > n || backBest[a.nextPos] <= kNegInf * 0.5f) continue;
      auto it = bySyl.find(a.unlockedSylId);
      if (it == bySyl.end()) continue;
      const bool clean = !a.hasPassthrough && backClean[a.nextPos];
      const float val = fwdBest[pos] + a.unigram - kWordPenalty - a.extraCost + a.userBonus -
                        (pos > start0 ? kBackoffPenalty : 0.0f) + backBest[a.nextPos];
      if ((clean && !it->second.clean) || (clean == it->second.clean && val > it->second.score)) {
        it->second.clean = clean;
        it->second.score = val;
      }
    }
  }

  std::vector<ScoredEntry> items;
  items.reserve(bySyl.size() + 12);
  for (auto &[_, se] : bySyl) {
    seenTexts.insert(se.entry.text);
    items.push_back(std::move(se));
  }

  // 3. Also include valid partial-syllable prefixes & single letters (e.g. "zho" on 946, "sh" on 74,
  //    "b"/"c" on 2, "h"/"g" on 4) matching prefixes of the unlocked span up to '\''.
  size_t spanMax = 0;
  while (unlockedStart + spanMax < n && spanMax < 5 && input[unlockedStart + spanMax] != '\'') ++spanMax;
  for (size_t len = 1; len <= spanMax; ++len) {
    if (!activePrefix.empty() && len <= activePrefix.size()) continue;
    const std::string sub(input.substr(unlockedStart, len));
    auto pit = nineKeyPartialPrefixMap_.find(sub);
    if (pit == nineKeyPartialPrefixMap_.end()) continue;
    const size_t endPos = unlockedStart + len;
    const size_t nextP = skipQuotes(input, endPos);
    const bool reachesEnd = (endPos == n);
    const bool clean = reachesEnd || (nextP <= n && backClean[nextP]);
    for (const auto &pp : pit->second) {
      if (!activePrefix.empty() && !pp.text.starts_with(activePrefix)) continue;
      if (!seenTexts.insert(pp.text).second) continue;
      const uint8_t iid = (pp.text == "ch" || pp.text == "sh" || pp.text == "zh" || pp.text.size() == 1)
                              ? initialIdOf(pp.text)
                              : 0;
      const float sc = pp.bestUni + (reachesEnd ? 0.0f : (clean ? backBest[nextP] - kBackoffPenalty : -25.0f));
      items.push_back({{pp.text, unlockedStart, endPos, nextP, 0, iid, true}, false, clean, sc});
    }
  }

  std::sort(items.begin(), items.end(), [&](const ScoredEntry &a, const ScoredEntry &b) {
    const bool aTop = !topLeadingToken.empty() && a.entry.text == topLeadingToken;
    const bool bTop = !topLeadingToken.empty() && b.entry.text == topLeadingToken;
    if (aTop != bTop) return aTop > bTop;
    if (a.isExact != b.isExact) return a.isExact > b.isExact;
    if (a.clean != b.clean) return a.clean > b.clean;
    if (!a.isExact && a.entry.rawEnd != b.entry.rawEnd) return a.entry.rawEnd > b.entry.rawEnd;
    if (std::abs(a.score - b.score) > 1e-4f) return a.score > b.score;
    if (a.entry.rawEnd != b.entry.rawEnd) return a.entry.rawEnd > b.entry.rawEnd;
    return a.entry.text < b.entry.text;
  });

  std::vector<NineKeySidebarEntry> out;
  const size_t cap = std::min(items.size(), kMaxNineKeySidebar);
  out.reserve(cap);
  for (size_t i = 0; i < cap; ++i) out.push_back(std::move(items[i].entry));
  return out;
}

NineKeyDecodeResult PinyinLattice::decodeNineKey(std::string_view activeInput,
                                                 const std::vector<LockedSyllable> &lockedSyls,
                                                 const UserStore *store, int maxCandidates, bool includeEmoji,
                                                 uint32_t prevWordId) const {
  NineKeyDecodeResult res;
  if (!dict_ || !dict_->valid() || activeInput.empty() || maxCandidates <= 0) return res;

  const size_t n = activeInput.size();
  const size_t start0 = skipQuotes(activeInput, 0);
  if (start0 >= n) return res;

  size_t unlockedStart = start0;
  size_t lockedCompleteCount = 0;
  if (!lockedSyls.empty()) {
    const auto &last = lockedSyls.back();
    if (last.isPrefix && last.nextPos == last.rawEnd) {
      unlockedStart = last.rawStart;
      lockedCompleteCount = lockedSyls.size() - 1;
    } else {
      unlockedStart = skipQuotes(activeInput, std::min(last.nextPos, n));
      lockedCompleteCount = lockedSyls.size();
    }
  }

  const auto dag = parseNineKeySyllables(activeInput, lockedSyls);
  const auto lattice = buildNineKeyWordLattice(activeInput, dag, lockedSyls, store, unlockedStart);
  auto full = runViterbiNBest(activeInput, lattice, kMaxNineKeyFullBest, 0, false, prevWordId);

  auto &out = res.candidates;
  std::unordered_set<std::string> seen;
  auto pushUnique = [&](DecodedCandidate c) {
    if (static_cast<int>(out.size()) >= maxCandidates) return;
    if (seen.insert(c.text).second) out.push_back(std::move(c));
  };

  // 1. Pin exact full-span learned / My words at rank 0 (#510), ordering across 9-key readings by
  //    My-word priority/weight, then learned commit count and recency.
  {
    std::vector<const WordArc *> pinned;
    for (const auto &a : lattice[start0]) {
      if (a.nextPos == n && a.learned) pinned.push_back(&a);
    }
    std::sort(pinned.begin(), pinned.end(), [](const WordArc *a, const WordArc *b) {
      if (a->myWord != b->myWord) return a->myWord > b->myWord;
      if (a->myWord) {
        if (a->userWeight != b->userWeight) return a->userWeight > b->userWeight;
        if (a->extraCost != b->extraCost) return a->extraCost < b->extraCost;
        return a->text < b->text;
      }
      if (a->userCommits != b->userCommits) return a->userCommits > b->userCommits;
      if (a->userLastTime != b->userLastTime) return a->userLastTime > b->userLastTime;
      const float sa = a->userBonus - a->extraCost;
      const float sb = b->userBonus - b->extraCost;
      return sa != sb ? sa > sb : a->text < b->text;
    });
    for (const WordArc *a : pinned) {
      pushUnique({a->text, {}, a->preedit, a->canonicalCode, n, a->unigram + a->userBonus, true, false, a->exactFull,
                  false, false});
    }
  }

  // 2. Emit full-span Viterbi/A* paths (interleaving split prefixes on 5+ syllable sentences)
  size_t topSyls = 0;
  if (!full.empty() && full[0].sentence) {
    bool inTok = false;
    for (char c : full[0].preedit) {
      const bool isAl = (c != ' ' && c != '\'');
      if (isAl && !inTok) ++topSyls;
      inTok = isAl;
    }
  }
  const bool interleavePrefix = !full.empty() && full[0].sentence && topSyls >= 5;
  const size_t headFull = interleavePrefix ? std::min<size_t>(full.size(), 4u) : full.size();
  for (size_t i = 0; i < headFull; ++i) pushUnique(full[i]);

  // Extract the leading syllable/prefix token of the actual top-1 candidate so sidebar index 0 always agrees with it.
  std::string topLeadingToken;
  if (!out.empty() && !out[0].preedit.empty()) {
    const std::string_view pre = out[0].preedit;
    size_t tokIdx = 0;
    for (size_t i = 0; i < pre.size();) {
      while (i < pre.size() && (pre[i] == ' ' || pre[i] == '\'')) ++i;
      const size_t s = i;
      while (i < pre.size() && pre[i] != ' ' && pre[i] != '\'') ++i;
      if (i > s) {
        if (tokIdx == lockedCompleteCount) {
          topLeadingToken.assign(pre.substr(s, i - s));
          break;
        }
        ++tokIdx;
      }
    }
  }
  res.sidebar = computeNineKeySidebar(activeInput, dag, lattice, lockedSyls, unlockedStart, topLeadingToken);

  // 3. Emit additional full-span word arcs from lattice[start0]
  {
    std::vector<const WordArc *> fullArcs;
    for (const auto &a : lattice[start0]) {
      if (a.nextPos == n && !a.hasPassthrough) fullArcs.push_back(&a);
    }
    std::sort(fullArcs.begin(), fullArcs.end(), [](const WordArc *a, const WordArc *b) {
      return (a->unigram - a->extraCost + a->userBonus) > (b->unigram - b->extraCost + b->userBonus);
    });
    for (const WordArc *a : fullArcs) {
      pushUnique({a->text, {}, a->preedit, a->canonicalCode, n, a->unigram - a->extraCost + a->userBonus, a->learned,
                  false, a->exactFull, false, false});
    }
  }

  // 4. Bounded deep full-span trie & abbr enumeration so paging shows homophones without combinatorial blowup
  if (static_cast<int>(out.size()) < maxCandidates) {
    auto joinPre = [](const std::string &prev, bool prevSep, std::string_view next) {
      if (prev.empty()) return std::string(next);
      std::string s;
      s.reserve(prev.size() + 1 + next.size());
      s.append(prev);
      s.push_back(prevSep ? '\'' : ' ');
      s.append(next);
      return s;
    };

    struct DeepFrame {
      uint32_t trieTarget;
      size_t pos;
      uint8_t depth;
      float cost;
      bool exactFull;
      bool prevSep;
      std::string preedit;
      std::string code;
    };
    std::deque<DeepFrame> dqueue;
    dqueue.push_back({0, start0, 0, 0.0f, true, false, {}, {}});
    std::vector<DecodedCandidate> deepFull;
    int deepExp = 0;
    while (!dqueue.empty() && deepExp < kMaxNineKeyTrieExpansions) {
      DeepFrame f = std::move(dqueue.front());
      dqueue.pop_front();
      ++deepExp;
      if (f.pos == n && f.depth > 0) {
        const auto posts = dict_->postingsFor(f.trieTarget);
        for (uint32_t packed : posts) {
          const uint32_t wid = postingWordId(packed);
          const float eff = dict_->wordUnigram(wid) - postingReadingPenalty(packed) - f.cost;
          deepFull.push_back({dict_->wordText(wid), {}, f.preedit, f.code, n, eff, false, false, f.exactFull, false,
                              false});
        }
        continue;
      }
      if (f.pos >= n || f.depth >= kMaxWordSyls || (f.trieTarget & kTrieLeafBit)) continue;
      for (const auto &sa : dag[f.pos]) {
        if (sa.kind == kArcPartialLast && f.depth == 0 && sa.end == n && sa.loSyl <= sa.hiSyl &&
            (sa.loSyl > 1 || sa.hiSyl < dict_->syllableCount())) {
          const std::string_view sub = activeInput.substr(sa.start, sa.end - sa.start);
          dict_->trieRange(0, sa.loSyl, sa.hiSyl, [&](uint16_t sid, uint32_t tgt) {
            if (sid >= sylDigits_.size()) return;
            const std::string &sd = sylDigits_[sid];
            if (sd.size() < sub.size() || !std::string_view(sd).starts_with(sub)) return;
            const std::string_view sylTxt = dict_->syllableText(sid);
            const std::string_view shownPart = sylTxt.substr(0, std::min(sylTxt.size(), sub.size()));
            const auto posts = dict_->postingsFor(tgt);
            for (size_t i = 0; i < posts.size() && i < 8; ++i) {
              const uint32_t wid = postingWordId(posts[i]);
              const float eff = dict_->wordUnigram(wid) - postingReadingPenalty(posts[i]) - sa.cost;
              deepFull.push_back({dict_->wordText(wid), {}, std::string(shownPart), std::string(sylTxt), n, eff, false,
                                  false, false, false, false});
            }
          });
          continue;
        }
        if (sa.kind != kArcExact && sa.kind != kArcFuzzy) continue;
        uint32_t nextTgt = 0;
        if (!dict_->trieStep(f.trieTarget, sa.sylId, nextTgt)) continue;
        const std::string_view sylTxt = dict_->syllableText(sa.sylId);
        std::string nextPre = joinPre(f.preedit, f.prevSep, sylTxt);
        std::string nextCode = f.code.empty() ? std::string(sylTxt) : (f.code + " " + std::string(sylTxt));
        const bool curSep = sa.locked || (sa.nextPos > sa.end);
        dqueue.push_back({nextTgt, sa.nextPos, static_cast<uint8_t>(f.depth + 1), f.cost + sa.cost,
                          f.exactFull && (sa.kind == kArcExact), curSep, std::move(nextPre), std::move(nextCode)});
      }
    }
    std::stable_sort(deepFull.begin(), deepFull.end(),
                     [](const DecodedCandidate &a, const DecodedCandidate &b) { return a.score > b.score; });
    for (auto &c : deepFull) {
      if (static_cast<int>(out.size()) >= maxCandidates) break;
      pushUnique(std::move(c));
    }

    // Bounded deep abbr enumeration for short inputs (n <= 6)
    if (n <= 6 && static_cast<int>(out.size()) < maxCandidates) {
      struct AbbrWalk {
        size_t pos;
        uint8_t len;
        bool prevSep;
        uint8_t inits[4];
        std::string preedit;
      };
      std::vector<AbbrWalk> astack;
      astack.push_back({start0, 0, false, {}, {}});
      std::vector<DecodedCandidate> deepAbbr;
      int aExp = 0, aLook = 0;
      while (!astack.empty() && aExp < kMaxNineKeyAbbrExpansions && aLook < kMaxNineKeyAbbrLookups) {
        AbbrWalk aw = std::move(astack.back());
        astack.pop_back();
        ++aExp;
        if (aw.pos == n && aw.len >= 2) {
          uint8_t opts[4][2] = {};
          int cnt[4] = {};
          for (int i = 0; i < aw.len; ++i) cnt[i] = expandAbbrInit(aw.inits[i], opts[i]);
          const int combos = cnt[0] * (aw.len > 1 ? cnt[1] : 1) * (aw.len > 2 ? cnt[2] : 1) *
                             (aw.len > 3 ? cnt[3] : 1);
          for (int c = 0; c < combos && aLook < kMaxNineKeyAbbrLookups; ++c) {
            ++aLook;
            uint8_t seq[4] = {};
            int rem = c;
            for (int i = 0; i < aw.len; ++i) {
              seq[i] = opts[i][rem % cnt[i]];
              rem /= cnt[i];
            }
            const uint32_t key = packAbbrKey(seq, aw.len);
            const float abbrCost =
                aw.len >= 4 ? kNineKeyAbbr4Penalty : (aw.len == 3 ? kNineKeyAbbr3Penalty : kNineKeyAbbr2Penalty);
            for (uint32_t wid : dict_->abbrLookup(key)) {
              deepAbbr.push_back({dict_->wordText(wid), {}, aw.preedit, aw.preedit, n,
                                  dict_->wordUnigram(wid) - abbrCost, false, false, false, false, false});
            }
          }
          continue;
        }
        if (aw.pos >= n || aw.len >= 4) continue;
        for (const auto &sa : dag[aw.pos]) {
          if (sa.kind != kArcInitial) continue;
          AbbrWalk nxt = aw;
          nxt.inits[nxt.len++] = sa.initId;
          nxt.preedit = joinPre(aw.preedit, aw.prevSep, initialTextOf(sa.initId));
          nxt.prevSep = sa.locked || (sa.nextPos > sa.end);
          nxt.pos = sa.nextPos;
          astack.push_back(std::move(nxt));
        }
      }
      std::stable_sort(deepAbbr.begin(), deepAbbr.end(),
                       [](const DecodedCandidate &a, const DecodedCandidate &b) { return a.score > b.score; });
      for (auto &c : deepAbbr) {
        if (static_cast<int>(out.size()) >= maxCandidates) break;
        pushUnique(std::move(c));
      }
    }
  }

  // 5. Split-aligned prefix candidates
  if (!out.empty() && static_cast<int>(out.size()) < maxCandidates) {
    std::unordered_set<size_t> topEnds;
    size_t curPos = start0;
    const std::string &topPre = out[0].preedit;
    for (size_t i = 0; i < topPre.size();) {
      while (i < topPre.size() && (topPre[i] == ' ' || topPre[i] == '\'')) ++i;
      size_t s = i;
      while (i < topPre.size() && topPre[i] != ' ' && topPre[i] != '\'') ++i;
      if (i > s) {
        curPos += (i - s);
        if (curPos < n) topEnds.insert(curPos);
        curPos = skipQuotes(activeInput, curPos);
        if (curPos < n) topEnds.insert(curPos);
      }
    }
    std::vector<const WordArc *> aligned, unaligned;
    for (const auto &a : lattice[start0]) {
      if (a.nextPos >= n || a.hasPassthrough) continue;
      if (topEnds.count(a.end) || topEnds.count(a.nextPos)) aligned.push_back(&a);
      else unaligned.push_back(&a);
    }
    auto byLenScore = [](const WordArc *a, const WordArc *b) {
      if (a->end != b->end) return a->end > b->end;
      return (a->unigram - a->extraCost + a->userBonus) > (b->unigram - b->extraCost + b->userBonus);
    };
    std::stable_sort(aligned.begin(), aligned.end(), byLenScore);
    std::stable_sort(unaligned.begin(), unaligned.end(), byLenScore);
    for (const WordArc *a : aligned) {
      pushUnique({a->text, {}, a->preedit, a->canonicalCode, a->nextPos, a->unigram - a->extraCost + a->userBonus,
                  a->learned, false, a->exactFull, false, false});
    }
    for (const WordArc *a : unaligned) {
      pushUnique({a->text, {}, a->preedit, a->canonicalCode, a->nextPos, a->unigram - a->extraCost + a->userBonus,
                  a->learned, false, a->exactFull, false, false});
    }
  }

  // 6. Deferred full-span sentence alternatives
  if (interleavePrefix && static_cast<int>(out.size()) < maxCandidates) {
    for (size_t i = headFull; i < full.size(); ++i) pushUnique(full[i]);
  }

  // 7. Emoji candidates for top Han candidate
  if (includeEmoji && !out.empty()) {
    const auto emojis = dict_->lookupEmoji(out[0].text);
    if (!emojis.empty()) {
      const std::string topPre = out[0].preedit;
      const size_t topRawEnd = out[0].rawEnd;
      const float topScore = out[0].score;
      size_t inserted = 0;
      for (const std::string &emo : emojis) {
        if (!seen.insert(emo).second) continue;
        const size_t insertAt =
            inserted == 0 ? std::min<size_t>(1, out.size()) : std::min<size_t>(4 + inserted - 1, out.size());
        out.insert(out.begin() + static_cast<ptrdiff_t>(insertAt),
                   {emo, {}, topPre, {}, topRawEnd, topScore - 0.1f, false, false, false, false, false});
        ++inserted;
      }
      if (static_cast<int>(out.size()) > maxCandidates) out.resize(static_cast<size_t>(maxCandidates));
    }
  }

  return res;
}

}  // namespace sebtype::pinyin
