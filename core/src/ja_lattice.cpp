// SebType core: Japanese kana-to-kanji lattice, Viterbi+A* N-best, bunsetsu segmentation, prediction, and typo recovery. Apache-2.0, SebType.
#include "ja_lattice.h"
#include "ja_romaji.h"

#include <algorithm>
#include <array>
#include <cmath>
#include <limits>
#include <queue>
#include <unordered_set>

namespace sebtype::ja {

namespace {

constexpr int32_t kInfCost = 1000000000;
constexpr size_t kBeamPerPos = 32;
constexpr size_t kMaxPostingsPerSpan = 20;

// Kana modifier equivalence groups (dakuten, handakuten, small kana) for Pass 2 & mobile modifier-insensitive lookup.
std::vector<char32_t> kanaModifierVariants(char32_t cp) {
  static constexpr std::array<std::array<char32_t, 4>, 29> kGroups = {{
      {U'あ', U'ぁ', 0, 0},       {U'い', U'ぃ', 0, 0},       {U'う', U'ぅ', U'ゔ', 0},
      {U'え', U'ぇ', 0, 0},       {U'お', U'ぉ', 0, 0},       {U'か', U'が', U'ゕ', 0},
      {U'き', U'ぎ', 0, 0},       {U'く', U'ぐ', 0, 0},       {U'け', U'げ', U'ゖ', 0},
      {U'こ', U'ご', 0, 0},       {U'さ', U'ざ', 0, 0},       {U'し', U'じ', 0, 0},
      {U'す', U'ず', 0, 0},       {U'せ', U'ぜ', 0, 0},       {U'そ', U'ぞ', 0, 0},
      {U'た', U'だ', 0, 0},       {U'ち', U'ぢ', 0, 0},       {U'つ', U'づ', U'っ', 0},
      {U'て', U'で', 0, 0},       {U'と', U'ど', 0, 0},       {U'は', U'ば', U'ぱ', 0},
      {U'ひ', U'び', U'ぴ', 0},   {U'ふ', U'ぶ', U'ぷ', 0},   {U'へ', U'べ', U'ぺ', 0},
      {U'ほ', U'ぼ', U'ぽ', 0},   {U'や', U'ゃ', 0, 0},       {U'ゆ', U'ゅ', 0, 0},
      {U'よ', U'ょ', 0, 0},       {U'わ', U'ゎ', 0, 0},
  }};
  std::vector<char32_t> out;
  for (const auto &g : kGroups) {
    bool found = false;
    for (char32_t x : g) {
      if (x == cp) found = true;
    }
    if (found) {
      for (char32_t x : g) {
        if (x != 0 && x != cp) out.push_back(x);
      }
      break;
    }
  }
  return out;
}

bool isAsciiDigit(char32_t cp) { return cp >= '0' && cp <= '9'; }
bool isAsciiAlpha(char32_t cp) { return (cp >= 'a' && cp <= 'z') || (cp >= 'A' && cp <= 'Z'); }

}  // namespace

void JaLattice::init(const JaDict *dict, bool touch) {
  dict_ = dict;
  touch_ = touch;
  if (dict_ && dict_->valid()) {
    nounPos_ = dict_->lookupUserPos(kPosNoun).lid;
    numPos_ = dict_->lookupUserPos(12).lid;    // NUMBER
    alphaPos_ = dict_->lookupUserPos(13).lid;  // ALPHABET
  } else {
    nounPos_ = 1;
    numPos_ = 1;
    alphaPos_ = 1;
  }
}

JaLattice::SpanSlice JaLattice::sliceReading(std::string_view reading) {
  SpanSlice sl;
  sl.charOff.push_back(0);
  for (size_t pos = 0; pos < reading.size();) {
    const char32_t cp = nextCodepoint(reading, pos);
    sl.cps.push_back(cp);
    sl.kanaIds.push_back(charToKanaId(cp));
    sl.charOff.push_back(pos);
  }
  sl.M = sl.cps.size();
  return sl;
}

std::vector<std::vector<JaLattice::LatticeNode>> JaLattice::buildLattice(std::string_view reading, const SpanSlice &sl,
                                                                         const JaStore *store, bool useHistory,
                                                                         bool allowTypo) const {
  const size_t M = sl.M;
  std::vector<std::vector<LatticeNode>> byStart(M);
  if (M == 0) return byStart;

  auto addNode = [&](size_t start, size_t end, LatticeNode n) {
    auto &vec = byStart[start];
    for (auto &ex : vec) {
      if (ex.end == end && ex.lid == n.lid && ex.rid == n.rid && ex.surface == n.surface) {
        if (n.wordCost < ex.wordCost) {
          ex.wordCost = n.wordCost;
          ex.entryId = n.entryId;
          ex.learned = ex.learned || n.learned;
          ex.myWord = ex.myWord || n.myWord;
        }
        return;
      }
    }
    vec.push_back(std::move(n));
  };

  uint32_t singleScratch = 0;

  // 1. Dictionary TRIE exact edges
  if (dict_ && dict_->valid()) {
    for (size_t i = 0; i < M; ++i) {
      uint32_t target = 0;
      for (size_t j = i; j < M; ++j) {
        const uint8_t kid = sl.kanaIds[j];
        if (kid == 0) break;
        if (target & kTrieLeafBit) break;
        uint32_t nextTarget = 0;
        if (!dict_->trieStep(target, kid, nextTarget)) break;
        target = nextTarget;

        const auto posts = dict_->postingsFor(target, singleScratch);
        if (posts.empty()) continue;
        const std::string_view spanRead = reading.substr(sl.charOff[i], sl.charOff[j + 1] - sl.charOff[i]);
        size_t added = 0;
        for (uint32_t eid : posts) {
          if (added >= kMaxPostingsPerSpan) break;
          const JaEntry &e = dict_->entry(eid);
          std::string surf = dict_->entrySurface(eid, spanRead);
          if (surf.empty()) continue;
          if (store && store->isSuppressed(spanRead, surf)) continue;
          LatticeNode node;
          node.start = static_cast<uint16_t>(i);
          node.end = static_cast<uint16_t>(j + 1);
          node.entryId = eid;
          node.lid = e.lid;
          node.rid = e.rid;
          node.wordCost = e.cost;
          node.surface = std::move(surf);
          addNode(i, j + 1, std::move(node));
          ++added;
        }
      }
    }

    // 2. Reading corrections (RCOR, e.g. ふいんき -> 雰囲気)
    for (size_t i = 0; i < M; ++i) {
      const size_t maxLen = std::min<size_t>(M - i, 12);
      for (size_t len = 2; len <= maxLen; ++len) {
        const std::string_view spanRead = reading.substr(sl.charOff[i], sl.charOff[i + len] - sl.charOff[i]);
        const auto corrs = dict_->lookupReadingCorrections(spanRead);
        for (const auto &rc : corrs) {
          if (store && store->isSuppressed(spanRead, rc.word)) continue;
          LatticeNode node;
          node.start = static_cast<uint16_t>(i);
          node.end = static_cast<uint16_t>(i + len);
          node.lid = nounPos_;
          node.rid = nounPos_;
          node.wordCost = 4600;
          node.surface = std::string(rc.word);
          addNode(i, i + len, std::move(node));
        }
      }
    }
  }

  // 3. User learning store & My words / imported user dictionaries
  if (store) {
    for (size_t i = 0; i < M; ++i) {
      const size_t maxLen = std::min<size_t>(M - i, 24);
      for (size_t len = 1; len <= maxLen; ++len) {
        const std::string_view spanRead = reading.substr(sl.charOff[i], sl.charOff[i + len] - sl.charOff[i]);
        const auto matches = store->lookupExact(spanRead);
        for (const auto &m : matches) {
          if (!useHistory && m.learned && !m.myWord) continue;
          const UserPosInfo up = (dict_ && dict_->valid()) ? dict_->lookupUserPos(m.posType) : UserPosInfo{};
          int32_t cost = up.cost;
          if (m.myWord) {
            cost = std::min<int32_t>(cost, 1600);
          } else if (m.learned) {
            cost = std::max<int32_t>(800, cost - 1400 - std::min(m.commits, 8) * 150);
          }
          LatticeNode node;
          node.start = static_cast<uint16_t>(i);
          node.end = static_cast<uint16_t>(i + len);
          node.lid = up.lid;
          node.rid = up.rid;
          node.wordCost = cost;
          node.surface = m.surface;
          node.learned = m.learned;
          node.myWord = m.myWord;
          addNode(i, i + len, std::move(node));
        }
      }
    }
  }

  // 4. Pass 2 Typo / Kana-modifier recovery (1-edit dakuten/small-kana or adjacent transposition)
  if (allowTypo && dict_ && dict_->valid() && M <= 24) {
    auto injectAltReading = [&](size_t start, size_t end, const std::vector<uint8_t> &altIds, int32_t penalty) {
      uint32_t target = 0;
      for (uint8_t kid : altIds) {
        if (kid == 0 || (target & kTrieLeafBit)) return;
        uint32_t nxt = 0;
        if (!dict_->trieStep(target, kid, nxt)) return;
        target = nxt;
      }
      const auto posts = dict_->postingsFor(target, singleScratch);
      if (posts.empty()) return;
      // Reconstruct UTF-8 of altIds only if needed for kSurfEqReading/kSurfEqKatakana
      const std::string_view origRead = reading.substr(sl.charOff[start], sl.charOff[end] - sl.charOff[start]);
      size_t added = 0;
      for (uint32_t eid : posts) {
        if (added >= 4) break;
        const JaEntry &e = dict_->entry(eid);
        if (e.surfOff & (kSurfEqReading | kSurfEqKatakana)) continue;  // skip pure-kana echoes with wrong reading
        std::string surf = dict_->entrySurface(eid, origRead);
        if (surf.empty()) continue;
        if (store && store->isSuppressed(origRead, surf)) continue;
        LatticeNode node;
        node.start = static_cast<uint16_t>(start);
        node.end = static_cast<uint16_t>(end);
        node.entryId = eid;
        node.lid = e.lid;
        node.rid = e.rid;
        node.wordCost = e.cost + penalty;
        node.surface = std::move(surf);
        addNode(start, end, std::move(node));
        ++added;
      }
    };

    for (size_t i = 0; i < M; ++i) {
      const size_t maxLen = std::min<size_t>(M - i, 10);
      for (size_t len = 2; len <= maxLen; ++len) {
        std::vector<uint8_t> alt(sl.kanaIds.begin() + static_cast<ptrdiff_t>(i),
                                 sl.kanaIds.begin() + static_cast<ptrdiff_t>(i + len));
        // 4a. Dakuten / handakuten / small-kana single-char toggle
        for (size_t k = 0; k < len; ++k) {
          const auto vars = kanaModifierVariants(sl.cps[i + k]);
          const uint8_t orig = alt[k];
          for (char32_t v : vars) {
            alt[k] = charToKanaId(v);
            injectAltReading(i, i + len, alt, 1400);
          }
          alt[k] = orig;
        }
        // 4b. Adjacent kana transposition (e.g., にほごん -> にほんご)
        for (size_t k = 0; k + 1 < len; ++k) {
          if (alt[k] == alt[k + 1]) continue;
          std::swap(alt[k], alt[k + 1]);
          injectAltReading(i, i + len, alt, 2000);
          std::swap(alt[k], alt[k + 1]);
        }
      }
    }
  }

  // 5. Contiguous ASCII digit / Latin runs & guaranteed fallback edges
  for (size_t i = 0; i < M;) {
    if (isAsciiDigit(sl.cps[i])) {
      size_t j = i + 1;
      while (j < M && (isAsciiDigit(sl.cps[j]) || sl.cps[j] == '.' || sl.cps[j] == ',')) ++j;
      const std::string_view run = reading.substr(sl.charOff[i], sl.charOff[j] - sl.charOff[i]);
      LatticeNode node;
      node.start = static_cast<uint16_t>(i);
      node.end = static_cast<uint16_t>(j);
      node.lid = numPos_;
      node.rid = numPos_;
      node.wordCost = 3200;
      node.surface = std::string(run);
      addNode(i, j, std::move(node));
      i = j;
    } else if (isAsciiAlpha(sl.cps[i])) {
      size_t j = i + 1;
      while (j < M && (isAsciiAlpha(sl.cps[j]) || isAsciiDigit(sl.cps[j]) || sl.cps[j] == '\'' || sl.cps[j] == '-'))
        ++j;
      const std::string_view run = reading.substr(sl.charOff[i], sl.charOff[j] - sl.charOff[i]);
      LatticeNode node;
      node.start = static_cast<uint16_t>(i);
      node.end = static_cast<uint16_t>(j);
      node.lid = alphaPos_;
      node.rid = alphaPos_;
      node.wordCost = 3400;
      node.surface = std::string(run);
      addNode(i, j, std::move(node));
      i = j;
    } else {
      ++i;
    }
  }

  // Guaranteed single-char fallback so lattice is ALWAYS connected
  for (size_t i = 0; i < M; ++i) {
    const std::string_view chUtf8 = reading.substr(sl.charOff[i], sl.charOff[i + 1] - sl.charOff[i]);
    LatticeNode hiraNode;
    hiraNode.start = static_cast<uint16_t>(i);
    hiraNode.end = static_cast<uint16_t>(i + 1);
    hiraNode.lid = nounPos_;
    hiraNode.rid = nounPos_;
    hiraNode.wordCost = 9800;
    hiraNode.surface = std::string(chUtf8);
    hiraNode.isFallback = true;
    addNode(i, i + 1, std::move(hiraNode));
  }

  // Whole-span katakana & hiragana fallback for OOV loanwords / expressions
  if (M >= 2 && M <= 24) {
    bool allKana = true;
    for (char32_t cp : sl.cps) {
      if (!isHiragana(cp) && cp != 0x30FC) {
        allKana = false;
        break;
      }
    }
    if (allKana) {
      LatticeNode kataNode;
      kataNode.start = 0;
      kataNode.end = static_cast<uint16_t>(M);
      kataNode.lid = nounPos_;
      kataNode.rid = nounPos_;
      // Calibrated above normal multi-morpheme dictionary paths (~1800-2600/char)
      // and well below single-char unknown fallback (~9800/char) so OOV loanwords
      // still form one katakana span without overriding real sentences.
      kataNode.wordCost = 3500 + static_cast<int32_t>(M) * 3800;
      kataNode.surface = hiraganaToKatakana(reading);
      kataNode.isFallback = true;
      addNode(0, M, std::move(kataNode));

      LatticeNode hiraWhole;
      hiraWhole.start = 0;
      hiraWhole.end = static_cast<uint16_t>(M);
      hiraWhole.lid = nounPos_;
      hiraWhole.rid = nounPos_;
      hiraWhole.wordCost = 3900 + static_cast<int32_t>(M) * 3900;
      hiraWhole.surface = std::string(reading);
      hiraWhole.isFallback = true;
      addNode(0, M, std::move(hiraWhole));
    }
  }

  return byStart;
}

JaLattice::ViterbiPath JaLattice::runViterbi(const std::vector<std::vector<LatticeNode>> &byStart, size_t M,
                                             uint16_t leftRid, uint16_t rightLid) const {
  ViterbiPath res;
  if (M == 0) {
    res.totalCost = 0;
    return res;
  }

  struct State {
    uint16_t startPos = 0;
    uint16_t nodeIdx = 0;
    int32_t bestCost = kInfCost;
    int32_t prevEndPos = -1;
    int32_t prevStateIdx = -1;
  };
  // statesByEnd[pos] stores up to kBeamPerPos best states ending at character offset `pos`.
  std::vector<std::vector<State>> statesByEnd(M + 1);

  for (size_t pos = 0; pos < M; ++pos) {
    // Prune incoming states ending at `pos` to top kBeamPerPos for O(M) speed on long sentences.
    if (pos > 0) {
      auto &inc = statesByEnd[pos];
      if (inc.empty()) continue;
      if (inc.size() > kBeamPerPos) {
        std::nth_element(inc.begin(), inc.begin() + static_cast<ptrdiff_t>(kBeamPerPos), inc.end(),
                         [](const State &a, const State &b) { return a.bestCost < b.bestCost; });
        inc.resize(kBeamPerPos);
      }
    }

    const auto &outs = byStart[pos];
    for (size_t ni = 0; ni < outs.size(); ++ni) {
      const LatticeNode &node = outs[ni];
      int32_t best = kInfCost;
      int32_t bestPrevIdx = -1;

      if (pos == 0) {
        const int32_t conn = dict_ ? dict_->connCost(leftRid, node.lid) : 0;
        const int32_t pref = (dict_ && leftRid == 0) ? dict_->prefixPenalty(node.lid) : 0;
        best = node.wordCost + conn + pref;
      } else {
        const auto &inc = statesByEnd[pos];
        for (size_t pi = 0; pi < inc.size(); ++pi) {
          const State &ps = inc[pi];
          const LatticeNode &pnode = byStart[ps.startPos][ps.nodeIdx];
          int32_t trans = dict_ ? dict_->connCost(pnode.rid, node.lid) : 0;
          if (dict_ && pnode.entryId != UINT32_MAX && node.entryId != UINT32_MAX) {
            trans += dict_->bigramDelta(pnode.entryId, node.entryId);
          }
          const int32_t cand = ps.bestCost + trans + node.wordCost;
          if (cand < best) {
            best = cand;
            bestPrevIdx = static_cast<int32_t>(pi);
          }
        }
      }

      if (best < kInfCost) {
        statesByEnd[node.end].push_back(State{static_cast<uint16_t>(pos), static_cast<uint16_t>(ni), best,
                                              pos == 0 ? -1 : static_cast<int32_t>(pos), bestPrevIdx});
      }
    }
  }

  // Select best EOS state at M
  int32_t bestFinal = kInfCost;
  int32_t bestIdx = -1;
  const auto &endStates = statesByEnd[M];
  for (size_t i = 0; i < endStates.size(); ++i) {
    const State &s = endStates[i];
    const LatticeNode &node = byStart[s.startPos][s.nodeIdx];
    const int32_t conn = dict_ ? dict_->connCost(node.rid, rightLid) : 0;
    const int32_t suff = (dict_ && rightLid == 0) ? dict_->suffixPenalty(node.rid) : 0;
    const int32_t total = s.bestCost + conn + suff;
    if (total < bestFinal) {
      bestFinal = total;
      bestIdx = static_cast<int32_t>(i);
    }
  }

  if (bestIdx < 0) return res;
  res.totalCost = bestFinal;

  // Backtrack path
  int32_t curEnd = static_cast<int32_t>(M);
  int32_t curIdx = bestIdx;
  while (curEnd > 0 && curIdx >= 0) {
    const State &s = statesByEnd[static_cast<size_t>(curEnd)][static_cast<size_t>(curIdx)];
    res.nodes.push_back(byStart[s.startPos][s.nodeIdx]);
    curEnd = s.prevEndPos;
    curIdx = s.prevStateIdx;
  }
  std::reverse(res.nodes.begin(), res.nodes.end());
  return res;
}

std::vector<JaCandidate> JaLattice::runAStarNBest(const std::vector<std::vector<LatticeNode>> &byStart, size_t M,
                                                  uint16_t leftRid, uint16_t rightLid, int kBest,
                                                  std::string_view reading) const {
  std::vector<JaCandidate> results;
  if (M == 0 || kBest <= 0) return results;

  // Backward Viterbi: exact minimum cost from each node (pos, ni) to rightLid (EOS).
  std::vector<std::vector<int32_t>> hCost(M);
  for (size_t pos = 0; pos < M; ++pos) hCost[pos].assign(byStart[pos].size(), kInfCost);

  for (size_t pos = M; pos-- > 0;) {
    for (size_t ni = 0; ni < byStart[pos].size(); ++ni) {
      const LatticeNode &node = byStart[pos][ni];
      if (node.end == M) {
        const int32_t conn = dict_ ? dict_->connCost(node.rid, rightLid) : 0;
        const int32_t suff = (dict_ && rightLid == 0) ? dict_->suffixPenalty(node.rid) : 0;
        hCost[pos][ni] = conn + suff;
      } else {
        int32_t best = kInfCost;
        const auto &nexts = byStart[node.end];
        for (size_t nj = 0; nj < nexts.size(); ++nj) {
          const int32_t nh = hCost[node.end][nj];
          if (nh >= kInfCost) continue;
          const LatticeNode &n2 = nexts[nj];
          int32_t trans = dict_ ? dict_->connCost(node.rid, n2.lid) : 0;
          if (dict_ && node.entryId != UINT32_MAX && n2.entryId != UINT32_MAX) {
            trans += dict_->bigramDelta(node.entryId, n2.entryId);
          }
          const int32_t cand = trans + n2.wordCost + nh;
          if (cand < best) best = cand;
        }
        hCost[pos][ni] = best;
      }
    }
  }

  // Forward A* search using exact admissible heuristic hCost[pos][ni]
  struct AStarItem {
    int32_t fCost = 0;
    int32_t gCost = 0;
    uint16_t pos = 0;
    uint16_t nodeIdx = 0;
    int32_t parentItem = -1;
    bool operator>(const AStarItem &o) const { return fCost > o.fCost; }
  };

  std::priority_queue<AStarItem, std::vector<AStarItem>, std::greater<AStarItem>> pq;
  std::vector<AStarItem> pool;
  pool.reserve(512);

  for (size_t ni = 0; ni < byStart[0].size(); ++ni) {
    if (hCost[0][ni] >= kInfCost) continue;
    const LatticeNode &node = byStart[0][ni];
    const int32_t conn = dict_ ? dict_->connCost(leftRid, node.lid) : 0;
    const int32_t pref = (dict_ && leftRid == 0) ? dict_->prefixPenalty(node.lid) : 0;
    const int32_t g = conn + pref + node.wordCost;
    pq.push(AStarItem{g + hCost[0][ni], g, 0, static_cast<uint16_t>(ni), -1});
  }

  std::unordered_set<std::string> seen;
  const int maxPops = std::max(kBest * 24, 160);
  int pops = 0;
  while (!pq.empty() && static_cast<int>(results.size()) < kBest && pops < maxPops) {
    const AStarItem cur = pq.top();
    pq.pop();
    ++pops;

    const int32_t curPoolIdx = static_cast<int32_t>(pool.size());
    pool.push_back(cur);

    const LatticeNode &node = byStart[cur.pos][cur.nodeIdx];
    if (node.end == M) {
      // Reconstruct full surface string
      std::vector<const LatticeNode *> chain;
      for (int32_t p = curPoolIdx; p >= 0; p = pool[static_cast<size_t>(p)].parentItem) {
        const auto &it = pool[static_cast<size_t>(p)];
        chain.push_back(&byStart[it.pos][it.nodeIdx]);
      }
      std::reverse(chain.begin(), chain.end());
      std::string text;
      bool anyLearned = false, anyMyWord = false;
      for (const LatticeNode *n : chain) {
        text += n->surface;
        anyLearned |= n->learned;
        anyMyWord |= n->myWord;
      }
      if (seen.insert(text).second) {
        JaCandidate cand;
        cand.text = std::move(text);
        cand.reading = std::string(reading);
        cand.cost = cur.fCost;
        cand.lid = chain.front()->lid;
        cand.rid = chain.back()->rid;
        cand.learned = anyLearned && chain.size() == 1;
        cand.myWord = anyMyWord && chain.size() == 1;
        results.push_back(std::move(cand));
      }
      continue;
    }

    const size_t nxtPos = node.end;
    const auto &nexts = byStart[nxtPos];
    for (size_t nj = 0; nj < nexts.size(); ++nj) {
      if (hCost[nxtPos][nj] >= kInfCost) continue;
      const LatticeNode &n2 = nexts[nj];
      int32_t trans = dict_ ? dict_->connCost(node.rid, n2.lid) : 0;
      if (dict_ && node.entryId != UINT32_MAX && n2.entryId != UINT32_MAX) {
        trans += dict_->bigramDelta(node.entryId, n2.entryId);
      }
      const int32_t ng = cur.gCost + trans + n2.wordCost;
      const int32_t nf = ng + hCost[nxtPos][nj];
      if (nf < kInfCost) {
        pq.push(AStarItem{nf, ng, static_cast<uint16_t>(nxtPos), static_cast<uint16_t>(nj), curPoolIdx});
      }
    }
  }
  return results;
}

std::vector<BunsetsuSegment> JaLattice::groupBunsetsu(const std::vector<LatticeNode> &path, const SpanSlice &sl,
                                                      std::string_view fullReading, std::string_view fullRaw,
                                                      size_t baseCharOffset) const {
  std::vector<BunsetsuSegment> segs;
  if (path.empty()) return segs;

  // Approximate raw slice mapping proportionally if lengths differ (exact slice is handled by RomajiBuffer in japanese.cpp).
  const size_t totalM = sl.M;

  BunsetsuSegment cur;
  cur.startChar = baseCharOffset + path[0].start;
  cur.endChar = baseCharOffset + path[0].end;
  cur.surface = path[0].surface;
  cur.lid = path[0].lid;
  cur.rid = path[0].rid;
  cur.cost = path[0].wordCost;
  size_t curLocalStart = path[0].start;
  size_t curLocalEnd = path[0].end;

  auto flushCur = [&]() {
    cur.reading = std::string(
        fullReading.substr(sl.charOff[curLocalStart], sl.charOff[curLocalEnd] - sl.charOff[curLocalStart]));
    if (!fullRaw.empty() && totalM > 0) {
      const size_t rStart = (curLocalStart * fullRaw.size()) / totalM;
      const size_t rEnd = (curLocalEnd * fullRaw.size()) / totalM;
      cur.raw = std::string(fullRaw.substr(rStart, rEnd - rStart));
    }
    segs.push_back(std::move(cur));
  };

  for (size_t i = 1; i < path.size(); ++i) {
    const LatticeNode &prev = path[i - 1];
    const LatticeNode &next = path[i];
    const bool bnd = dict_ ? dict_->isBunsetsuBoundary(prev.rid, next.lid) : true;
    if (bnd) {
      flushCur();
      cur = {};
      cur.startChar = baseCharOffset + next.start;
      cur.endChar = baseCharOffset + next.end;
      cur.surface = next.surface;
      cur.lid = next.lid;
      cur.rid = next.rid;
      cur.cost = next.wordCost;
      curLocalStart = next.start;
      curLocalEnd = next.end;
    } else {
      cur.endChar = baseCharOffset + next.end;
      cur.surface += next.surface;
      cur.rid = next.rid;
      cur.cost += next.wordCost;
      curLocalEnd = next.end;
    }
  }
  flushCur();
  return segs;
}

ConversionResult JaLattice::convert(std::string_view reading, std::string_view rawAscii, const JaStore *store,
                                    bool useHistory) const {
  ConversionResult out;
  const SpanSlice sl = sliceReading(reading);
  if (sl.M == 0) return out;

  auto byStart = buildLattice(reading, sl, store, useHistory, /*allowTypo=*/touch_);
  ViterbiPath best = runViterbi(byStart, sl.M, 0, 0);

  // Pass 2 typo recovery on PC when Pass 1 used an OOV/fallback node or looks suspect.
  const bool hasFallback = std::any_of(best.nodes.begin(), best.nodes.end(),
                                       [](const LatticeNode &n) { return n.isFallback; });
  if (!touch_ && sl.M >= 2 && sl.M <= 24 &&
      (hasFallback || best.totalCost > static_cast<int32_t>(sl.M) * 2600 + 2500)) {
    auto typoLattice = buildLattice(reading, sl, store, useHistory, /*allowTypo=*/true);
    ViterbiPath alt = runViterbi(typoLattice, sl.M, 0, 0);
    if (alt.totalCost + 400 < best.totalCost) {
      best = std::move(alt);
    }
  }

  out.totalCost = best.totalCost;
  out.segments = groupBunsetsu(best.nodes, sl, reading, rawAscii, 0);
  return out;
}

bool JaLattice::resizeSegment(std::vector<BunsetsuSegment> &segments, size_t focusIdx, int deltaChars,
                              std::string_view fullReading, std::string_view fullRaw, const JaStore *store,
                              bool useHistory) const {
  if (focusIdx >= segments.size() || deltaChars == 0) return false;
  const SpanSlice fullSl = sliceReading(fullReading);
  const size_t totalM = fullSl.M;
  if (totalM == 0) return false;

  const size_t segStart = segments[focusIdx].startChar;
  const int64_t wantEnd = static_cast<int64_t>(segments[focusIdx].endChar) + deltaChars;
  if (wantEnd <= static_cast<int64_t>(segStart) || wantEnd > static_cast<int64_t>(totalM)) return false;
  const size_t newEnd = static_cast<size_t>(wantEnd);

  const uint16_t prevRid = focusIdx > 0 ? segments[focusIdx - 1].rid : 0;

  // Decode resized segment [segStart, newEnd)
  const std::string_view segRead =
      fullReading.substr(fullSl.charOff[segStart], fullSl.charOff[newEnd] - fullSl.charOff[segStart]);
  const SpanSlice segSl = sliceReading(segRead);
  const auto segLat = buildLattice(segRead, segSl, store, useHistory, false);
  const ViterbiPath segPath = runViterbi(segLat, segSl.M, prevRid, 0);

  BunsetsuSegment resized;
  resized.startChar = segStart;
  resized.endChar = newEnd;
  resized.reading = std::string(segRead);
  if (!fullRaw.empty()) {
    const size_t rStart = (segStart * fullRaw.size()) / totalM;
    const size_t rEnd = (newEnd * fullRaw.size()) / totalM;
    resized.raw = std::string(fullRaw.substr(rStart, rEnd - rStart));
  }
  if (!segPath.nodes.empty()) {
    for (const auto &n : segPath.nodes) resized.surface += n.surface;
    resized.lid = segPath.nodes.front().lid;
    resized.rid = segPath.nodes.back().rid;
    resized.cost = segPath.totalCost;
  } else {
    resized.surface = resized.reading;
    resized.lid = nounPos_;
    resized.rid = nounPos_;
  }

  // Keep prefix segments before focusIdx, insert resized, then re-segment tail [newEnd, totalM)
  segments.resize(focusIdx);
  segments.push_back(std::move(resized));

  if (newEnd < totalM) {
    const std::string_view tailRead = fullReading.substr(fullSl.charOff[newEnd]);
    const SpanSlice tailSl = sliceReading(tailRead);
    const auto tailLat = buildLattice(tailRead, tailSl, store, useHistory, false);
    const ViterbiPath tailPath = runViterbi(tailLat, tailSl.M, segments.back().rid, 0);
    std::string_view tailRaw;
    if (!fullRaw.empty()) tailRaw = fullRaw.substr((newEnd * fullRaw.size()) / totalM);
    auto tailSegs = groupBunsetsu(tailPath.nodes, tailSl, tailRead, tailRaw, newEnd);
    for (auto &ts : tailSegs) segments.push_back(std::move(ts));
  }
  return true;
}

std::vector<JaCandidate> JaLattice::segmentCandidates(std::string_view segReading, std::string_view segRaw,
                                                      uint16_t prevRid, uint16_t nextLid, const JaStore *store,
                                                      bool useHistory, int maxCandidates) const {
  std::vector<JaCandidate> out;
  if (segReading.empty()) return out;
  std::unordered_set<std::string> seen;

  auto pushUnique = [&](JaCandidate c) {
    if (c.text.empty()) return;
    if (static_cast<int>(out.size()) >= maxCandidates) return;
    if (seen.insert(c.text).second) out.push_back(std::move(c));
  };

  // 1. Exact user matches (My words & learned picks) pinned at top when history enabled
  if (store) {
    const auto umatches = store->lookupExact(segReading);
    for (const auto &m : umatches) {
      if (!useHistory && m.learned && !m.myWord) continue;
      if (!m.myWord && !m.learned) continue;
      const UserPosInfo up = (dict_ && dict_->valid()) ? dict_->lookupUserPos(m.posType) : UserPosInfo{};
      JaCandidate c;
      c.text = m.surface;
      c.reading = std::string(segReading);
      c.description = m.comment;
      c.lid = up.lid;
      c.rid = up.rid;
      c.learned = m.learned;
      c.myWord = m.myWord;
      c.fromHistory = m.learned && !m.myWord;
      pushUnique(std::move(c));
    }
  }

  // 2. Lattice A* N-best conditioned on (prevRid, nextLid)
  const SpanSlice sl = sliceReading(segReading);
  const auto lat = buildLattice(segReading, sl, store, useHistory, touch_);
  auto nbest = runAStarNBest(lat, sl.M, prevRid, nextLid, std::min(maxCandidates, 24), segReading);
  for (auto &c : nbest) pushUnique(std::move(c));

  // 3. Deterministic mode forms: Hiragana, Full Katakana, Half Katakana, Full/Half Alnum
  {
    JaCandidate h;
    h.text = RomajiBuffer::toHiragana(segReading);
    h.reading = std::string(segReading);
    h.lid = nounPos_;
    h.rid = nounPos_;
    pushUnique(std::move(h));

    JaCandidate fk;
    fk.text = RomajiBuffer::toFullKatakana(segReading);
    fk.reading = std::string(segReading);
    fk.lid = nounPos_;
    fk.rid = nounPos_;
    pushUnique(std::move(fk));

    JaCandidate hk;
    hk.text = toHalfWidthKatakana(segReading);
    hk.reading = std::string(segReading);
    hk.description = "半角";
    hk.lid = nounPos_;
    hk.rid = nounPos_;
    pushUnique(std::move(hk));

    if (!segRaw.empty()) {
      JaCandidate ha;
      ha.text = RomajiBuffer::toHalfAlnum(segRaw, 0);
      ha.reading = std::string(segReading);
      ha.description = "半角";
      ha.lid = alphaPos_;
      ha.rid = alphaPos_;
      pushUnique(std::move(ha));

      JaCandidate fa;
      fa.text = RomajiBuffer::toFullAlnum(segRaw, 0);
      fa.reading = std::string(segReading);
      fa.description = "全角";
      fa.lid = alphaPos_;
      fa.rid = alphaPos_;
      pushUnique(std::move(fa));
    }
  }

  // 4. Single Kanji + Variant annotations (SKNJ)
  if (dict_ && dict_->valid()) {
    const std::string_view sk = dict_->lookupSingleKanji(segReading);
    if (!sk.empty()) {
      for (size_t pos = 0; pos < sk.size() && static_cast<int>(out.size()) < maxCandidates;) {
        const size_t start = pos;
        (void)nextCodepoint(sk, pos);
        const std::string_view ch = sk.substr(start, pos - start);
        if (store && store->isSuppressed(segReading, ch)) continue;
        JaCandidate c;
        c.text = std::string(ch);
        c.reading = std::string(segReading);
        const std::string_view vdesc = dict_->lookupVariantDesc(ch);
        if (!vdesc.empty()) c.description = std::string(vdesc);
        c.lid = nounPos_;
        c.rid = nounPos_;
        pushUnique(std::move(c));
      }
    }

    // 5. Symbols, Emoticons & Emoji (SYMB)
    const auto syms = dict_->lookupSymbols(segReading);
    for (const auto &s : syms) {
      if (static_cast<int>(out.size()) >= maxCandidates) break;
      JaCandidate c;
      c.text = std::string(s.value);
      c.reading = std::string(segReading);
      c.description = std::string(s.desc);
      c.cursorOffset = s.cursorOffset;
      c.lid = nounPos_;
      c.rid = nounPos_;
      pushUnique(std::move(c));
    }
  }

  return out;
}

std::vector<JaCandidate> JaLattice::decodeNBest(std::string_view reading, const JaStore *store, bool useHistory,
                                                int maxCandidates, uint16_t leftRid, uint16_t rightLid) const {
  const SpanSlice sl = sliceReading(reading);
  if (sl.M == 0) return {};
  auto lat = buildLattice(reading, sl, store, useHistory, touch_);
  auto res = runAStarNBest(lat, sl.M, leftRid, rightLid, maxCandidates, reading);
  if (!touch_ && sl.M >= 2 && sl.M <= 24 &&
      (res.empty() || res[0].cost > static_cast<int32_t>(sl.M) * 2600 + 2500)) {
    auto typoLat = buildLattice(reading, sl, store, useHistory, true);
    auto alt = runAStarNBest(typoLat, sl.M, leftRid, rightLid, maxCandidates, reading);
    if (!alt.empty() && (res.empty() || alt[0].cost + 400 < res[0].cost)) return alt;
  }
  return res;
}

std::vector<JaCandidate> JaLattice::predict(std::string_view reading, std::string_view rawAscii, const JaStore *store,
                                            bool useHistory, int maxCandidates) const {
  std::vector<JaCandidate> out;
  if (reading.empty() || maxCandidates <= 0) return out;
  std::unordered_set<std::string> seen;

  auto pushUnique = [&](JaCandidate c) {
    if (c.text.empty() || static_cast<int>(out.size()) >= maxCandidates) return;
    if (seen.insert(c.text).second) out.push_back(std::move(c));
  };

  // 1. User history & My words (exact + prefix completions)
  if (store) {
    const auto umatches = store->lookupPrefix(reading, static_cast<size_t>(maxCandidates));
    for (const auto &m : umatches) {
      if (!useHistory && m.learned && !m.myWord) continue;
      if (!m.myWord && !m.learned) continue;
      const UserPosInfo up = (dict_ && dict_->valid()) ? dict_->lookupUserPos(m.posType) : UserPosInfo{};
      JaCandidate c;
      c.text = m.surface;
      c.reading = m.reading;
      c.description = m.comment;
      c.lid = up.lid;
      c.rid = up.rid;
      c.learned = m.learned;
      c.myWord = m.myWord;
      c.fromHistory = m.learned && !m.myWord;
      pushUnique(std::move(c));
    }
  }

  // 2. Collect exact conversions and TRIE prefix completions into a unified cost-ranked pool
  // so common prefix completions (e.g. にほ -> 日本語) naturally outrank rare exact homophones (2歩).
  const SpanSlice sl = sliceReading(reading);
  std::vector<JaCandidate> pool;
  const int exactCount = touch_ ? std::min(maxCandidates, 6) : std::min(maxCandidates, 4);
  if (sl.M > 0) {
    auto nbest = decodeNBest(reading, store, useHistory, exactCount, 0, 0);
    for (auto &c : nbest) pool.push_back(std::move(c));
  }

  // 3. Dictionary TRIE prefix completions (BFS up to +8 kana deeper, capped at 1500 nodes)
  if (dict_ && dict_->valid() && sl.M >= 2 && sl.M <= 12) {
    uint32_t cur = 0;
    bool ok = true;
    for (uint8_t kid : sl.kanaIds) {
      if (kid == 0 || (cur & kTrieLeafBit)) {
        ok = false;
        break;
      }
      uint32_t nxt = 0;
      if (!dict_->trieStep(cur, kid, nxt)) {
        ok = false;
        break;
      }
      cur = nxt;
    }

    if (ok && !(cur & kTrieLeafBit)) {
      struct BfsNode {
        uint32_t target;
        std::string readUtf8;
        int depth;
      };
      std::vector<BfsNode> q;
      q.reserve(512);
      q.push_back({cur, std::string(reading), 0});

      uint32_t scratch = 0;
      size_t head = 0;
      constexpr int kMaxDepth = 8;
      constexpr size_t kMaxVisited = 1500;

      auto appendKanaId = [](uint8_t kid, std::string &s) -> bool {
        if (kid >= 1 && kid <= 86) {
          appendUtf8(static_cast<char32_t>(0x3041 + (kid - 1)), s);
          return true;
        }
        if (kid == 87) {
          appendUtf8(0x30FC, s);
          return true;
        }
        return false;
      };

      while (head < q.size() && q.size() < kMaxVisited) {
        const BfsNode bn = q[head++];
        if (bn.depth > 0) {
          const auto posts = dict_->postingsFor(bn.target, scratch);
          size_t taken = 0;
          for (uint32_t eid : posts) {
            if (taken >= 2) break;
            const JaEntry &e = dict_->entry(eid);
            if (e.cost > 6800) break;  // postings are sorted ascending by cost
            std::string surf = dict_->entrySurface(eid, bn.readUtf8);
            if (surf.empty()) continue;
            if (store && store->isSuppressed(bn.readUtf8, surf)) continue;
            JaCandidate c;
            c.text = std::move(surf);
            c.reading = bn.readUtf8;
            // Calibrate onto the same BOS+word+EOS scale as exact N-best, with mild depth penalty.
            c.cost = e.cost + dict_->connCost(0, e.lid) + dict_->connCost(e.rid, 0) + bn.depth * 180 + 350;
            c.lid = e.lid;
            c.rid = e.rid;
            pool.push_back(std::move(c));
            ++taken;
          }
        }
        if (bn.depth < kMaxDepth && !(bn.target & kTrieLeafBit)) {
          dict_->trieForEachChild(bn.target, [&](uint8_t kid, uint32_t childTarget) {
            if (q.size() >= kMaxVisited) return;
            std::string nextRead = bn.readUtf8;
            if (!appendKanaId(kid, nextRead)) return;
            q.push_back({childTarget, std::move(nextRead), bn.depth + 1});
          });
        }
      }
    }
  }

  std::sort(pool.begin(), pool.end(), [](const JaCandidate &a, const JaCandidate &b) { return a.cost < b.cost; });
  for (auto &c : pool) pushUnique(std::move(c));

  // 4. Symbols / Emoji on exact reading match
  if (dict_ && dict_->valid()) {
    const auto syms = dict_->lookupSymbols(reading);
    int symAdded = 0;
    for (const auto &s : syms) {
      if (symAdded >= 3 || static_cast<int>(out.size()) >= maxCandidates) break;
      JaCandidate c;
      c.text = std::string(s.value);
      c.reading = std::string(reading);
      c.description = std::string(s.desc);
      c.cursorOffset = s.cursorOffset;
      c.lid = nounPos_;
      c.rid = nounPos_;
      pushUnique(std::move(c));
      ++symAdded;
    }
  }

  // 5. Fallback hiragana / katakana / raw ASCII
  {
    JaCandidate h;
    h.text = std::string(reading);
    h.reading = std::string(reading);
    h.lid = nounPos_;
    h.rid = nounPos_;
    pushUnique(std::move(h));

    JaCandidate k;
    k.text = hiraganaToKatakana(reading);
    k.reading = std::string(reading);
    k.lid = nounPos_;
    k.rid = nounPos_;
    pushUnique(std::move(k));

    if (!rawAscii.empty()) {
      JaCandidate r;
      r.text = std::string(rawAscii);
      r.reading = std::string(reading);
      r.lid = alphaPos_;
      r.rid = alphaPos_;
      pushUnique(std::move(r));
    }
  }

  return out;
}

std::vector<JaCandidate> JaLattice::nextWords(std::string_view prevSurface, uint16_t prevRid, const JaStore *store,
                                              int maxCandidates) const {
  std::vector<JaCandidate> out;
  if (maxCandidates <= 0) return out;
  std::unordered_set<std::string> seen;

  auto pushUnique = [&](JaCandidate c) {
    if (c.text.empty() || static_cast<int>(out.size()) >= maxCandidates) return;
    if (seen.insert(c.text).second) out.push_back(std::move(c));
  };

  // 1. User learned transitions
  if (store && !prevSurface.empty()) {
    const auto nexts = store->lookupNext(prevSurface, static_cast<size_t>(maxCandidates));
    for (const auto &n : nexts) {
      JaCandidate c;
      c.text = n.surface;
      c.learned = true;
      c.fromHistory = true;
      pushUnique(std::move(c));
    }
  }

  // 2. Compatible suffixes / particles from SUFX scored with connection matrix
  if (dict_ && dict_->valid() && dict_->suffixCount() > 0) {
    struct ScoredSufx {
      int32_t score;
      uint32_t idx;
    };
    std::vector<ScoredSufx> scored;
    const uint32_t n = std::min<uint32_t>(dict_->suffixCount(), 400);
    scored.reserve(n);
    for (uint32_t i = 0; i < n; ++i) {
      const SufxView sv = dict_->suffixAt(i);
      if (sv.surface.empty()) continue;
      const int32_t cc = prevRid > 0 ? dict_->connCost(prevRid, sv.lid) : 0;
      if (cc >= kConnInvalidCost) continue;
      scored.push_back({cc + sv.cost, i});
    }
    std::sort(scored.begin(), scored.end(), [](const ScoredSufx &a, const ScoredSufx &b) { return a.score < b.score; });
    for (const auto &sc : scored) {
      if (static_cast<int>(out.size()) >= maxCandidates) break;
      const SufxView sv = dict_->suffixAt(sc.idx);
      JaCandidate c;
      c.text = std::string(sv.surface);
      c.reading = std::string(sv.reading);
      c.cost = sc.score;
      c.lid = sv.lid;
      c.rid = sv.rid;
      pushUnique(std::move(c));
    }
  }

  return out;
}

}  // namespace sebtype::ja
