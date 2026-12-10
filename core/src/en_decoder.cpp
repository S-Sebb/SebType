// SebType core: native C++20 English spatial autocorrect, completion, and T9 decoder. Apache-2.0, SebType.
#include "en_decoder.h"

#include <algorithm>
#include <array>
#include <cmath>
#include <cstring>
#include <deque>
#include <map>

namespace sebtype::en {
namespace {

// --- SebType Spatial, Edit, and Log-Frequency Scoring Parameters ---
// All edit penalties are expressed in clean "edit-equivalent" units (~1.0 = one spelling error)
// paired with the dictionary's quantized log-frequency prior and pure key-center 2D Gaussian geometry.
constexpr float kKeyDistWeight = 0.15f;        // 2D Gaussian negative log-likelihood weight (nx^2 + ny^2)
constexpr float kDeadzoneRadiusSq = 0.0625f;   // 0.25 key-cell deadzone around geometric key center
constexpr float kNeighborRadiusRatio = 1.20f;  // adjacent key bounding-box proximity radius (in key widths)
constexpr float kRarityWeight = 1.10f;         // negative log-prior weight relative to spatial/edit penalty
constexpr float kNeighborSlipCost = 0.08f;     // adjacent-key slip base cost
constexpr float kFirstCharSlipCost = 0.10f;    // adjacent-key slip on initial character
constexpr float kInitialSlipCost = 0.08f;      // one-time penalty on first proximity slip in a word
constexpr float kSeparatorOmitCost = 0.10f;    // omitted apostrophe or hyphen (free of edit budget)
constexpr float kLetterOmitCost = 0.48f;       // omitted letter
constexpr float kRepeatOmitCost = 0.35f;       // omitted repeated letter (e.g. "accomodate")
constexpr float kFirstLetterOmitCost = 0.52f;  // omitted initial letter
constexpr float kInsertCost = 0.72f;           // inserted extra tap
constexpr float kTrailingInsertCost = 0.80f;   // extra trailing tap
constexpr float kRepeatInsertCost = 0.55f;     // accidental double tap of previous key
constexpr float kNeighborInsertCost = 0.65f;   // accidental extra tap near previous key
constexpr float kFirstInsertCost = 0.65f;      // extra leading tap
constexpr float kTransposeCost = 0.55f;        // adjacent letter transposition
constexpr float kPhoneticSwapCost = 0.50f;     // vowel / phonetic spelling confusion on len >= 5 words
constexpr float kFarSubCost = 0.85f;           // arbitrary non-adjacent consonant substitution
constexpr float kSplitOmitCost = 0.58f;        // 2-word split for omitted space
constexpr float kSplitSubBaseCost = 0.42f;     // 2-word split when tap lands near spacebar
constexpr float kSplitSubDistWeight = 0.32f;   // spacebar distance slope for space substitution
constexpr float kSplitUpperCost = 0.30f;       // capitalized second word after space split
constexpr float kCompleteStartCost = 0.45f;    // base cost for prefix completion
constexpr float kCompleteStepCost = 0.008f;    // incremental cost per completed character
constexpr float kTerminalSlipCost = 0.06f;     // terminal tie-break when candidate used proximity slips
constexpr float kTerminalEditCost = 0.04f;     // terminal tie-break when candidate used an edit
constexpr float kTerminalSplitCost = 0.25f;    // terminal tie-break for 2-word splits
constexpr float kEnergyBudgetBase = 1.15f;     // base energy budget for hinge likelihood
constexpr float kEnergyBudgetPerChar = 0.11f;  // per-character budget growth
constexpr float kHingeCurve = 0.10f;           // gentle quadratic curvature on hinge likelihood
constexpr float kExactMatchBonus = 1.15f;      // promotion for exact non-completion matches
constexpr float kCaseMismatchPenalty = 0.01f;  // case-only difference on exact base match
constexpr float kAccentMismatchPenalty = 0.02f;

constexpr float kMaxPenaltyBase = 1.05f;
constexpr float kMaxPenaltyPerChar = 0.18f;
constexpr int kMinSplitWordFreq = 40;
constexpr int kMinSplitCappedWordFreq = 120;

// Beam & completion caps (high recall on phone typos & misspellings with sub-ms latency).
constexpr size_t kBeamWidthFirst = 260;
constexpr size_t kBeamWidth = 170;
constexpr size_t kMaxMultiWordPerLayer = 40;
constexpr size_t kFuzzyCompletionSeeds = 16;
constexpr int kMaxFuzzyCompletionVisits = 180;
constexpr int kMaxExactCompletionVisits = 4000;
constexpr int kMaxExactCompletionVisitsLen1 = 600;
constexpr int kMaxCompletionDepth = 14;

// Dictionary and history frequencies (0..255) are quantized log-probabilities;
// negative log-prior is linear in (255 - freq) / 255.
float wordRarity(uint8_t freq) {
  return static_cast<float>(255 - static_cast<int>(freq)) / 255.0f;
}

bool isIntentionalOmissionChar(char32_t c) { return c == '\'' || c == '-'; }

// Common English spelling confusions (vowels a/e/i/o/u/y and phonetic consonant pairs).
constexpr uint32_t kVowelMask = (1u << ('a' - 'a')) | (1u << ('e' - 'a')) | (1u << ('i' - 'a')) |
                                (1u << ('o' - 'a')) | (1u << ('u' - 'a')) | (1u << ('y' - 'a'));

inline bool isSpellingConfusion(char a, char b) {
  if (a < 'a' || a > 'z' || b < 'a' || b > 'z') return false;
  const uint32_t ma = 1u << (a - 'a');
  const uint32_t mb = 1u << (b - 'a');
  if ((ma & kVowelMask) && (mb & kVowelMask)) return true;
  // Phonetic consonant confusions common in English misspellings (c/s/k/z, f/v, g/j, t/d, p/b).
  if (a > b) std::swap(a, b);
  return (a == 'c' && (b == 'k' || b == 's' || b == 'z')) ||
         (a == 's' && b == 'z') || (a == 'g' && b == 'j') ||
         (a == 'f' && b == 'v') || (a == 'd' && b == 't') || (a == 'b' && b == 'p');
}

// --- Beam Search Engine (shared between EnDict and MemoryTrie) ---

struct BeamState {
  uint32_t nodeOffset = kNoOffset;      // current trie node (kNoOffset = virtual root)
  uint32_t childrenOffset = kNoOffset;  // children array of current node (for root: trie.rootChildrenOffset())
  uint32_t shortcutsOffset = kNoOffset;
  uint8_t edgePos = 0;                  // index of current char on radix edge (0..charCount-1)
  uint8_t charCount = 0;                // total chars on current radix edge (0 at virtual root)
  uint8_t freq = 0;
  uint8_t flags = 0;                    // bit 0: terminal, bit 1: notAWord, bit 2: offensive

