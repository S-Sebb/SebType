// SebType core: Chinese Pinyin parser, fuzzy/typo matcher, word lattice, and Viterbi+A* decoder. Apache-2.0, SebType.
#include "pinyin_lattice.h"

#include <sebtype/settings.h>

#include <algorithm>
#include <cmath>
#include <limits>
#include <queue>
#include <unordered_set>

namespace sebtype::pinyin {

namespace {

constexpr float kFuzzyCost = 2.0f;
constexpr float kPartialLastCost = 0.25f;
constexpr float kAbbrPenalty = 2.8f;
constexpr float kWordPenalty = 1.2f;
constexpr float kBackoffPenalty = 1.5f;
constexpr float kPassthroughPenalty = 25.0f;
constexpr float kLearnedBonus = 9.0f;
constexpr float kMyWordBonus = 11.0f;
constexpr float kUserWordBonus = 2.5f;
constexpr int kBeamWidth = 12;
constexpr int kMaxWordSyls = 8;
constexpr int kMaxSinglePostings = 12;
constexpr int kMaxMultiPostings = 8;
constexpr int kMaxFullBest = 10;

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
    //    Symmetric Mandarin phonetic confusions (z<->zh, c<->ch, s<->sh, n<->ng) share kPhoneticCost in
    //    both directions (omission and insertion below), matching core/src/chinese.cpp's confusions().
    static constexpr float kPhoneticCost = 2.2f;
    if (len > 2) {
      for (size_t i = 1; i < len; ++i) {
        std::string s;
        s.reserve(len - 1);
        s.append(y.substr(0, i));
        s.append(y.substr(i + 1));
        if (s != y) {
          const bool isRetroflex = (i == 1 && y[1] == 'h' && (y[0] == 'z' || y[0] == 'c' || y[0] == 's'));
          const bool isNasal = (i == len - 1 && y[i] == 'g' && len >= 3 && y[i - 1] == 'n');
          addSlip(s, id, (isRetroflex || isNasal) ? kPhoneticCost : cOmit_);
        }
      }
    }
    // 1b. Symmetric phonetic insertion (typed zh/ch/sh for z/c/s, or -ng for -n)
    if (len >= 2 && (y[0] == 'z' || y[0] == 'c' || y[0] == 's') && y[1] != 'h') {
      std::string s;
      s.reserve(len + 1);
      s.push_back(y[0]);
      s.push_back('h');
      s.append(y.substr(1));
      addSlip(s, id, kPhoneticCost);
    }
    if (len >= 2 && y.back() == 'n') {
      std::string s(y);
      s.push_back('g');
      addSlip(s, id, kPhoneticCost);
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

        for (const auto &[tid, cost] : bestSlip) {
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
    uint8_t maxWordEdits, bool correctionsOnly) const {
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
            std::sort(hits.begin(), hits.end(),
                      [](const PartialHit &a, const PartialHit &b) { return (a.uni - a.pen) > (b.uni - b.pen); });
            const size_t keep = nextDepth == 1 ? kMaxSinglePostings : kMaxMultiPostings;
            const std::string_view rawSpan = input.substr(sa.start, sa.end - sa.start);
            const std::string pre = f.preedit.empty() ? std::string(rawSpan) : (f.preedit + " " + std::string(rawSpan));
            const float partialExtra = (nextDepth == 1 && startPos > start0 && rawSpan.size() == 1) ? 5.0f : 0.0f;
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
        uint8_t depth;
        float cost;
        bool exactFull;
        std::string preedit;
        std::string code;
      };
      std::vector<UserFrame> ustack;
      ustack.push_back({startPos, 0, 0.0f, true, {}, {}});
      while (!ustack.empty()) {
        UserFrame uf = std::move(ustack.back());
        ustack.pop_back();
        if (uf.pos >= n || uf.depth >= 32) continue;
        for (const auto &sa : sylDag[uf.pos]) {
          if (sa.kind != kArcExact && sa.kind != kArcFuzzy) continue;
          const std::string_view sylTxt = dict_->syllableText(sa.sylId);
          std::string nextCode = uf.code.empty() ? std::string(sylTxt) : (uf.code + " " + std::string(sylTxt));
          if (!store->hasCodePrefix(nextCode)) continue;
          const std::string_view rawSpan = input.substr(sa.start, sa.end - sa.start);
          std::string nextPre = uf.preedit.empty() ? std::string(rawSpan) : (uf.preedit + " " + std::string(rawSpan));
          const bool nextExact = uf.exactFull && (sa.kind == kArcExact);
          const auto matches = store->lookupExact(nextCode);
          for (size_t mi = 0; mi < matches.size(); ++mi) {
            const auto &um = matches[mi];
            const float rankTie = -static_cast<float>(mi) * 0.01f;
            const float bonus = (um.myWord ? kMyWordBonus : um.learned ? kLearnedBonus : kUserWordBonus) + rankTie;
            addArc(startPos, {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, UINT32_MAX, um.text, nextPre, nextCode,
                              -2.0f, uf.cost + sa.cost, bonus, static_cast<uint8_t>(uf.depth + 1), 0, true, um.learned,
                              nextExact, false});
          }
          if (uf.depth + 1 < 32 && sa.nextPos < n) {
            ustack.push_back({sa.nextPos, static_cast<uint8_t>(uf.depth + 1), uf.cost + sa.cost, nextExact,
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
              const float abbrCost = nxt.len >= 3 ? 2.0f : kAbbrPenalty;
              for (size_t i = 0; i < cap; ++i) {
                const uint32_t wid = wids[i];
                addArc(startPos, {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, wid, dict_->wordText(wid),
                                  nxt.preedit, nxt.preedit, dict_->wordUnigram(wid), abbrCost, 0.0f, nxt.len, 0,
                                  true, false, false, false});
              }
              if (store) {
                const auto amatches = store->lookupAbbr(key);
                for (size_t mi = 0; mi < amatches.size(); ++mi) {
                  const auto &um = amatches[mi];
                  const float rankTie = -static_cast<float>(mi) * 0.01f;
                  const float bonus =
                      (um.myWord ? kMyWordBonus : um.learned ? kLearnedBonus : kUserWordBonus) + rankTie;
                  addArc(startPos, {static_cast<uint16_t>(startPos), sa.end, sa.nextPos, UINT32_MAX, um.text,
                                    nxt.preedit, um.code, -2.0f, 0.2f, bonus, nxt.len, 0, true, um.learned, false,
                                    false});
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
  const std::string compact = stripQuotes(input);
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

std::vector<DecodedCandidate> PinyinLattice::runViterbiNBest(std::string_view input,
                                                             const std::vector<std::vector<WordArc>> &arcs, int kBest,
                                                             int maxEdits, bool requireEdit) const {
  const size_t n = input.size();
  const size_t start0 = skipQuotes(input, 0);

  struct State {
    float score = -std::numeric_limits<float>::infinity();
    uint32_t prevWordId = UINT32_MAX;
    int prevPos = -1;
    int prevStateIdx = -1;
    int arcIdx = -1;
    uint8_t edits = 0;
  };

  // Forward Viterbi: at each pos, keep top kBeamWidth states
  std::vector<std::vector<State>> dp(n + 1);
  dp[start0].push_back({0.0f, UINT32_MAX, -1, -1, -1, 0});

  auto arcTransitionScore = [&](const State &st, const WordArc &arc) -> float {
    float lm = arc.unigram;
    if (st.prevPos >= 0) {
      if (st.prevWordId != UINT32_MAX && arc.wordId != UINT32_MAX) {
        if (auto bg = dict_->bigramLogProb(st.prevWordId, arc.wordId)) lm = *bg;
        else lm = arc.unigram - kBackoffPenalty;
      } else {
        lm = arc.unigram - kBackoffPenalty;
      }
    }
    return lm - kWordPenalty - arc.extraCost + arc.userBonus;
  };

  const bool unlimitedEdits = (maxEdits < 0);
  const int beamCap = unlimitedEdits ? 8 : kBeamWidth;
  for (size_t pos = start0; pos < n; ++pos) {
    if (dp[pos].empty()) continue;
    // Prune dp[pos] to top beamCap distinct states (ignoring edits when unlimitedEdits is set)
    if (dp[pos].size() > static_cast<size_t>(beamCap)) {
      std::sort(dp[pos].begin(), dp[pos].end(), [](const State &a, const State &b) { return a.score > b.score; });
      std::vector<State> pruned;
      pruned.reserve(beamCap);
      for (const auto &s : dp[pos]) {
        bool dup = false;
        for (const auto &p : pruned) {
          if (p.prevWordId == s.prevWordId && (unlimitedEdits || p.edits == s.edits)) {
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
        dp[arc.nextPos].push_back({nextScore, arc.wordId, static_cast<int>(pos), si, ai, nextE});
      }
    }
  }

  if (dp[n].empty()) return {};

  // Sort terminal states at position n
  std::sort(dp[n].begin(), dp[n].end(), [](const State &a, const State &b) { return a.score > b.score; });

  auto buildCandidate = [&](const std::vector<std::pair<int, int>> &revArcs, float score) {
    DecodedCandidate cand;
    cand.score = score;
    cand.rawEnd = n;
    cand.sentence = revArcs.size() > 1;
    cand.exactFull = !revArcs.empty();
    cand.learned = (revArcs.size() == 1);
    for (auto it = revArcs.rbegin(); it != revArcs.rend(); ++it) {
      const WordArc &a = arcs[it->first][it->second];
      cand.text += a.text;
      if (!cand.preedit.empty()) cand.preedit += ' ';
      cand.preedit += a.preedit;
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
  //    very long compositions (100+ syllables) ALWAYS produce guaranteed full-span candidates (#563).
  for (size_t i = 0; i < dp[n].size() && static_cast<int>(results.size()) < kBest; ++i) {
    if (requireEdit && dp[n][i].edits == 0) continue;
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
  }

  // 2. Bounded backward A* N-Best search for additional diverse alternatives (budget scaled with input length)
  if (static_cast<int>(results.size()) < kBest) {
    struct BackNode {
      float fScore;
      float suffixScore;
      int pos;
      int stateIdx;
      uint8_t suffixEdits;
      std::vector<std::pair<int, int>> revArcs;
      bool operator<(const BackNode &o) const { return fScore < o.fScore; }
    };

    std::priority_queue<BackNode> pq;
    const size_t seedCount = std::min<size_t>(dp[n].size(), static_cast<size_t>(kBest * 4));
    for (size_t i = 0; i < seedCount; ++i) {
      pq.push({dp[n][i].score, 0.0f, static_cast<int>(n), static_cast<int>(i), 0, {}});
    }

    int expansions = 0;
    const int maxExpansions = std::max(256, static_cast<int>(n) * 8);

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
        pq.push({newF, newSuffix, st.prevPos, psi, static_cast<uint8_t>(cur.suffixEdits + a.edits), std::move(rev)});
        if (psi >= 2 && cur.revArcs.size() >= 2) break;
      }
    }
  }

  std::sort(results.begin(), results.end(),
            [](const DecodedCandidate &a, const DecodedCandidate &b) { return a.score > b.score; });
  return results;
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
                                                    int maxCandidates, bool includeEmoji) const {
  std::vector<DecodedCandidate> out;
  if (!dict_ || !dict_->valid() || activeInput.empty() || maxCandidates <= 0) return out;

  const size_t n = activeInput.size();
  const size_t start0 = skipQuotes(activeInput, 0);
  if (start0 >= n) return out;

  // --- Pass 1: Exact + Fuzzy + PartialLast + Abbr + UserStore + 个-split ---
  const auto dag1 = parseSyllables(activeInput, false);
  const auto lattice1 = buildWordLattice(activeInput, dag1, store, false);
  auto full = runViterbiNBest(activeInput, lattice1, kMaxFullBest, 0, false);

  // --- Pass 2: Slip lattice if Pass 1 looks suspect() ---
  if (full.empty() || isSuspect(full[0], activeInput)) {
    const auto dag2 = parseSyllables(activeInput, true);
    const auto lattice2 = buildWordLattice(activeInput, dag2, store, true, 1);
    auto corr = runViterbiNBest(activeInput, lattice2, 4, 2, true);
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

  // Emit full-span Viterbi/A* paths, interleaving split-aligned prefix candidates on multi-arc sentences
  // (>= 5 syllables) so page 1 stays pickable while deferred full-span alternatives follow the prefixes.
  size_t topSyls = 0;
  if (!full.empty() && full[0].sentence) {
    bool inTok = false;
    for (char c : full[0].preedit) {
      const bool isAl = (c != ' ' && c != '\'');
      if (isAl && !inTok) ++topSyls;
      inTok = isAl;
    }
  }
  // On multi-arc sentences (5+ syllables), place up to 4 full-span Viterbi sentences first (filling
  // chinese.cpp's kScored=4 window) followed immediately by split-aligned prefix candidates on page 1.
  const bool interleavePrefix = !full.empty() && full[0].sentence && topSyls >= 5;
  const size_t headFull = interleavePrefix ? std::min<size_t>(full.size(), 4u) : full.size();
  for (size_t i = 0; i < headFull; ++i) pushUnique(full[i]);

  // Emit additional full-span single-word postings (important for single syllables like "ni" -> 你, 尼, 拟, 泥...)
  // and full-span abbreviations (like "zd" -> 知道, 重点, 制度...)
  {
    std::vector<const WordArc *> fullArcs;
    for (const auto &a : lattice1[start0]) {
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

  // Enumerate all remaining full-span trie postings (single- and multi-syllable) so deep paging never drops homophones.
  if (static_cast<int>(out.size()) < maxCandidates) {
    struct DeepFrame {
      uint32_t trieTarget;
      size_t pos;
      uint8_t depth;
      float cost;
      bool exactFull;
      std::string preedit;
      std::string code;
    };
    std::vector<DeepFrame> dstack;
    dstack.push_back({0, start0, 0, 0.0f, true, {}, {}});
    std::vector<DecodedCandidate> deepFull;
    while (!dstack.empty()) {
      DeepFrame f = std::move(dstack.back());
      dstack.pop_back();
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
      for (const auto &sa : dag1[f.pos]) {
        if (sa.kind != kArcExact && sa.kind != kArcFuzzy) continue;
        uint32_t nextTgt = 0;
        if (!dict_->trieStep(f.trieTarget, sa.sylId, nextTgt)) continue;
        const std::string_view rawSpan = activeInput.substr(sa.start, sa.end - sa.start);
        const std::string_view sylTxt = dict_->syllableText(sa.sylId);
        std::string nextPre = f.preedit.empty() ? std::string(rawSpan) : (f.preedit + " " + std::string(rawSpan));
        std::string nextCode = f.code.empty() ? std::string(sylTxt) : (f.code + " " + std::string(sylTxt));
        dstack.push_back({nextTgt, sa.nextPos, static_cast<uint8_t>(f.depth + 1), f.cost + sa.cost,
                          f.exactFull && (sa.kind == kArcExact), std::move(nextPre), std::move(nextCode)});
      }
    }
    std::sort(deepFull.begin(), deepFull.end(),
              [](const DecodedCandidate &a, const DecodedCandidate &b) { return a.score > b.score; });
    for (auto &c : deepFull) {
      if (static_cast<int>(out.size()) >= maxCandidates) break;
      pushUnique(std::move(c));
    }

    // Also enumerate all remaining full-span abbreviation matches (2..4 initials) so abbreviation paging never truncates at 6.
    if (static_cast<int>(out.size()) < maxCandidates) {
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
      std::sort(deepAbbr.begin(), deepAbbr.end(),
                [](const DecodedCandidate &a, const DecodedCandidate &b) { return a.score > b.score; });
      for (auto &c : deepAbbr) {
        if (static_cast<int>(out.size()) >= maxCandidates) break;
        pushUnique(std::move(c));
      }
    }
  }

  // --- Split-aligned prefix candidates (sebtype_split.lua parity) ---
  if (!out.empty() && static_cast<int>(out.size()) < maxCandidates) {
    // Compute byte end positions of the top candidate's syllables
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
    for (const auto &a : lattice1[start0]) {
      if (a.nextPos >= n || a.hasPassthrough) continue;
      if (topEnds.count(a.end) || topEnds.count(a.nextPos)) aligned.push_back(&a);
      else unaligned.push_back(&a);
    }
    auto byLenScore = [](const WordArc *a, const WordArc *b) {
      if (a->end != b->end) return a->end > b->end;
      return (a->unigram - a->extraCost + a->userBonus) > (b->unigram - b->extraCost + b->userBonus);
    };
    std::sort(aligned.begin(), aligned.end(), byLenScore);
    std::sort(unaligned.begin(), unaligned.end(), byLenScore);

    for (const WordArc *a : aligned) {
      pushUnique({a->text, {}, a->preedit, a->canonicalCode, a->nextPos, a->unigram - a->extraCost + a->userBonus,
                  a->learned, false, a->exactFull, false, false});
    }
    // Keep up to 2 unaligned split prefixes visible, then remaining ones after aligned
    for (const WordArc *a : unaligned) {
      pushUnique({a->text, {}, a->preedit, a->canonicalCode, a->nextPos, a->unigram - a->extraCost + a->userBonus,
                  a->learned, false, a->exactFull, false, false});
    }
  }

  // Emit any deferred full-span sentence alternatives beyond headFull ahead of split prefixes
  if (interleavePrefix && static_cast<int>(out.size()) < maxCandidates) {
    for (size_t i = headFull; i < full.size(); ++i) pushUnique(full[i]);
  }

  // --- English & CN-EN auxiliary candidates (demoted below exact Han matches) ---
  const std::string compact = stripQuotes(activeInput);
  if (!compact.empty() && static_cast<int>(out.size()) < maxCandidates) {
    const auto latn = dict_->lookupLatin(compact);
    for (const auto &lm : latn) {
      if (lm.kind == 2) continue;  // pinned Han shortcuts already handled above
      pushUnique({std::string(lm.text), {}, compact, {}, n, lm.score, false, false, false, false, false});
    }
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
  if (best.empty() || !best[0].hasSlip) return {};
  std::erase_if(best, [](const DecodedCandidate &c) { return !c.hasSlip; });
  return best;
}

}  // namespace sebtype::pinyin