  float spatialCost = 0.0f;
  float prevWordLangCost = 0.0f;
  uint8_t edits = 0;
  uint8_t proxCount = 0;
  uint8_t wordCount = 1;
  uint8_t exactFlags = 1;               // bit 0: exactBaseSoFar, bit 1: caseMismatch, bit 2: accentMismatch
  uint8_t wordLen = 0;
  char32_t word[kMaxWordLength]{};

  bool isAtNodeEnd() const { return charCount == 0 || edgePos + 1 >= charCount; }
  bool isTerminal() const { return (flags & 1u) != 0 && isAtNodeEnd(); }
  bool isNotAWord() const { return (flags & 2u) != 0; }
  bool isOffensive() const { return (flags & 4u) != 0; }
  bool isExactBase() const { return (exactFlags & 1u) != 0; }
  bool hasCaseMismatch() const { return (exactFlags & 2u) != 0; }
  bool hasAccentMismatch() const { return (exactFlags & 4u) != 0; }
};

inline uint8_t packNodeFlags(const NodeView &n) {
  return static_cast<uint8_t>((n.terminal ? 1u : 0u) | (n.notAWord ? 2u : 0u) | (n.offensive ? 4u : 0u));
}

inline BeamState advanceMidEdge(const BeamState &st, char32_t ch) {
  BeamState next = st;
  next.edgePos = static_cast<uint8_t>(st.edgePos + 1);
  next.word[next.wordLen++] = ch;
  return next;
}

inline BeamState advanceChildNode(const BeamState &st, const NodeView &child) {
  BeamState next = st;
  next.nodeOffset = child.nodeOffset;
  next.childrenOffset = child.childrenOffset;
  next.shortcutsOffset = child.shortcutsOffset;
  next.edgePos = 0;
  next.charCount = child.charCount;
  next.freq = child.freq;
  next.flags = packNodeFlags(child);
  next.word[next.wordLen++] = child.chars[0];
  return next;
}

// Lightweight zero-copy iterator over next single character reachable from `st`.
// Calls fn(char32_t ch, bool fromEdge, const NodeView *childOrNull).
template <typename Trie, typename Fn>
void visitNextChar(const Trie &trie, const BeamState &st, Fn &&fn) {
  if (st.wordLen >= kMaxWordLength) return;
  if (!st.isAtNodeEnd()) {
    NodeView nv;
    if (!trie.readNode(st.nodeOffset, nv)) return;
    const uint8_t nextPos = static_cast<uint8_t>(st.edgePos + 1);
    if (nextPos >= nv.charCount) return;
    fn(nv.chars[nextPos], true, nullptr);
    return;
  }
  if (st.childrenOffset == kNoOffset) return;
  trie.forEachChild(st.childrenOffset, [&](const NodeView &child) {
    if (child.charCount == 0) return;
    fn(child.chars[0], false, &child);
  });
}

// Computes exact/case/accent/proximity/spelling-confusion/substitution cost of matching `ch` against `tap`.
inline bool scoreCharStep(const ProximityMap::TapInfo &tap, int inputIdx, int inputSize, uint8_t maxEdits,
                          bool allowNonProxSub, const BeamState &cur, char32_t ch, float &addCost, bool &isProx,
                          bool &isEdit, uint8_t &nextExactFlags) {
  const char chBase = baseAsciiLetter(ch);
  const char32_t chLower = toLowerLatin(ch);
  const char32_t tapLower = toLowerLatin(tap.primaryCode);

  isProx = false;
  isEdit = false;
  nextExactFlags = cur.exactFlags;

  if ((tap.primaryBase != 0 && chBase == tap.primaryBase) ||
      (tap.primaryBase == 0 && ch == tap.primaryCode)) {
    const float d2 = (chBase >= 'a' && chBase <= 'z') ? tap.dist[chBase - 'a'] : 0.0f;
    addCost = kKeyDistWeight * d2;
    if (ch != tap.primaryCode) {
      if (chLower == tapLower) {
        nextExactFlags |= 2u;
      } else {
        nextExactFlags |= 4u;
        if ((toLowerLatin(ch) != ch) != (toLowerLatin(tap.primaryCode) != tap.primaryCode)) nextExactFlags |= 2u;
      }
    }
    return true;
  }

  nextExactFlags &= static_cast<uint8_t>(~1u);

  if (chBase >= 'a' && chBase <= 'z') {
    const int bi = chBase - 'a';
    if ((tap.proxMask & (1u << bi)) != 0) {
      isProx = true;
      float c = kKeyDistWeight * tap.dist[bi] + (inputIdx == 0 ? kFirstCharSlipCost : kNeighborSlipCost);
      if (cur.proxCount == 0) c += kInitialSlipCost;
      addCost = c;
      return true;
    }
  }

  if (!allowNonProxSub || cur.edits >= maxEdits || chBase == 0 || inputSize <= 1) return false;
  isEdit = true;
  if (inputSize >= 5 && isSpellingConfusion(tap.primaryBase, chBase)) {
    const float d2 = (chBase >= 'a' && chBase <= 'z') ? std::min(tap.dist[chBase - 'a'], 1.5f) : 1.0f;
    addCost = kPhoneticSwapCost + 0.02f * d2;
  } else {
    const float d2 = (chBase >= 'a' && chBase <= 'z') ? std::min(tap.dist[chBase - 'a'], 2.0f) : 1.0f;
    addCost = kFarSubCost + 0.02f * d2;
  }
  return true;
}

inline uint64_t beamKey(const BeamState &s) {
  if (s.wordCount == 1) {
    return (uint64_t(s.nodeOffset) << 16) | (uint64_t(s.edgePos) << 8) | 1ULL;
  }
  uint64_t h = 1469598103934665603ULL;
  for (uint8_t i = 0; i < s.wordLen; ++i) {
    h ^= static_cast<uint64_t>(s.word[i]);
    h *= 1099511628211ULL;
  }
  return h | (1ULL << 63);
}

// Zero-hash-table in-place deduplication and beam pruning, reserving beam capacity for single words
// so 2-word splits never evict genuine single-word typos/misspellings.
void pruneLayer(std::vector<BeamState> &layer, size_t maxKeep) {
  if (layer.empty()) return;
  struct Keyed {
    uint64_t key;
    uint32_t idx;
  };
  std::vector<Keyed> keyed(layer.size());
  for (size_t i = 0; i < layer.size(); ++i) keyed[i] = {beamKey(layer[i]), static_cast<uint32_t>(i)};
  std::sort(keyed.begin(), keyed.end(), [&](const Keyed &a, const Keyed &b) {
    if (a.key != b.key) return a.key < b.key;
    const auto &sa = layer[a.idx];
    const auto &sb = layer[b.idx];
    if (sa.spatialCost != sb.spatialCost) return sa.spatialCost < sb.spatialCost;
    return sa.isExactBase() > sb.isExactBase();
  });

  std::vector<uint32_t> singleIdx, multiIdx;
  singleIdx.reserve(keyed.size());
  uint64_t prevKey = 0;
  for (size_t i = 0; i < keyed.size(); ++i) {
    if (i > 0 && keyed[i].key == prevKey) continue;
    prevKey = keyed[i].key;
    if (layer[keyed[i].idx].wordCount == 1) singleIdx.push_back(keyed[i].idx);
    else multiIdx.push_back(keyed[i].idx);
  }

  auto cmpIdx = [&](uint32_t a, uint32_t b) {
    const auto &sa = layer[a];
    const auto &sb = layer[b];
    if (sa.isExactBase() != sb.isExactBase()) return sa.isExactBase() > sb.isExactBase();
    const float ca = sa.spatialCost + sa.prevWordLangCost * 0.5f;
    const float cb = sb.spatialCost + sb.prevWordLangCost * 0.5f;
    if (ca != cb) return ca < cb;
    if (sa.edits != sb.edits) return sa.edits < sb.edits;
    return sa.wordLen < sb.wordLen;
  };

  const size_t multiCap = std::min(multiIdx.size(), kMaxMultiWordPerLayer);
  const size_t singleCap = maxKeep > multiCap ? maxKeep - multiCap : maxKeep;
  if (singleIdx.size() > singleCap) {
    std::nth_element(singleIdx.begin(), singleIdx.begin() + singleCap, singleIdx.end(), cmpIdx);
    singleIdx.resize(singleCap);
  }
  if (multiIdx.size() > multiCap) {
    std::nth_element(multiIdx.begin(), multiIdx.begin() + multiCap, multiIdx.end(), cmpIdx);
    multiIdx.resize(multiCap);
  }

  std::vector<BeamState> next;
  next.reserve(singleIdx.size() + multiIdx.size());
  for (uint32_t i : singleIdx) next.push_back(layer[i]);
  for (uint32_t i : multiIdx) next.push_back(layer[i]);
  layer = std::move(next);
}

int scoreCandidate(const BeamState &st, int inputSize, uint8_t effFreq, bool isCompletion) {
  float penalty = st.spatialCost;
  if (st.wordCount > 1) penalty += kTerminalSplitCost;
  if (st.proxCount > 0) penalty += kTerminalSlipCost;
  if (st.edits > 0) penalty += kTerminalEditCost;

  const float energy = penalty + st.prevWordLangCost + kRarityWeight * wordRarity(effFreq);
  const float budget = kEnergyBudgetBase + kEnergyBudgetPerChar * static_cast<float>(inputSize);
  const float ratio = energy / budget;
  float score = (ratio < 1.0f) ? (1.0f - ratio) * (1.0f - kHingeCurve * ratio) : 0.0f;

  if (!isCompletion && st.wordCount == 1 && st.isExactBase() && st.edits == 0 && st.proxCount == 0 &&
      st.wordLen == inputSize) {
    if (effFreq == 0) {
      if (!st.hasCaseMismatch() && !st.hasAccentMismatch()) score += kExactMatchBonus;
    } else {
      score += kExactMatchBonus;
      if (st.hasCaseMismatch()) score -= kCaseMismatchPenalty;
      if (st.hasAccentMismatch()) score -= kAccentMismatchPenalty;
    }
  }
  return static_cast<int>(score * kScoreScale);
}

void pushResult(std::vector<DecoderWord> &out, const DecoderWord &cand, size_t capacity) {
  for (auto &e : out) {
    if (e.word == cand.word) {
      if (cand.score > e.score || (cand.score == e.score && cand.kind > e.kind)) e = cand;
      return;
    }
  }
  out.push_back(cand);
  if (out.size() > capacity * 2) {
    std::sort(out.begin(), out.end(), [](const DecoderWord &a, const DecoderWord &b) {
      if (a.score != b.score) return a.score > b.score;
      if (a.word.size() != b.word.size()) return a.word.size() < b.word.size();
      return a.word < b.word;
    });
    out.resize(capacity);
  }
}

// Fast breadth-first search over an exact-prefix subtree so shallow high-frequency completions
// (e.g. "i" -> "in", "is", "it"; "t" -> "to", "the", "that") are always found before deeper branches.
template <typename Trie>
void collectExactCompletions(const Trie &trie, const BeamState &seed, int inputSize, const FreqCallback &freqCb,
                             int visitBudget, std::vector<DecoderWord> &results, size_t maxResults) {
  struct BfsItem {
    uint32_t arrayOffset;
    uint8_t len;
    uint8_t extra;
    char32_t buf[kMaxWordLength];
  };

  auto emit = [&](const char32_t *buf, uint8_t len, int extraChars, uint8_t rawFreq) {
    const std::string wordStr = utf8Encode(buf, len);
    const uint8_t effFreq = freqCb ? freqCb(wordStr, rawFreq) : rawFreq;
    BeamState tmp = seed;
    tmp.spatialCost = seed.spatialCost + kCompleteStartCost + kCompleteStepCost * static_cast<float>(extraChars - 1);
    tmp.exactFlags = 0;
    const int score = scoreCandidate(tmp, inputSize, effFreq, true);
    pushResult(results, {wordStr, score, CandidateKind::Word, extraChars == 1}, maxResults);
  };

  std::deque<BfsItem> q;
  if (!seed.isAtNodeEnd()) {
    NodeView nv;
    if (!trie.readNode(seed.nodeOffset, nv)) return;
    BfsItem item{};
    item.len = seed.wordLen;
    std::memcpy(item.buf, seed.word, seed.wordLen * sizeof(char32_t));
    int extra = 0;
    for (uint8_t p = static_cast<uint8_t>(seed.edgePos + 1); p < nv.charCount && item.len < kMaxWordLength; ++p) {
      item.buf[item.len++] = nv.chars[p];
      ++extra;
    }
    if (extra > 0 && extra <= kMaxCompletionDepth) {
      if (nv.terminal && !nv.notAWord && !nv.offensive) emit(item.buf, item.len, extra, nv.freq);
      if (nv.childrenOffset != kNoOffset && extra < kMaxCompletionDepth) {
        item.arrayOffset = nv.childrenOffset;
        item.extra = static_cast<uint8_t>(extra);
        q.push_back(item);
      }
    }
  } else if (seed.childrenOffset != kNoOffset) {
    BfsItem item{};
    item.arrayOffset = seed.childrenOffset;
    item.len = seed.wordLen;
    item.extra = 0;
    std::memcpy(item.buf, seed.word, seed.wordLen * sizeof(char32_t));
    q.push_back(item);
  }

  int visits = 0;
  while (!q.empty() && visits < visitBudget) {
    BfsItem cur = q.front();
    q.pop_front();
    trie.forEachChild(cur.arrayOffset, [&](const NodeView &child) -> bool {
      if (visits >= visitBudget) return false;
      ++visits;
      if (child.charCount == 0 || cur.len + child.charCount > kMaxWordLength) return true;
      const int nextExtra = static_cast<int>(cur.extra) + child.charCount;
      if (nextExtra > kMaxCompletionDepth) return true;
      BfsItem next;
      next.len = static_cast<uint8_t>(cur.len + child.charCount);
      next.extra = static_cast<uint8_t>(nextExtra);
      next.arrayOffset = child.childrenOffset;
      std::memcpy(next.buf, cur.buf, cur.len * sizeof(char32_t));
      for (uint8_t k = 0; k < child.charCount; ++k) next.buf[cur.len + k] = child.chars[k];
      if (child.terminal && !child.notAWord && !child.offensive) emit(next.buf, next.len, nextExtra, child.freq);
      if (child.childrenOffset != kNoOffset && nextExtra < kMaxCompletionDepth &&
          static_cast<int>(q.size()) < visitBudget) {
        q.push_back(next);
      }
      return visits < visitBudget;
    });
  }
}

template <typename Trie>
std::vector<DecoderWord> runSuggest(const Trie &trie, const ProximityMap &prox, const std::vector<char32_t> &typed,
                                    const std::vector<int> &xs, const std::vector<int> &ys,
                                    const FreqCallback &freqCb, int maxResults) {
  const int N = static_cast<int>(typed.size());
  if (N <= 0 || N >= kMaxWordLength || trie.rootChildrenOffset() == kNoOffset || maxResults <= 0) return {};

  const auto taps = prox.buildTaps(typed, xs, ys);
  const uint8_t maxEdits = (N <= 1) ? 0 : (N <= 4 ? 1 : 2);
  const float maxPenalty = kMaxPenaltyBase + kMaxPenaltyPerChar * static_cast<float>(N);

  std::vector<std::vector<BeamState>> layers(static_cast<size_t>(N + 1));
  BeamState root;
  root.nodeOffset = kNoOffset;
  root.childrenOffset = trie.rootChildrenOffset();
  layers[0].push_back(root);

  auto evalFreq = [&](std::string_view word, uint8_t rawFreq) -> uint8_t {
    return freqCb ? freqCb(word, rawFreq) : rawFreq;
  };

  for (int i = 0; i < N; ++i) {
    auto &curLayer = layers[static_cast<size_t>(i)];
    if (curLayer.empty()) continue;
    pruneLayer(curLayer, i <= 1 ? kBeamWidthFirst : kBeamWidth);

    const auto &tap = taps[static_cast<size_t>(i)];
    auto &nextLayer = layers[static_cast<size_t>(i + 1)];
    nextLayer.reserve(curLayer.size() * 3);

    auto canSplitWord = [&](const BeamState &st, float &firstRarityCost) -> bool {
      if (st.wordCount != 1 || i == 0 || !st.isTerminal() || st.isNotAWord() || st.isOffensive()) return false;
      if (st.wordLen + 2 >= kMaxWordLength) return false;
      if (st.spatialCost > maxPenalty * 0.55f) return false;
      const uint8_t eff = freqCb ? evalFreq(utf8Encode(st.word, st.wordLen), st.freq) : st.freq;
      if (eff < kMinSplitWordFreq) return false;
      const bool shortCapped = st.wordLen < 4 && st.word[0] != toLowerLatin(st.word[0]);
      if (shortCapped && eff < kMinSplitCappedWordFreq) return false;
      firstRarityCost = kRarityWeight * wordRarity(eff);
      return true;
    };

    // Expand space omissions at layer i (charging realistic split cost up front so splits don't flood the beam).
    const size_t baseCount = curLayer.size();
    for (size_t sIdx = 0; sIdx < baseCount; ++sIdx) {
      const BeamState st = curLayer[sIdx];
      float firstRarity = 0.0f;
      if (canSplitWord(st, firstRarity)) {
        const float sc = st.spatialCost + kSplitOmitCost;
        if (sc <= maxPenalty) {
          BeamState split;
          split.nodeOffset = kNoOffset;
          split.childrenOffset = trie.rootChildrenOffset();
          split.spatialCost = sc;
          split.prevWordLangCost = firstRarity;
          split.edits = st.edits;
          split.proxCount = st.proxCount;
          split.wordCount = 2;
          split.exactFlags = 0;
          split.wordLen = st.wordLen;
          std::memcpy(split.word, st.word, st.wordLen * sizeof(char32_t));
          split.word[split.wordLen++] = ' ';
          curLayer.push_back(split);
        }
      }
    }

    for (const BeamState &st : curLayer) {
      if (st.spatialCost > maxPenalty) continue;
      const bool allowEdits = st.edits < maxEdits && st.spatialCost < maxPenalty * 0.85f;

      // 1. Space substitution: tap[i] landed near the spacebar.
      if (tap.hasSpaceProx && i + 1 < N) {
        float firstRarity = 0.0f;
        if (canSplitWord(st, firstRarity)) {
          const float sc = st.spatialCost + kSplitSubBaseCost + kSplitSubDistWeight * tap.distSpace;
          if (sc <= maxPenalty) {
            BeamState split;
            split.nodeOffset = kNoOffset;
            split.childrenOffset = trie.rootChildrenOffset();
            split.spatialCost = sc;
            split.prevWordLangCost = firstRarity;
            split.edits = st.edits;
            split.proxCount = st.proxCount;
            split.wordCount = 2;
            split.exactFlags = 0;
            split.wordLen = st.wordLen;
            std::memcpy(split.word, st.word, st.wordLen * sizeof(char32_t));
            split.word[split.wordLen++] = ' ';
            nextLayer.push_back(split);
          }
        }
      }

      // 2. Insertion (extra typed character tap[i]).
      if (allowEdits && N >= 2 && (i > 0 || st.wordCount == 1)) {
        float insCost = kInsertCost;
        if (i == N - 1) {
          insCost = kTrailingInsertCost;
        } else if (i > 0 && tap.primaryBase != 0 && tap.primaryBase == taps[static_cast<size_t>(i - 1)].primaryBase) {
          insCost = kRepeatInsertCost;
        } else if (i > 0 && tap.primaryBase != 0 &&
                   (taps[static_cast<size_t>(i - 1)].proxMask & (1u << (tap.primaryBase - 'a'))) != 0) {
          insCost = kNeighborInsertCost;
        } else if (i == 0) {
          insCost = kFirstInsertCost;
        }
        if (st.spatialCost + insCost <= maxPenalty) {
          BeamState ins = st;
          ins.spatialCost += insCost;
          ins.edits += 1;
          ins.exactFlags &= static_cast<uint8_t>(~1u);
          nextLayer.push_back(ins);
        }
      }

      // 3. Normal match / proximity / substitution + omissions + transpositions from trie children.
      const bool canTranspose = (i + 1 < N) && allowEdits && st.wordCount == 1;
      const auto &nextTap = (i + 1 < N) ? taps[static_cast<size_t>(i + 1)] : tap;

      visitNextChar(trie, st, [&](char32_t ch, bool fromEdge, const NodeView *childPtr) {
        float multiUpperCost = 0.0f;
        if (st.wordCount > 1 && st.wordLen > 0 && st.word[st.wordLen - 1] == ' ' && ch != toLowerLatin(ch)) {
          multiUpperCost = kSplitUpperCost;
        }
        auto makeChState = [&]() -> BeamState {
          return fromEdge ? advanceMidEdge(st, ch) : advanceChildNode(st, *childPtr);
        };

        // 3a. Direct match / proximity / spelling confusion / substitution against tap[i].
        {
          float addCost = 0.0f;
          bool isProx = false, isEdit = false;
          uint8_t nextExact = st.exactFlags;
          if (scoreCharStep(tap, i, N, maxEdits, allowEdits && st.wordCount == 1, st, ch, addCost, isProx, isEdit,
                            nextExact)) {
            const float total = st.spatialCost + addCost + multiUpperCost;
            if (total <= maxPenalty) {
              BeamState ns = makeChState();
              ns.spatialCost = total;
              ns.exactFlags = nextExact;
              if (isProx) ns.proxCount += 1;
              if (isEdit) ns.edits += 1;
              nextLayer.push_back(ns);
            }
          }
        }

        // 3b. Omission: trie char `ch` omitted before tap[i].
        const bool intentional = isIntentionalOmissionChar(ch) && i > 0;
        const char chBase = baseAsciiLetter(ch);
        const bool regularOmit = allowEdits && st.wordCount == 1 && !intentional && chBase != 0 &&
                                 chBase != tap.primaryBase && st.wordLen < kMaxWordLength - 1;
        if (intentional || regularOmit) {
          float omitCost = kLetterOmitCost;
          if (intentional) {
            omitCost = kSeparatorOmitCost;
          } else if (i == 0) {
            omitCost = kFirstLetterOmitCost;
          } else if (st.wordLen > 0 && toBaseLower(st.word[st.wordLen - 1]) == toBaseLower(ch)) {
            omitCost = kRepeatOmitCost;
          }
          if (st.spatialCost + omitCost + multiUpperCost <= maxPenalty) {
            const BeamState chSt = makeChState();
            visitNextChar(trie, chSt, [&](char32_t gc, bool gcEdge, const NodeView *gcPtr) {
              const char gcBase = baseAsciiLetter(gc);
              const bool gcExact = (tap.primaryBase != 0 && gcBase == tap.primaryBase) ||
                                   (tap.primaryBase == 0 && gc == tap.primaryCode);
              const bool gcProx = !gcExact && gcBase >= 'a' && gcBase <= 'z' &&
                                  (tap.proxMask & (1u << (gcBase - 'a'))) != 0;
              if (!gcExact && !gcProx) return;
              float stepCost = 0.0f;
              if (gcBase >= 'a' && gcBase <= 'z') stepCost = kKeyDistWeight * tap.dist[gcBase - 'a'];
              if (gcProx)
                stepCost += (i == 0 ? kFirstCharSlipCost : kNeighborSlipCost) + (st.proxCount == 0 ? kInitialSlipCost : 0.0f);
              const float total = st.spatialCost + omitCost + stepCost + multiUpperCost;
              if (total <= maxPenalty) {
                BeamState ns = gcEdge ? advanceMidEdge(chSt, gc) : advanceChildNode(chSt, *gcPtr);
                ns.spatialCost = total;
                ns.exactFlags = 0;
                if (!intentional) ns.edits += 1;
                if (gcProx) ns.proxCount += 1;
                nextLayer.push_back(ns);
              }
            });
          }
        }

        // 3c. Adjacent transposition: ch matches tap[i+1] and next trie char gc matches tap[i].
        if (canTranspose && chBase != 0 && chBase != tap.primaryBase) {
          const bool chMatchesNext =
              (chBase == nextTap.primaryBase) ||
              (chBase >= 'a' && chBase <= 'z' && (nextTap.proxMask & (1u << (chBase - 'a'))) != 0);
          if (chMatchesNext) {
            const float d1 = (chBase >= 'a' && chBase <= 'z') ? nextTap.dist[chBase - 'a'] : 0.0f;
            if (st.spatialCost + kTransposeCost + kKeyDistWeight * d1 <= maxPenalty) {
              const BeamState chSt = makeChState();
              visitNextChar(trie, chSt, [&](char32_t gc, bool gcEdge, const NodeView *gcPtr) {
                const char gcBase = baseAsciiLetter(gc);
                if (gcBase == 0) return;
                const bool gcMatchesCur = (gcBase == tap.primaryBase) ||
                                          (gcBase >= 'a' && gcBase <= 'z' && (tap.proxMask & (1u << (gcBase - 'a'))) != 0);
                if (!gcMatchesCur) return;
                const float d2 = (gcBase >= 'a' && gcBase <= 'z') ? tap.dist[gcBase - 'a'] : 0.0f;
                const float total = st.spatialCost + kTransposeCost + kKeyDistWeight * (d1 + d2) + multiUpperCost;
                if (total <= maxPenalty) {
                  BeamState ns = gcEdge ? advanceMidEdge(chSt, gc) : advanceChildNode(chSt, *gcPtr);
                  ns.spatialCost = total;
                  ns.edits += 1;
                  ns.exactFlags = 0;
                  layers[static_cast<size_t>(i + 2)].push_back(ns);
                }
              });
            }
          }
        }
      });
    }
  }

  auto &finalLayer = layers[static_cast<size_t>(N)];
  pruneLayer(finalLayer, kBeamWidth);

  std::vector<DecoderWord> results;
  results.reserve(static_cast<size_t>(maxResults) * 2);

  std::vector<ShortcutTarget> scBuf;
  for (const BeamState &st : finalLayer) {
    if (!st.isTerminal() || st.isOffensive()) continue;
    const std::string wordStr = utf8Encode(st.word, st.wordLen);
    const uint8_t effFreq = evalFreq(wordStr, st.freq);

    if (!st.isNotAWord()) {
      const int score = scoreCandidate(st, N, effFreq, false);
      pushResult(results, {wordStr, score, CandidateKind::Word, true}, static_cast<size_t>(maxResults));
    }

    if (st.shortcutsOffset != kNoOffset && st.wordCount == 1) {
      scBuf.clear();
      trie.readShortcuts(st.shortcutsOffset, scBuf);
      const bool exactShortcut = st.isExactBase() && st.edits == 0 && st.proxCount == 0;
      for (const ShortcutTarget &sc : scBuf) {
        if (sc.word.empty()) continue;
        if (sc.isWhitelist()) {
          if (exactShortcut) {
            pushResult(results, {sc.word, kWhitelistScore, CandidateKind::Whitelist, true},
                       static_cast<size_t>(maxResults));
          } else if (st.spatialCost <= 0.65f) {
            const int scScore = scoreCandidate(st, N, std::max<uint8_t>(effFreq, 180), false);
            pushResult(results, {sc.word, scScore, CandidateKind::Word, true}, static_cast<size_t>(maxResults));
          }
        } else {
          const int baseScore = scoreCandidate(st, N, std::max<uint8_t>(effFreq, 200), false);
          const int scScore = exactShortcut ? (baseScore + 500000) : (baseScore + 150000);
          pushResult(results, {sc.word, scScore, CandidateKind::Shortcut, false}, static_cast<size_t>(maxResults));
        }
      }
    }
  }

  // Phase A: dedicated exact-prefix completion BFS (high recall for clean typing keystroke savings).
  std::vector<const BeamState *> fuzzySeeds;
  for (const BeamState &st : finalLayer) {
    if (st.wordCount != 1 || (st.isAtNodeEnd() && st.childrenOffset == kNoOffset)) continue;
    if (st.isExactBase() && st.edits == 0 && st.proxCount == 0) {
      const int budget = (N <= 1) ? kMaxExactCompletionVisitsLen1 : kMaxExactCompletionVisits;
      collectExactCompletions(trie, st, N, freqCb, budget, results, static_cast<size_t>(maxResults));
    } else {
      fuzzySeeds.push_back(&st);
    }
  }

  // Phase B: bounded BFS for typo/proximity prefix completions.
  if (!fuzzySeeds.empty()) {
    std::sort(fuzzySeeds.begin(), fuzzySeeds.end(),
              [](const BeamState *a, const BeamState *b) { return a->spatialCost < b->spatialCost; });
    if (fuzzySeeds.size() > kFuzzyCompletionSeeds) fuzzySeeds.resize(kFuzzyCompletionSeeds);

    struct CompNode {
      BeamState st;
      int extraDepth;
    };
    std::deque<CompNode> q;
    for (const BeamState *s : fuzzySeeds) q.push_back({*s, 0});

    int visits = 0;
    while (!q.empty() && visits < kMaxFuzzyCompletionVisits) {
      CompNode cur = q.front();
      q.pop_front();
      if (cur.extraDepth >= 6) continue;

      visitNextChar(trie, cur.st, [&](char32_t ch, bool fromEdge, const NodeView *childPtr) {
        if (visits >= kMaxFuzzyCompletionVisits) return;
        visits++;
        BeamState next = fromEdge ? advanceMidEdge(cur.st, ch) : advanceChildNode(cur.st, *childPtr);
        next.spatialCost += (cur.extraDepth == 0) ? kCompleteStartCost : kCompleteStepCost;
        next.exactFlags = 0;
        if (next.spatialCost > maxPenalty + 0.55f) return;

        if (next.isTerminal() && !next.isNotAWord() && !next.isOffensive()) {
          const std::string wordStr = utf8Encode(next.word, next.wordLen);
          const uint8_t effFreq = evalFreq(wordStr, next.freq);
          const int score = scoreCandidate(next, N, effFreq, true);
          pushResult(results, {wordStr, score, CandidateKind::Word, cur.extraDepth == 0},
                     static_cast<size_t>(maxResults));
        }
        if ((!next.isAtNodeEnd() || next.childrenOffset != kNoOffset) &&
            static_cast<int>(q.size()) < kMaxFuzzyCompletionVisits) {
          q.push_back({next, cur.extraDepth + 1});
        }
      });
    }
  }

  std::sort(results.begin(), results.end(), [](const DecoderWord &a, const DecoderWord &b) {
    if (a.score != b.score) return a.score > b.score;
    if (a.word.size() != b.word.size()) return a.word.size() < b.word.size();
    return a.word < b.word;
  });
  if (results.size() > static_cast<size_t>(maxResults)) results.resize(static_cast<size_t>(maxResults));
  return results;
}

// --- 9-Key (T9) Trie Search (shared between EnDict and MemoryTrie) ---

struct T9Node {
  uint32_t nodeOffset = kNoOffset;
  uint32_t childrenOffset = kNoOffset;
  uint32_t shortcutsOffset = kNoOffset;
  uint8_t edgePos = 0;
  uint8_t charCount = 0;
  uint8_t freq = 0;
  uint8_t flags = 0;
  uint8_t wordLen = 0;
  char32_t word[kMaxWordLength]{};

  bool isAtNodeEnd() const { return charCount == 0 || edgePos + 1 >= charCount; }
  bool isTerminal() const { return (flags & 1u) != 0 && isAtNodeEnd(); }
  bool isNotAWord() const { return (flags & 2u) != 0; }
  bool isOffensive() const { return (flags & 4u) != 0; }
};

template <typename Trie, typename Fn>
void stepT9OneChar(const Trie &trie, const T9Node &st, Fn &&fn) {
  if (st.wordLen >= kMaxWordLength) return;
  if (!st.isAtNodeEnd()) {
    NodeView nv;
    if (!trie.readNode(st.nodeOffset, nv)) return;
    const uint8_t nextPos = static_cast<uint8_t>(st.edgePos + 1);
    if (nextPos >= nv.charCount) return;
    T9Node next = st;
    next.edgePos = nextPos;
    const char32_t ch = nv.chars[nextPos];
    next.word[next.wordLen++] = ch;
    fn(next, ch);
    return;
  }
  if (st.childrenOffset == kNoOffset) return;
  trie.forEachChild(st.childrenOffset, [&](const NodeView &child) {
    if (child.charCount == 0) return;
    T9Node next = st;
    next.nodeOffset = child.nodeOffset;
    next.childrenOffset = child.childrenOffset;
    next.shortcutsOffset = child.shortcutsOffset;
    next.edgePos = 0;
    next.charCount = child.charCount;
    next.freq = child.freq;
    next.flags = packNodeFlags(child);
    const char32_t ch = child.chars[0];
    next.word[next.wordLen++] = ch;
    fn(next, ch);
  });
}

template <typename Trie>
std::vector<T9Candidate> runT9Suggest(const Trie &trie, const std::vector<T9Step> &steps, bool isUserLexicon,
                                      const FreqCallback &freqCb, std::string *bestPrefixOut) {
  if (steps.empty() || trie.rootChildrenOffset() == kNoOffset) return {};
  constexpr size_t kMaxFrontier = 512;
  constexpr int kMaxT9CompletionVisits = 400;
  constexpr int kMaxExtraDepth = 8;

  auto evalFreq = [&](std::string_view word, uint8_t rawFreq) -> int {
    return freqCb ? int(freqCb(word, rawFreq)) : int(rawFreq);
  };

  std::vector<T9Node> frontier;
  T9Node root;
  root.childrenOffset = trie.rootChildrenOffset();
  frontier.push_back(root);

  size_t matchedDepth = 0;
  for (size_t idx = 0; idx < steps.size(); ++idx) {
    std::vector<T9Node> next;
    for (const T9Node &node : frontier) {
      stepT9OneChar(trie, node, [&](const T9Node &chNode, char32_t cp) {
        if (t9StepMatches(steps[idx], cp)) {
          if (next.size() < kMaxFrontier) next.push_back(chNode);
        } else if (idx > 0 && steps[idx].literal == 0 && cp == '\'') {
          stepT9OneChar(trie, chNode, [&](const T9Node &gcNode, char32_t gc) {
            if (t9StepMatches(steps[idx], gc) && next.size() < kMaxFrontier) next.push_back(gcNode);
          });
        }
      });
    }
    if (next.empty()) break;
    frontier = std::move(next);
    matchedDepth = idx + 1;
  }

  if (matchedDepth < steps.size()) {
    if (bestPrefixOut && matchedDepth > 0 && !frontier.empty() && matchedDepth > t9StepCount(*bestPrefixOut)) {
      int bestProb = -1;
      std::string best = utf8Encode(frontier.front().word, frontier.front().wordLen);
      for (const T9Node &node : frontier) {
        if (!node.isTerminal() || node.isNotAWord() || node.isOffensive()) continue;
        const std::string w = utf8Encode(node.word, node.wordLen);
        const int prob = evalFreq(w, node.freq);
        if (prob > bestProb) {
          bestProb = prob;
          best = w;
        }
      }
      *bestPrefixOut = std::move(best);
    }
    return {};
  }

  std::vector<T9Candidate> exact, completions;
  std::vector<ShortcutTarget> scBuf;
  for (const T9Node &node : frontier) {
    if (!node.isTerminal() || node.isOffensive()) continue;
    const std::string w = utf8Encode(node.word, node.wordLen);
    const int prob = evalFreq(w, node.freq);
    if (!node.isNotAWord()) {
      exact.push_back({w, prob, true, isUserLexicon, !isUserLexicon, false});
    }
    if (node.shortcutsOffset != kNoOffset) {
      scBuf.clear();
      trie.readShortcuts(node.shortcutsOffset, scBuf);
      for (const ShortcutTarget &sc : scBuf) {
        if (sc.word.empty()) continue;
        const int scProb = !node.isNotAWord() ? prob : 160;
        exact.push_back({sc.word, scProb, true, isUserLexicon, !isUserLexicon, isUserLexicon});
      }
    }
  }

  std::deque<std::pair<T9Node, int>> q;
  for (const T9Node &node : frontier) {
    if (!node.isAtNodeEnd() || node.childrenOffset != kNoOffset) q.emplace_back(node, 0);
  }
  int visits = 0;
  while (!q.empty() && visits < kMaxT9CompletionVisits) {
    auto [cur, depth] = std::move(q.front());
    q.pop_front();
    if (depth >= kMaxExtraDepth) continue;
    stepT9OneChar(trie, cur, [&](const T9Node &chNode, char32_t) {
      if (visits >= kMaxT9CompletionVisits) return;
      visits++;
      if (chNode.isTerminal() && !chNode.isNotAWord() && !chNode.isOffensive()) {
        const std::string w = utf8Encode(chNode.word, chNode.wordLen);
        completions.push_back({w, evalFreq(w, chNode.freq), false, isUserLexicon, !isUserLexicon, false});
      }
      if ((!chNode.isAtNodeEnd() || chNode.childrenOffset != kNoOffset) &&
          static_cast<int>(q.size()) < kMaxT9CompletionVisits) {
        q.emplace_back(chNode, depth + 1);
      }
    });
  }

  std::sort(completions.begin(), completions.end(),
            [](const T9Candidate &a, const T9Candidate &b) { return a.prob > b.prob; });
  if (completions.size() > static_cast<size_t>(kMaxResults)) completions.resize(static_cast<size_t>(kMaxResults));
  exact.insert(exact.end(), completions.begin(), completions.end());
  return exact;
}

}  // namespace

// --- ProximityMap ---

void ProximityMap::setLayout(const Layout &layout) {
  keys_.clear();
  std::fill(std::begin(letterIdx_), std::end(letterIdx_), -1);
  spaceIdx_ = -1;

  std::map<std::pair<int, int>, int> sizes;
  for (const auto &k : layout.keys) {
    if (k.code >= ' ') sizes[{k.width, k.height}]++;
  }
  const auto common =
      std::max_element(sizes.begin(), sizes.end(), [](const auto &a, const auto &b) { return a.second < b.second; });
  keyW_ = common == sizes.end() || common->first.first <= 0 ? 108.0f : static_cast<float>(common->first.first);
  keyH_ = common == sizes.end() || common->first.second <= 0 ? 160.0f : static_cast<float>(common->first.second);

  for (const auto &k : layout.keys) {
    if (k.code < ' ') continue;
    KeyGeom g;
    g.code = k.code;
    g.x = k.x;
    g.y = k.y;
    g.w = k.width;
    g.h = k.height;
    g.cx = k.x + k.width * 0.5f;
    g.cy = k.y + k.height * 0.5f;

    const int idx = static_cast<int>(keys_.size());
    keys_.push_back(g);
    const char b = baseAsciiLetter(k.code);
    if (b >= 'a' && b <= 'z' && letterIdx_[b - 'a'] < 0) letterIdx_[b - 'a'] = idx;
    if (k.code == U' ' && spaceIdx_ < 0) spaceIdx_ = idx;
  }
}

std::pair<int, int> ProximityMap::keyCenter(char32_t code) const {
  const char b = baseAsciiLetter(code);
  if (b >= 'a' && b <= 'z' && letterIdx_[b - 'a'] >= 0) {
    const auto &g = keys_[static_cast<size_t>(letterIdx_[b - 'a'])];
    return {g.x + g.w / 2, g.y + g.h / 2};
  }
  for (const auto &g : keys_) {
    if (g.code == code) return {g.x + g.w / 2, g.y + g.h / 2};
  }
  return {-1, -1};
}

std::vector<ProximityMap::TapInfo> ProximityMap::buildTaps(const std::vector<char32_t> &typed,
                                                           const std::vector<int> &xs,
                                                           const std::vector<int> &ys) const {
  std::vector<TapInfo> out(typed.size());
  const float invW = keyW_ > 0.0f ? 1.0f / keyW_ : 1.0f / 108.0f;
  const float invH = keyH_ > 0.0f ? 1.0f / keyH_ : 1.0f / 160.0f;
  const float proxThresh = kNeighborRadiusRatio * keyW_;
  const float proxThreshSq = proxThresh * proxThresh;

  for (size_t i = 0; i < typed.size(); ++i) {
    TapInfo &t = out[i];
    t.primaryCode = typed[i];
    t.primaryBase = baseAsciiLetter(typed[i]);
    std::fill(std::begin(t.dist), std::end(t.dist), 4.0f);

    int px = i < xs.size() ? xs[i] : -1;
    int py = i < ys.size() ? ys[i] : -1;
    if (px < 0 || py < 0) {
      const auto [cx, cy] = keyCenter(toLowerLatin(typed[i]));
      px = cx;
      py = cy;
    }
    if (px < 0 || py < 0) {
      if (t.primaryBase >= 'a' && t.primaryBase <= 'z') {
        t.dist[t.primaryBase - 'a'] = 0.0f;
        t.proxMask = 1u << (t.primaryBase - 'a');
      }
      continue;
    }

    const float fx = static_cast<float>(px);
    const float fy = static_cast<float>(py);
    for (int b = 0; b < 26; ++b) {
      const int idx = letterIdx_[b];
      if (idx < 0) continue;
      const KeyGeom &g = keys_[static_cast<size_t>(idx)];
      const float nx = (fx - g.cx) * invW;
      const float ny = (fy - g.cy) * invH;
      const float d2 = nx * nx + ny * ny;
      t.dist[b] = (d2 <= kDeadzoneRadiusSq) ? 0.0f : d2;

      const float rx = fx - std::clamp(fx, float(g.x), float(g.x + g.w));
      const float ry = fy - std::clamp(fy, float(g.y), float(g.y + g.h));
      if (rx * rx + ry * ry < proxThreshSq) {
        t.proxMask |= (1u << b);
      }
    }
    if (t.primaryBase >= 'a' && t.primaryBase <= 'z') {
      t.proxMask |= (1u << (t.primaryBase - 'a'));
    }

    if (spaceIdx_ >= 0) {
      const KeyGeom &sg = keys_[static_cast<size_t>(spaceIdx_)];
      const float rx = fx - std::clamp(fx, float(sg.x), float(sg.x + sg.w));
      const float ry = fy - std::clamp(fy, float(sg.y), float(sg.y + sg.h));
      if (rx * rx + ry * ry < proxThreshSq) {
        t.hasSpaceProx = true;
        const float cx = std::clamp(fx, float(sg.x + sg.w * 0.1f), float(sg.x + sg.w * 0.9f));
        const float nx = (fx - cx) * invW;
        const float ny = (fy - sg.cy) * invH;
        const float d2 = nx * nx + ny * ny;
        t.distSpace = (d2 <= kDeadzoneRadiusSq) ? 0.0f : d2;
      }
    }
  }
  return out;
}

// --- Edit Distance & Normalized Score ---

int damerauLevenshtein(std::u32string_view a, std::u32string_view b) {
  const size_t n = a.size();
  const size_t m = b.size();
  if (n == 0) return static_cast<int>(m);
  if (m == 0) return static_cast<int>(n);

  std::array<char32_t, kMaxWordLength> la{}, lb{};
  const size_t nn = std::min(n, static_cast<size_t>(kMaxWordLength));
  const size_t mm = std::min(m, static_cast<size_t>(kMaxWordLength));
  for (size_t i = 0; i < nn; ++i) la[i] = toBaseLower(a[i]);
  for (size_t j = 0; j < mm; ++j) lb[j] = toBaseLower(b[j]);

  std::array<int, (kMaxWordLength + 1) * (kMaxWordLength + 1)> dp{};
  const size_t stride = mm + 1;
  for (size_t i = 0; i <= nn; ++i) dp[i * stride] = static_cast<int>(i);
  for (size_t j = 0; j <= mm; ++j) dp[j] = static_cast<int>(j);

  for (size_t i = 1; i <= nn; ++i) {
    for (size_t j = 1; j <= mm; ++j) {
      const int cost = (la[i - 1] == lb[j - 1]) ? 0 : 1;
      int best = std::min({dp[(i - 1) * stride + j] + 1,
                           dp[i * stride + (j - 1)] + 1,
                           dp[(i - 1) * stride + (j - 1)] + cost});
      if (i > 1 && j > 1 && la[i - 1] == lb[j - 2] && la[i - 2] == lb[j - 1]) {
        best = std::min(best, dp[(i - 2) * stride + (j - 2)] + cost);
      }
      dp[i * stride + j] = best;
    }
  }
  return dp[nn * stride + mm];
}

float normalizedScore(std::u32string_view typed, std::string_view word, int score) {
  if (typed.empty() || word.empty() || score <= 0) return 0.0f;
  const auto after = utf8Decode(word);
  if (after.empty()) return 0.0f;
  const int afterLen = static_cast<int>(after.size());
  int spaces = 0;
  for (char32_t c : after)
    if (c == ' ') ++spaces;
  if (spaces == afterLen) return 0.0f;

  const int dist = damerauLevenshtein(typed, std::u32string_view(after.data(), after.size()));
  if (dist >= afterLen) return 0.0f;
  const float weight = 1.0f - static_cast<float>(dist) / static_cast<float>(afterLen);
  return (static_cast<float>(score) / static_cast<float>(kScoreScale)) * weight;
}

// --- T9 Helpers ---

char t9Digit(char32_t c) {
  const char b = baseAsciiLetter(c);
  if (!b) return 0;
  static constexpr char kMap[26] = {
      '2', '2', '2', '3', '3', '3', '4', '4', '4', '5', '5', '5', '6',
      '6', '6', '7', '7', '7', '7', '8', '8', '8', '9', '9', '9', '9',
  };
  return kMap[b - 'a'];
}

const char *t9Letters(char digit) {
  switch (digit) {
    case '2': return "abc";
    case '3': return "def";
    case '4': return "ghi";
    case '5': return "jkl";
    case '6': return "mno";
    case '7': return "pqrs";
    case '8': return "tuv";
    case '9': return "wxyz";
    default: return "";
  }
}

bool t9StepMatches(const T9Step &step, char32_t cp) {
  if (step.literal) {
    if (step.literal == '\'') return (cp == '\'' || cp == U'’');
    return toLowerLatin(cp) == step.literal || baseAsciiLetter(cp) == static_cast<char>(step.literal);
  }
  return step.digit != 0 && t9Digit(cp) == step.digit;
}

size_t t9StepCount(std::string_view s) {
  size_t n = 0;
  for (char32_t cp : utf8Decode(s))
    if (cp != '\'' && cp != U'’') ++n;
  return n;
}

// --- Public Entry Points ---

std::vector<DecoderWord> suggestEnDict(const EnDict &dict, const ProximityMap &prox,
                                       const std::vector<char32_t> &typed, const std::vector<int> &xs,
                                       const std::vector<int> &ys, int maxResults) {
  return runSuggest(dict, prox, typed, xs, ys, nullptr, maxResults);
}

std::vector<DecoderWord> suggestMemoryTrie(const MemoryTrie &trie, const ProximityMap &prox,
                                           const std::vector<char32_t> &typed, const std::vector<int> &xs,
                                           const std::vector<int> &ys, const FreqCallback &freqCb, int maxResults) {
  return runSuggest(trie, prox, typed, xs, ys, freqCb, maxResults);
}

std::vector<T9Candidate> t9SuggestEnDict(const EnDict &dict, const std::vector<T9Step> &steps,
                                         std::string *bestPrefixOut) {
  return runT9Suggest(dict, steps, false, nullptr, bestPrefixOut);
}

std::vector<T9Candidate> t9SuggestMemoryTrie(const MemoryTrie &trie, const std::vector<T9Step> &steps,
                                             const FreqCallback &freqCb, std::string *bestPrefixOut) {
  return runT9Suggest(trie, steps, true, freqCb, bestPrefixOut);
}

}  // namespace sebtype::en
