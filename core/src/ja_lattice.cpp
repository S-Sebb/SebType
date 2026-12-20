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
constexpr int32_t kExactKataMaxWordCost = 5800;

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

int32_t JaLattice::exactKataCostCap() const {
  const int32_t nounConn =
      (dict_ && dict_->valid()) ? (dict_->connCost(0, nounPos_) + dict_->connCost(nounPos_, 0)) : 0;
  return nounConn + kExactKataMaxWordCost;
}

bool JaLattice::walkTrie(const SpanSlice &sl, uint32_t &outNode) const {
  if (!dict_ || !dict_->valid() || sl.M == 0) return false;
  uint32_t cur = 0;
  for (uint8_t kid : sl.kanaIds) {
    if (kid == 0 || (cur & kTrieLeafBit)) return false;
    uint32_t nxt = 0;
    if (!dict_->trieStep(cur, kid, nxt)) return false;
    cur = nxt;
  }
  outNode = cur;
  return true;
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

  // 3b. Nasal-n + vowel disambiguation: in Japanese romaji typing, typing "nn" before a vowel
  // (e.g. "konnichiha" -> "こんいちは", "annai" -> "あんあい", "minna" -> "みんあ") emits ん + vowel
  // when the user intended ん + な/に/ぬ/ね/の. Emit dictionary candidates for the corrected reading
  // with a mild penalty whenever ん is immediately followed by あ/い/う/え/お.
  if (dict_ && dict_->valid()) {
    auto nasalVowelToNRow = [](char32_t cp) -> char32_t {
      switch (cp) {
        case U'あ': return U'な';
        case U'い': return U'に';
        case U'う': return U'ぬ';
        case U'え': return U'ね';
        case U'お': return U'の';
        default: return 0;
      }
    };
    for (size_t np = 0; np + 1 < M; ++np) {
      if (sl.cps[np] != U'ん') continue;
      const char32_t nRow = nasalVowelToNRow(sl.cps[np + 1]);
      if (nRow == 0) continue;
      const uint8_t nRowId = charToKanaId(nRow);
      const size_t minStart = np > 6 ? np - 6 : 0;
      for (size_t s = minStart; s <= np; ++s) {
        uint32_t cur = 0;
        bool ok = true;
        std::string altRead;
        const size_t maxEnd = std::min<size_t>(M, s + 10);
        for (size_t e = s; e < maxEnd; ++e) {
          const char32_t cp = (e == np + 1) ? nRow : sl.cps[e];
          const uint8_t kid = (e == np + 1) ? nRowId : sl.kanaIds[e];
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
          appendUtf8(cp, altRead);
          if (e >= np + 1) {
            // Never override a span that already has an exact non-fallback dictionary entry
            // (protects real ん+vowel words like きんえん->禁煙, てんいん->店員, げんいん->原因!).
            bool hasExactSpan = false;
            for (const auto &ex : byStart[s]) {
              if (ex.end == e + 1 && !ex.isFallback) {
                hasExactSpan = true;
                break;
              }
            }
            if (hasExactSpan) continue;
            const auto posts = dict_->postingsFor(cur, singleScratch);
            const std::string_view origSpan = reading.substr(sl.charOff[s], sl.charOff[e + 1] - sl.charOff[s]);
            size_t added = 0;
            for (uint32_t eid : posts) {
              if (added >= 4) break;
              const JaEntry &ent = dict_->entry(eid);
              std::string surf = dict_->entrySurface(eid, altRead);
              if (surf.empty()) continue;
              if (store && (store->isSuppressed(altRead, surf) || store->isSuppressed(origSpan, surf))) continue;
              LatticeNode node;
              node.start = static_cast<uint16_t>(s);
              node.end = static_cast<uint16_t>(e + 1);
              node.entryId = eid;
              node.lid = ent.lid;
              node.rid = ent.rid;
              node.wordCost = ent.cost + 1600;
              node.surface = std::move(surf);
              addNode(s, e + 1, std::move(node));
              ++added;
            }
          }
        }
        (void)ok;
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
      const size_t maxLen = std::min<size_t>(M - i, 9);
      for (size_t len = 2; len <= maxLen; ++len) {
        // Skip typo expansion on spans that already have a strong exact dictionary entry
        // (protects valid 3+ kana words like はなじ->鼻血 from being rewritten to はなし->話).
        const int32_t strongLimit = len >= 3 ? 7800 : 5200;
        bool hasStrong = false;
        for (const auto &ex : byStart[i]) {
          if (ex.end == i + len && !ex.isFallback && ex.wordCost < strongLimit) {
            hasStrong = true;
            break;
          }
        }
        if (hasStrong) continue;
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
        // 4c. Accidental extra/doubled kana collapse (e.g., たあべる -> たべる, ありがっとう -> ありがとう)
        if (len >= 3) {
          std::vector<uint8_t> collapsed;
          collapsed.reserve(len - 1);
          for (size_t k = 0; k < len; ++k) {
            const bool isDupOrVowel =
                (k > 0 && alt[k] == alt[k - 1]) || sl.cps[i + k] == U'っ' ||
                sl.cps[i + k] == U'あ' || sl.cps[i + k] == U'い' || sl.cps[i + k] == U'う' ||
                sl.cps[i + k] == U'え' || sl.cps[i + k] == U'お';
            if (!isDupOrVowel) continue;
            collapsed.clear();
            for (size_t m = 0; m < len; ++m)
              if (m != k) collapsed.push_back(alt[m]);
            injectAltReading(i, i + len, collapsed, 2200);
          }
        }
        // 4d. Omitted common mora (ん, っ, ー, い, う) insertion (e.g., とうきょ -> とうきょう, にほご -> にほんご)
        if (len >= 2 && len <= 8) {
          static constexpr char32_t kOmitKana[] = {U'ん', U'っ', 0x30FC, U'い', U'う'};
          std::vector<uint8_t> expanded;
          expanded.reserve(len + 1);
          for (char32_t ins : kOmitKana) {
            const uint8_t insId = charToKanaId(ins);
            for (size_t k = 1; k <= len; ++k) {
              expanded.clear();
              for (size_t m = 0; m < k; ++m) expanded.push_back(alt[m]);
              expanded.push_back(insId);
              for (size_t m = k; m < len; ++m) expanded.push_back(alt[m]);
              injectAltReading(i, i + len, expanded, 2300);
            }
          }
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
      const bool wholeInputDigits = (i == 0 && j == M);
      std::string fw;
      fw.reserve(run.size() * 3);
      for (unsigned char ch : run) {
        if (ch >= '0' && ch <= '9') appendUtf8(0xFF10 + (ch - '0'), fw);
        else if (ch == '.') appendUtf8(0xFF0E, fw);
        else if (ch == ',') appendUtf8(0xFF0C, fw);
        else fw.push_back(static_cast<char>(ch));
      }
      LatticeNode fwNode;
      fwNode.start = static_cast<uint16_t>(i);
      fwNode.end = static_cast<uint16_t>(j);
      fwNode.lid = numPos_;
      fwNode.rid = numPos_;
      fwNode.wordCost = wholeInputDigits ? 3150 : 3250;
      fwNode.surface = std::move(fw);
      addNode(i, j, std::move(fwNode));

      LatticeNode node;
      node.start = static_cast<uint16_t>(i);
      node.end = static_cast<uint16_t>(j);
      node.lid = numPos_;
      node.rid = numPos_;
      node.wordCost = wholeInputDigits ? 3200 : 3150;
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

  // Sub-span Katakana OOV nodes for spans containing foreign loanword markers (ー, ゔ, or foreign small-kana
  // digraphs like てぃ/でぃ/ふぁ/ふぃ/ふぇ/ふぉ/うぃ/うぇ/うぉ/じぇ/ちぇ/しぇ/どぅ/ふゅ/でゅ/てゅ).
  // Native kanji words virtually never contain these sequences, so emitting sub-span katakana edges stops
  // mid-sentence OOV loanwords (e.g. スイスのチューリヒで, ディフュージョン) from fragmenting into nonsense kanji.
  auto isForeignKanaMarker = [&](size_t idx) -> bool {
    const char32_t cp = sl.cps[idx];
    if (cp == 0x30FC || cp == U'ゔ') return true;
    if (cp == U'ぁ' || cp == U'ぃ' || cp == U'ぇ' || cp == U'ぉ') return true;
    if ((cp == U'ゅ' || cp == U'ゃ' || cp == U'ょ') && idx > 0) {
      const char32_t prev = sl.cps[idx - 1];
      if (prev == U'ふ' || prev == U'て' || prev == U'で' || prev == U'ゔ' || prev == U'と' || prev == U'ど')
        return true;
    }
    return false;
  };
  auto isCommonParticleChar = [](char32_t cp) -> bool {
    return cp == U'は' || cp == U'が' || cp == U'の' || cp == U'を' || cp == U'に' || cp == U'で' ||
           cp == U'と' || cp == U'も' || cp == U'へ' || cp == U'や';
  };
  std::vector<uint32_t> hasForeignPrefix(M + 1, 0);
  for (size_t i = 0; i < M; ++i) {
    hasForeignPrefix[i + 1] = hasForeignPrefix[i] + (isForeignKanaMarker(i) ? 1u : 0u);
  }
  auto isTrailingParticleSpan = [&](size_t start, size_t end) -> bool {
    const size_t len = end - start;
    if (len < 3) return false;
    const char32_t last = sl.cps[end - 1];
    if (last == U'を') return true;
    // 2-char topic particle とは after a foreign/OOV stem (e.g. ウィキマニアとは).
    if (len >= 5 && sl.cps[end - 2] == U'と' && last == U'は') return true;
    // Topic particle は after a foreign-marked stem (e.g. レアアースは).
    if (len >= 4 && last == U'は' &&
        (hasForeignPrefix[end - 1] > hasForeignPrefix[start] || sl.cps[end - 2] == 0x30FC || sl.cps[end - 2] == U'ん')) {
      return true;
    }
    // Single-char particle right after ー or ん (e.g. ハンガリーの, スマートフォンで).
    // Keep ー+と at phrase end allowed for loanwords like スタート / パート when not in dict.
    if (isCommonParticleChar(last) && (sl.cps[end - 2] == 0x30FC || sl.cps[end - 2] == U'ん')) {
      if (!(end == M && last == U'と' && sl.cps[end - 2] == 0x30FC)) return true;
    }
    return false;
  };
  if (hasForeignPrefix[M] > 0) {
    for (size_t i = 0; i < M; ++i) {
      if (!isHiragana(sl.cps[i])) continue;
      // Skip starting on a small kana, prolongation mark, or standalone particle like を/は/の/が
      // when the next char starts a foreign span (prevents swallowing はシーグラス -> ハシーグラス).
      if (sl.cps[i] == 0x30FC || sl.cps[i] == U'ぁ' || sl.cps[i] == U'ぃ' || sl.cps[i] == U'ぅ' ||
          sl.cps[i] == U'ぇ' || sl.cps[i] == U'ぉ' || sl.cps[i] == U'ゃ' || sl.cps[i] == U'ゅ' ||
          sl.cps[i] == U'ょ' || sl.cps[i] == U'っ' || sl.cps[i] == U'を')
        continue;
      if (i > 0 && isCommonParticleChar(sl.cps[i]) && i + 1 < M && !isForeignKanaMarker(i + 1)) continue;
      const size_t maxEnd = std::min<size_t>(M, i + 9);
      for (size_t j = i + 2; j <= maxEnd; ++j) {
        if (!isHiragana(sl.cps[j - 1]) && sl.cps[j - 1] != 0x30FC) break;
        if (hasForeignPrefix[j] == hasForeignPrefix[i]) continue;
        // Never swallow a trailing particle (e.g. ハンガリーの, レアアースは, ウィキマニアとは, スマートフォンで).
        if (isTrailingParticleSpan(i, j)) continue;
        // Skip if a real non-fallback dictionary entry already covers this exact span.
        bool hasRealEntry = false;
        for (const auto &ex : byStart[i]) {
          if (ex.end == j && !ex.isFallback) {
            hasRealEntry = true;
            break;
          }
        }
        if (hasRealEntry) continue;
        const size_t len = j - i;
        const std::string_view span = reading.substr(sl.charOff[i], sl.charOff[j] - sl.charOff[i]);
        LatticeNode kataSub;
        kataSub.start = static_cast<uint16_t>(i);
        kataSub.end = static_cast<uint16_t>(j);
        kataSub.lid = nounPos_;
        kataSub.rid = nounPos_;
        const bool wholeOrBeforeParticle =
            (i == 0 && j == M) ||
            (i == 0 && j + 1 == M && isCommonParticleChar(sl.cps[M - 1])) ||
            (i == 0 && j + 2 == M && sl.cps[M - 2] == U'と' && sl.cps[M - 1] == U'は');
        kataSub.wordCost = wholeOrBeforeParticle ? (2100 + static_cast<int32_t>(len) * 1300)
                                                 : (3200 + static_cast<int32_t>(len) * 1850);
        kataSub.surface = hiraganaToKatakana(span);
        kataSub.isFallback = true;
        addNode(i, j, std::move(kataSub));
      }
    }
  }

  // Whole-span katakana & hiragana fallback for OOV loanwords / expressions
  if (M >= 2 && M <= 20) {
    bool allKana = true;
    for (char32_t cp : sl.cps) {
      if (!isHiragana(cp) && cp != 0x30FC) {
        allKana = false;
        break;
      }
    }
    if (allKana) {
      if (!isTrailingParticleSpan(0, M)) {
        LatticeNode kataNode;
        kataNode.start = 0;
        kataNode.end = static_cast<uint16_t>(M);
        kataNode.lid = nounPos_;
        kataNode.rid = nounPos_;
        // Calibrated so OOV loanwords (アネム, ガタラット, ニミッツ) beat multi-char nonsense kanji splits
        // while never overriding genuine dictionary words or multi-morpheme sentences.
        kataNode.wordCost = 2700 + static_cast<int32_t>(M) * 1850;
        kataNode.surface = hiraganaToKatakana(reading);
        kataNode.isFallback = true;
        addNode(0, M, std::move(kataNode));
      }

      LatticeNode hiraWhole;
      hiraWhole.start = 0;
      hiraWhole.end = static_cast<uint16_t>(M);
      hiraWhole.lid = nounPos_;
      hiraWhole.rid = nounPos_;
      hiraWhole.wordCost = 3600 + static_cast<int32_t>(M) * 2600;
      hiraWhole.surface = std::string(reading);
      hiraWhole.isFallback = true;
      addNode(0, M, std::move(hiraWhole));
    }
  }

  return byStart;
}

static bool endsWithKanji(std::string_view s) {
  if (s.size() < 3) return false;
  size_t i = s.size() - 1;
  while (i > 0 && (static_cast<unsigned char>(s[i]) & 0xC0) == 0x80) --i;
  const char32_t cp = nextCodepoint(s, i);
  return (cp >= 0x4E00 && cp <= 0x9FFF) || (cp >= 0x3400 && cp <= 0x4DBF);
}

static int32_t lookupBigramSpan(std::span<const BigrTarget> bigrs, uint32_t nextId) {
  if (bigrs.empty() || nextId == UINT32_MAX) return 0;
  size_t lo = 0, hi = bigrs.size();
  while (lo < hi) {
    const size_t mid = lo + (hi - lo) / 2;
    if (bigrs[mid].nextEntryId < nextId) lo = mid + 1;
    else hi = mid;
  }
  if (lo < bigrs.size() && bigrs[lo].nextEntryId == nextId) return bigrs[lo].costDelta;
  return 0;
}

JaLattice::NextBonusMap JaLattice::buildNextBonusMap(const JaStore *store, bool useHistory,
                                                     std::string_view prevSurface) const {
  NextBonusMap out;
  if (!useHistory || !store || prevSurface.empty()) return out;
  const auto nexts = store->lookupNext(prevSurface, 32);
  out.reserve(nexts.size());
  for (const auto &n : nexts) {
    if (n.surface.empty()) continue;
    const int32_t bonus = 900 + std::min<int32_t>(std::max<int32_t>(n.commits, 1), 8) * 150;
    auto &cur = out[n.surface];
    if (bonus > cur) cur = bonus;
  }
  return out;
}

int32_t JaLattice::startEdgeCost(uint16_t leftRid, uint32_t prevEntryId, const NextBonusMap *nextBonus, uint16_t lid,
                                 uint32_t entryId, std::string_view surface, bool includePrefixPenalty,
                                 bool capBoundary) const {
  int32_t cost = 0;
  if (dict_) {
    if (leftRid != 0) {
      const int32_t ctxConn = dict_->connCost(leftRid, lid);
      if (capBoundary) {
        const int32_t bosConn = dict_->connCost(0, lid) + (includePrefixPenalty ? dict_->prefixPenalty(lid) : 0);
        // Give grammatically compatible continuations (ctxConn < bosConn) full benefit while capping
        // cross-boundary POS penalties above BOS so an ambiguous trailing POS (or a fresh clause)
        // cannot shatter loanwords, proper nouns, or standalone words into nonsense fragments.
        constexpr int32_t kCrossBoundaryMaxPenalty = 800;
        cost = (ctxConn < kConnInvalidCost) ? std::min(ctxConn, bosConn + kCrossBoundaryMaxPenalty)
                                            : (bosConn + kCrossBoundaryMaxPenalty);
      } else {
        cost = ctxConn;
      }
    } else {
      cost = dict_->connCost(0, lid) + (includePrefixPenalty ? dict_->prefixPenalty(lid) : 0);
    }
    if (prevEntryId != UINT32_MAX && entryId != UINT32_MAX) {
      cost += dict_->bigramDelta(prevEntryId, entryId);
    }
  }
  if (nextBonus && !nextBonus->empty() && !surface.empty()) {
    if (const auto it = nextBonus->find(surface); it != nextBonus->end()) {
      cost -= it->second;
    }
  }
  return cost;
}

JaLattice::ViterbiPath JaLattice::runViterbi(const std::vector<std::vector<LatticeNode>> &byStart, size_t M,
                                             uint16_t leftRid, uint16_t rightLid, uint32_t prevEntryId,
                                             const NextBonusMap *nextBonus, bool capBoundary) const {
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
        best = node.wordCost + startEdgeCost(leftRid, prevEntryId, nextBonus, node.lid, node.entryId, node.surface,
                                             /*includePrefixPenalty=*/true, capBoundary);
      } else {
        const auto &inc = statesByEnd[pos];
        const bool isStandaloneProlong = (node.surface == "\xE3\x83\xBC");
        for (size_t pi = 0; pi < inc.size(); ++pi) {
          const State &ps = inc[pi];
          const LatticeNode &pnode = byStart[ps.startPos][ps.nodeIdx];
          int32_t trans = dict_ ? dict_->connCost(pnode.rid, node.lid) : 0;
          if (dict_ && pnode.entryId != UINT32_MAX && node.entryId != UINT32_MAX) {
            trans += dict_->bigramDelta(pnode.entryId, node.entryId);
          }
          if (isStandaloneProlong && endsWithKanji(pnode.surface)) trans += 4000;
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
                                                  std::string_view reading, uint32_t prevEntryId,
                                                  const NextBonusMap *nextBonus, bool capBoundary) const {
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
        const auto bigrs = (dict_ && node.entryId != UINT32_MAX) ? dict_->bigramsForEntry(node.entryId)
                                                                 : std::span<const BigrTarget>{};
        const bool prevKanji = endsWithKanji(node.surface);
        for (size_t nj = 0; nj < nexts.size(); ++nj) {
          const int32_t nh = hCost[node.end][nj];
          if (nh >= kInfCost) continue;
          const LatticeNode &n2 = nexts[nj];
          int32_t trans = dict_ ? dict_->connCost(node.rid, n2.lid) : 0;
          if (!bigrs.empty()) trans += lookupBigramSpan(bigrs, n2.entryId);
          if (prevKanji && n2.surface == "\xE3\x83\xBC") trans += 4000;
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
    const int32_t g = startEdgeCost(leftRid, prevEntryId, nextBonus, node.lid, node.entryId, node.surface,
                                    /*includePrefixPenalty=*/true, capBoundary) +
                      node.wordCost;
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
        cand.entryId = chain.back()->entryId;
        cand.lid = chain.front()->lid;
        cand.rid = chain.back()->rid;
        cand.learned = anyLearned && chain.size() == 1;
        cand.myWord = anyMyWord && chain.size() == 1;
        cand.singleWord = (chain.size() == 1);
        results.push_back(std::move(cand));
      }
      continue;
    }

    const size_t nxtPos = node.end;
    const auto &nexts = byStart[nxtPos];
    const auto bigrs = (dict_ && node.entryId != UINT32_MAX) ? dict_->bigramsForEntry(node.entryId)
                                                             : std::span<const BigrTarget>{};
    const bool prevKanji = endsWithKanji(node.surface);
    for (size_t nj = 0; nj < nexts.size(); ++nj) {
      if (hCost[nxtPos][nj] >= kInfCost) continue;
      const LatticeNode &n2 = nexts[nj];
      int32_t trans = dict_ ? dict_->connCost(node.rid, n2.lid) : 0;
      if (!bigrs.empty()) trans += lookupBigramSpan(bigrs, n2.entryId);
      if (prevKanji && n2.surface == "\xE3\x83\xBC") trans += 4000;
      const int32_t ng = cur.gCost + trans + n2.wordCost;
      const int32_t nf = ng + hCost[nxtPos][nj];
      if (nf < kInfCost) {
        pq.push(AStarItem{nf, ng, static_cast<uint16_t>(nxtPos), static_cast<uint16_t>(nj), curPoolIdx});
      }
    }
  }
  if (results.empty()) {
    // Guaranteed exact Viterbi 1-best fallback if A* pop budget exhausts on very long inputs.
    ViterbiPath best = runViterbi(byStart, M, leftRid, rightLid, prevEntryId, nextBonus, capBoundary);
    if (!best.nodes.empty()) {
      JaCandidate cand;
      for (const LatticeNode &n : best.nodes) cand.text += n.surface;
      cand.reading = std::string(reading);
      cand.cost = best.totalCost;
      cand.entryId = best.nodes.size() == 1 ? best.nodes[0].entryId : UINT32_MAX;
      cand.lid = best.nodes.front().lid;
      cand.rid = best.nodes.back().rid;
      cand.learned = best.nodes.size() == 1 && best.nodes[0].learned;
      cand.myWord = best.nodes.size() == 1 && best.nodes[0].myWord;
      cand.singleWord = (best.nodes.size() == 1);
      results.push_back(std::move(cand));
    }
  }
  return results;
}

std::vector<BunsetsuSegment> JaLattice::groupBunsetsu(const std::vector<LatticeNode> &path, const SpanSlice &sl,
                                                      std::string_view fullReading, size_t baseCharOffset) const {
  std::vector<BunsetsuSegment> segs;
  if (path.empty()) return segs;

  BunsetsuSegment cur;
  cur.startChar = baseCharOffset + path[0].start;
  cur.endChar = baseCharOffset + path[0].end;
  cur.surface = path[0].surface;
  cur.entryId = path[0].entryId;
  cur.lid = path[0].lid;
  cur.rid = path[0].rid;
  cur.cost = path[0].wordCost;
  size_t curLocalStart = path[0].start;
  size_t curLocalEnd = path[0].end;

  auto flushCur = [&]() {
    cur.reading = std::string(
        fullReading.substr(sl.charOff[curLocalStart], sl.charOff[curLocalEnd] - sl.charOff[curLocalStart]));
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
      cur.entryId = next.entryId;
      cur.lid = next.lid;
      cur.rid = next.rid;
      cur.cost = next.wordCost;
      curLocalStart = next.start;
      curLocalEnd = next.end;
    } else {
      cur.endChar = baseCharOffset + next.end;
      cur.surface += next.surface;
      cur.entryId = next.entryId;
      cur.rid = next.rid;
      cur.cost += next.wordCost;
      curLocalEnd = next.end;
    }
  }
  flushCur();
  return segs;
}

ConversionResult JaLattice::convert(std::string_view reading, const JaStore *store, bool useHistory,
                                    PrevContext prev) const {
  ConversionResult out;
  const SpanSlice sl = sliceReading(reading);
  if (sl.M == 0) return out;

  const NextBonusMap nextBonus = buildNextBonusMap(store, useHistory, prev.surface);
  auto byStart = buildLattice(reading, sl, store, useHistory, /*allowTypo=*/touch_);
  ViterbiPath best = runViterbi(byStart, sl.M, prev.rid, 0, prev.entryId, &nextBonus);

  // Pass 2 typo recovery on PC when Pass 1 used an OOV/fallback node, fragmented into short scraps, or looks suspect.
  const bool hasFallback = std::any_of(best.nodes.begin(), best.nodes.end(),
                                       [](const LatticeNode &n) { return n.isFallback; });
  const bool fragmented = sl.M >= 3 && best.nodes.size() * 2 >= sl.M && best.totalCost > static_cast<int32_t>(sl.M) * 1400 + 1200;
  if (!touch_ && sl.M >= 2 && sl.M <= 18 &&
      (hasFallback || fragmented || best.totalCost > static_cast<int32_t>(sl.M) * 1750 + 1500)) {
    auto typoLattice = buildLattice(reading, sl, store, useHistory, /*allowTypo=*/true);
    ViterbiPath alt = runViterbi(typoLattice, sl.M, prev.rid, 0, prev.entryId, &nextBonus);
    // Require a meaningful margin before overriding a clean non-fallback dictionary path
    // (protects valid inputs like はなじでてるよ -> 鼻血出てるよ from typo rewrites like 話出てるよ).
    const int32_t margin = hasFallback ? 0 : 2200;
    if (alt.totalCost + margin < best.totalCost) {
      best = std::move(alt);
    }
  }

  out.totalCost = best.totalCost;
  out.hasFallback = std::any_of(best.nodes.begin(), best.nodes.end(),
                                [](const LatticeNode &n) { return n.isFallback; });
  out.learned = best.nodes.size() == 1 && best.nodes[0].learned;
  out.myWord = best.nodes.size() == 1 && best.nodes[0].myWord;
  out.segments = groupBunsetsu(best.nodes, sl, reading, 0);
  return out;
}

std::vector<ConversionResult> JaLattice::convertNBest(std::string_view reading, const JaStore *store, bool useHistory,
                                                      int kBest, bool katakanaMode, PrevContext prev) const {
  std::vector<ConversionResult> results;
  if (kBest <= 0) return results;
  const SpanSlice sl = sliceReading(reading);
  if (sl.M == 0) return results;

  const size_t M = sl.M;
  const NextBonusMap nextBonus = buildNextBonusMap(store, useHistory, prev.surface);
  auto computeBackward = [&](const std::vector<std::vector<LatticeNode>> &lat) {
    std::vector<std::vector<int32_t>> hc(M);
    for (size_t pos = 0; pos < M; ++pos) hc[pos].assign(lat[pos].size(), kInfCost);
    for (size_t pos = M; pos-- > 0;) {
      for (size_t ni = 0; ni < lat[pos].size(); ++ni) {
        const LatticeNode &node = lat[pos][ni];
        if (node.end == M) {
          const int32_t conn = dict_ ? dict_->connCost(node.rid, 0) : 0;
          const int32_t suff = dict_ ? dict_->suffixPenalty(node.rid) : 0;
          hc[pos][ni] = conn + suff;
        } else {
          int32_t bestH = kInfCost;
          const auto &nexts = lat[node.end];
          const auto bigrs = (dict_ && node.entryId != UINT32_MAX) ? dict_->bigramsForEntry(node.entryId)
                                                                   : std::span<const BigrTarget>{};
          const bool prevKanji = endsWithKanji(node.surface);
          for (size_t nj = 0; nj < nexts.size(); ++nj) {
            const int32_t nh = hc[node.end][nj];
            if (nh >= kInfCost) continue;
            const LatticeNode &n2 = nexts[nj];
            int32_t trans = dict_ ? dict_->connCost(node.rid, n2.lid) : 0;
            if (!bigrs.empty()) trans += lookupBigramSpan(bigrs, n2.entryId);
            if (prevKanji && n2.surface == "\xE3\x83\xBC") trans += 4000;
            const int32_t cand = trans + n2.wordCost + nh;
            if (cand < bestH) bestH = cand;
          }
          hc[pos][ni] = bestH;
        }
      }
    }
    return hc;
  };

  auto extractBestStats = [&](const std::vector<std::vector<LatticeNode>> &lat,
                              const std::vector<std::vector<int32_t>> &hc, int32_t &bestCost, size_t &nodeCount,
                              bool &anyFallback, std::vector<LatticeNode> *outChain = nullptr) {
    bestCost = kInfCost;
    nodeCount = 0;
    anyFallback = false;
    if (outChain) outChain->clear();
    size_t curPos = 0;
    int32_t curNi = -1;
    for (size_t ni = 0; ni < lat[0].size(); ++ni) {
      if (hc[0][ni] >= kInfCost) continue;
      const LatticeNode &node = lat[0][ni];
      const int32_t startCost =
          startEdgeCost(prev.rid, prev.entryId, &nextBonus, node.lid, node.entryId, node.surface);
      const int32_t total = startCost + node.wordCost + hc[0][ni];
      if (total < bestCost) {
        bestCost = total;
        curNi = static_cast<int32_t>(ni);
      }
    }
    while (curNi >= 0) {
      const LatticeNode &node = lat[curPos][static_cast<size_t>(curNi)];
      if (outChain) outChain->push_back(node);
      ++nodeCount;
      anyFallback |= node.isFallback;
      if (node.end == M) break;
      const size_t nxtPos = node.end;
      const auto &nexts = lat[nxtPos];
      const auto bigrs = (dict_ && node.entryId != UINT32_MAX) ? dict_->bigramsForEntry(node.entryId)
                                                               : std::span<const BigrTarget>{};
      const bool prevKanji = endsWithKanji(node.surface);
      int32_t bestNxt = kInfCost;
      int32_t nxtNi = -1;
      for (size_t nj = 0; nj < nexts.size(); ++nj) {
        const int32_t nh = hc[nxtPos][nj];
        if (nh >= kInfCost) continue;
        const LatticeNode &n2 = nexts[nj];
        int32_t trans = dict_ ? dict_->connCost(node.rid, n2.lid) : 0;
        if (!bigrs.empty()) trans += lookupBigramSpan(bigrs, n2.entryId);
        if (prevKanji && n2.surface == "\xE3\x83\xBC") trans += 4000;
        const int32_t cand = trans + n2.wordCost + nh;
        if (cand < bestNxt) {
          bestNxt = cand;
          nxtNi = static_cast<int32_t>(nj);
        }
      }
      curPos = nxtPos;
      curNi = nxtNi;
    }
  };

  auto byStart = buildLattice(reading, sl, store, useHistory, /*allowTypo=*/touch_);
  auto hCost = computeBackward(byStart);
  if (!touch_ && M >= 2 && M <= 18) {
    int32_t bestCost = kInfCost;
    size_t bestNodes = 0;
    bool hasFallback = false;
    extractBestStats(byStart, hCost, bestCost, bestNodes, hasFallback);
    const bool fragmented = M >= 3 && bestNodes * 2 >= M && bestCost > static_cast<int32_t>(M) * 1400 + 1200;
    if (hasFallback || fragmented || bestCost > static_cast<int32_t>(M) * 1750 + 1500) {
      auto typoLattice = buildLattice(reading, sl, store, useHistory, /*allowTypo=*/true);
      auto typoH = computeBackward(typoLattice);
      int32_t altCost = kInfCost;
      size_t altNodes = 0;
      bool altFb = false;
      extractBestStats(typoLattice, typoH, altCost, altNodes, altFb);
      const int32_t margin = hasFallback ? 0 : 2200;
      if (altCost + margin < bestCost) {
        byStart = std::move(typoLattice);
        hCost = std::move(typoH);
      }
    }
  }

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
    const int32_t g =
        startEdgeCost(prev.rid, prev.entryId, &nextBonus, node.lid, node.entryId, node.surface) + node.wordCost;
    pq.push(AStarItem{g + hCost[0][ni], g, 0, static_cast<uint16_t>(ni), -1});
  }

  std::unordered_set<std::string> seen;
  const int maxPops = std::clamp<int>(static_cast<int>(M) * 2 + kBest * 32, 200, 1200);
  int pops = 0;
  while (!pq.empty() && static_cast<int>(results.size()) < kBest && pops < maxPops) {
    const AStarItem cur = pq.top();
    pq.pop();
    ++pops;

    const int32_t curPoolIdx = static_cast<int32_t>(pool.size());
    pool.push_back(cur);

    const LatticeNode &node = byStart[cur.pos][cur.nodeIdx];
    if (node.end == M) {
      std::vector<LatticeNode> chain;
      for (int32_t p = curPoolIdx; p >= 0; p = pool[static_cast<size_t>(p)].parentItem) {
        const auto &it = pool[static_cast<size_t>(p)];
        chain.push_back(byStart[it.pos][it.nodeIdx]);
      }
      std::reverse(chain.begin(), chain.end());
      std::string text;
      bool anyFallback = false;
      for (const LatticeNode &n : chain) {
        text += n.surface;
        anyFallback |= n.isFallback;
      }
      if (seen.insert(text).second) {
        ConversionResult cr;
        cr.totalCost = cur.fCost;
        cr.hasFallback = anyFallback;
        cr.learned = chain.size() == 1 && chain[0].learned;
        cr.myWord = chain.size() == 1 && chain[0].myWord;
        cr.segments = groupBunsetsu(chain, sl, reading, 0);
        results.push_back(std::move(cr));
      }
      continue;
    }

    const size_t nxtPos = node.end;
    const auto &nexts = byStart[nxtPos];
    const auto bigrs = (dict_ && node.entryId != UINT32_MAX) ? dict_->bigramsForEntry(node.entryId)
                                                             : std::span<const BigrTarget>{};
    const bool prevKanji = endsWithKanji(node.surface);
    for (size_t nj = 0; nj < nexts.size(); ++nj) {
      if (hCost[nxtPos][nj] >= kInfCost) continue;
      const LatticeNode &n2 = nexts[nj];
      int32_t trans = dict_ ? dict_->connCost(node.rid, n2.lid) : 0;
      if (!bigrs.empty()) trans += lookupBigramSpan(bigrs, n2.entryId);
      if (prevKanji && n2.surface == "\xE3\x83\xBC") trans += 4000;
      const int32_t ng = cur.gCost + trans + n2.wordCost;
      const int32_t nf = ng + hCost[nxtPos][nj];
      if (nf < kInfCost) {
        pq.push(AStarItem{nf, ng, static_cast<uint16_t>(nxtPos), static_cast<uint16_t>(nj), curPoolIdx});
      }
    }
  }
  if (results.empty()) {
    // Guaranteed exact Viterbi 1-best fallback if A* pop budget exhausts on very long (400+ char) inputs.
    int32_t bestCost = kInfCost;
    size_t bestNodes = 0;
    bool anyFallback = false;
    std::vector<LatticeNode> bestChain;
    extractBestStats(byStart, hCost, bestCost, bestNodes, anyFallback, &bestChain);
    if (!bestChain.empty()) {
      ConversionResult cr;
      cr.totalCost = bestCost;
      cr.hasFallback = anyFallback;
      cr.learned = bestChain.size() == 1 && bestChain[0].learned;
      cr.myWord = bestChain.size() == 1 && bestChain[0].myWord;
      cr.segments = groupBunsetsu(bestChain, sl, reading, 0);
      results.push_back(std::move(cr));
    }
  }
  if (katakanaMode && hasKanaText(reading)) {
    const std::string exactKata = hiraganaToKatakana(reading);
    const int32_t costCap = exactKataCostCap();

    auto joinedSurface = [](const ConversionResult &cr) {
      std::string s;
      for (const auto &seg : cr.segments) s += seg.surface;
      return s;
    };

    std::vector<ConversionResult> kataResults;
    std::vector<ConversionResult> otherResults;
    std::unordered_set<std::string> seenKata;
    bool hasExactKata = false;
    for (auto &cr : results) {
      const std::string full = joinedSurface(cr);
      if (full == exactKata || isKatakanaText(full)) {
        if (full == exactKata) {
          hasExactKata = true;
          if (cr.totalCost > costCap) cr.totalCost = costCap;
          cr.hasFallback = false;
        }
        if (seenKata.insert(full).second) kataResults.push_back(std::move(cr));
      } else {
        otherResults.push_back(std::move(cr));
      }
    }

    if (store) {
      const auto umatches = store->lookupExact(reading);
      for (const auto &m : umatches) {
        if (!useHistory && m.learned && !m.myWord) continue;
        if (!m.myWord && !m.learned) continue;
        if (m.surface != exactKata && !isKatakanaText(m.surface)) continue;
        if (!seenKata.insert(m.surface).second) continue;
        const UserPosInfo up = (dict_ && dict_->valid()) ? dict_->lookupUserPos(m.posType) : UserPosInfo{};
        BunsetsuSegment seg;
        seg.startChar = 0;
        seg.endChar = sl.M;
        seg.reading = std::string(reading);
        seg.surface = m.surface;
        seg.lid = up.lid;
        seg.rid = up.rid;
        seg.cost = m.myWord ? std::min<int32_t>(up.cost, 1600) : std::max<int32_t>(800, up.cost - 1400);
        ConversionResult cr;
        cr.totalCost = seg.cost + ((dict_ && dict_->valid())
                                       ? (dict_->connCost(0, up.lid) + dict_->connCost(up.rid, 0))
                                       : 0);
        cr.learned = m.learned;
        cr.myWord = m.myWord;
        cr.segments.push_back(std::move(seg));
        if (m.surface == exactKata) hasExactKata = true;
        kataResults.push_back(std::move(cr));
      }
    }

    if (!hasExactKata) {
      uint32_t exactEid = UINT32_MAX;
      uint16_t exactLid = nounPos_;
      uint16_t exactRid = nounPos_;
      int32_t exactWordCost = kExactKataMaxWordCost;
      int32_t exactTotalCost = costCap;
      uint32_t cur = 0;
      if (walkTrie(sl, cur)) {
        uint32_t scratch = 0;
        for (uint32_t eid : dict_->postingsFor(cur, scratch)) {
          const JaEntry &e = dict_->entry(eid);
          if (e.cost > 6800) break;
          const std::string surf = dict_->entrySurface(eid, reading);
          if (surf != exactKata) continue;
          if (store && store->isSuppressed(reading, surf)) continue;
          const int32_t tc = e.cost + dict_->connCost(0, e.lid) + dict_->connCost(e.rid, 0);
          if (tc < exactTotalCost || exactEid == UINT32_MAX) {
            exactEid = eid;
            exactLid = e.lid;
            exactRid = e.rid;
            exactWordCost = e.cost;
            exactTotalCost = std::min(tc, costCap);
          }
        }
      }
      BunsetsuSegment seg;
      seg.startChar = 0;
      seg.endChar = sl.M;
      seg.reading = std::string(reading);
      seg.surface = exactKata;
      seg.entryId = exactEid;
      seg.lid = exactLid;
      seg.rid = exactRid;
      seg.cost = exactWordCost;
      ConversionResult cr;
      cr.totalCost = exactTotalCost;
      cr.hasFallback = false;
      cr.segments.push_back(std::move(seg));
      kataResults.push_back(std::move(cr));
    }

    std::stable_sort(kataResults.begin(), kataResults.end(),
                     [&](const ConversionResult &a, const ConversionResult &b) {
                       const bool aPinned = a.myWord || a.learned;
                       const bool bPinned = b.myWord || b.learned;
                       if (aPinned != bPinned) return aPinned;
                       const bool aExact = (joinedSurface(a) == exactKata);
                       const bool bExact = (joinedSurface(b) == exactKata);
                       if (aExact != bExact) return aExact;
                       return a.totalCost < b.totalCost;
                     });
    // Ensure non-learned same-reading katakana variants (e.g. ヰタ for いた) stay strictly higher cost
    // than exactKata so downstream LM scoring preserves exactKata's lattice prior.
    int32_t exactResultCost = costCap;
    for (const auto &cr : kataResults) {
      if (joinedSurface(cr) == exactKata) {
        exactResultCost = std::min(exactResultCost, cr.totalCost);
      }
    }
    for (auto &cr : kataResults) {
      if (!cr.myWord && !cr.learned && joinedSurface(cr) != exactKata && cr.totalCost <= exactResultCost) {
        cr.totalCost = exactResultCost + 1;
      }
    }

    results.clear();
    results.reserve(static_cast<size_t>(kBest));
    for (auto &cr : kataResults) {
      if (static_cast<int>(results.size()) >= kBest) break;
      results.push_back(std::move(cr));
    }
    for (auto &cr : otherResults) {
      if (static_cast<int>(results.size()) >= kBest) break;
      results.push_back(std::move(cr));
    }
  }
  return results;
}

bool JaLattice::resizeSegment(std::vector<BunsetsuSegment> &segments, size_t focusIdx, int deltaChars,
                              std::string_view fullReading, const JaStore *store, bool useHistory,
                              bool katakanaMode) const {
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

  BunsetsuSegment resized;
  resized.startChar = segStart;
  resized.endChar = newEnd;
  resized.reading = std::string(segRead);
  if (katakanaMode && hasKanaText(segRead)) {
    resized.surface = hiraganaToKatakana(segRead);
    resized.lid = nounPos_;
    resized.rid = nounPos_;
  } else {
    const SpanSlice segSl = sliceReading(segRead);
    const auto segLat = buildLattice(segRead, segSl, store, useHistory, false);
    const ViterbiPath segPath = runViterbi(segLat, segSl.M, prevRid, 0, UINT32_MAX, nullptr, /*capBoundary=*/false);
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
  }

  // Keep prefix segments before focusIdx, insert resized, then re-segment tail [newEnd, totalM)
  segments.resize(focusIdx);
  segments.push_back(std::move(resized));

  if (newEnd < totalM) {
    const std::string_view tailRead = fullReading.substr(fullSl.charOff[newEnd]);
    if (katakanaMode && hasKanaText(tailRead)) {
      BunsetsuSegment tailSeg;
      tailSeg.startChar = newEnd;
      tailSeg.endChar = totalM;
      tailSeg.reading = std::string(tailRead);
      tailSeg.surface = hiraganaToKatakana(tailRead);
      tailSeg.lid = nounPos_;
      tailSeg.rid = nounPos_;
      segments.push_back(std::move(tailSeg));
    } else {
      const SpanSlice tailSl = sliceReading(tailRead);
      const auto tailLat = buildLattice(tailRead, tailSl, store, useHistory, false);
      const ViterbiPath tailPath =
          runViterbi(tailLat, tailSl.M, segments.back().rid, 0, UINT32_MAX, nullptr, /*capBoundary=*/false);
      auto tailSegs = groupBunsetsu(tailPath.nodes, tailSl, tailRead, newEnd);
      for (auto &ts : tailSegs) segments.push_back(std::move(ts));
    }
  }
  return true;
}

std::vector<JaCandidate> JaLattice::segmentCandidates(std::string_view segReading, std::string_view segRaw,
                                                      uint16_t prevRid, uint16_t nextLid, const JaStore *store,
                                                      bool useHistory, int maxCandidates, bool katakanaMode,
                                                      uint32_t prevEntryId, std::string_view prevSurface,
                                                      bool capBoundary) const {
  std::vector<JaCandidate> out;
  if (segReading.empty()) return out;
  std::unordered_set<std::string> seen;

  auto pushUnique = [&](JaCandidate c) {
    if (c.text.empty()) return;
    if (static_cast<int>(out.size()) >= maxCandidates) return;
    if (seen.insert(c.text).second) out.push_back(std::move(c));
  };

  const bool kataActive = katakanaMode && hasKanaText(segReading);
  const std::string exactKata = kataActive ? RomajiBuffer::toFullKatakana(segReading) : std::string{};
  std::vector<JaCandidate> nonKataUser;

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
      if (kataActive && c.text != exactKata && !isKatakanaText(c.text)) {
        nonKataUser.push_back(std::move(c));
      } else {
        pushUnique(std::move(c));
      }
    }
  }

  // 2. Lattice A* N-best conditioned on (prevRid, nextLid) and preceding bigram/transition context
  const SpanSlice sl = sliceReading(segReading);
  const NextBonusMap nextBonus = buildNextBonusMap(store, useHistory, prevSurface);
  const auto lat = buildLattice(segReading, sl, store, useHistory, touch_);
  auto nbest = runAStarNBest(lat, sl.M, prevRid, nextLid, std::min(maxCandidates, 24), segReading, prevEntryId,
                             &nextBonus, capBoundary);
  if (kataActive) {
    // Prioritize exact full-width katakana, then any other katakana lattice candidates, before non-katakana forms.
    bool emittedExact = false;
    for (auto &c : nbest) {
      if (c.text == exactKata) {
        pushUnique(std::move(c));
        emittedExact = true;
        break;
      }
    }
    if (!emittedExact) {
      JaCandidate fk;
      fk.text = exactKata;
      fk.reading = std::string(segReading);
      fk.lid = nounPos_;
      fk.rid = nounPos_;
      pushUnique(std::move(fk));
    }
    for (auto &c : nbest) {
      if (!c.text.empty() && isKatakanaText(c.text)) pushUnique(std::move(c));
    }
    for (auto &c : nonKataUser) pushUnique(std::move(c));
    for (auto &c : nbest) {
      if (!c.text.empty()) pushUnique(std::move(c));
    }
  } else if (!touch_ && nbest.size() > 1) {
    // On PC Conversion, keep 1-best conversion at #0, then emit single-word non-kana dictionary words
    // before multi-piece splits and pure-kana echoes (which Step 3 emits deterministically right after),
    // preserving cost/context ordering within each tier (#848).
    const std::string hiraEcho = RomajiBuffer::toHiragana(segReading);
    const std::string kataEcho = RomajiBuffer::toFullKatakana(segReading);
    auto isKanaEcho = [&](std::string_view t) { return t == hiraEcho || t == kataEcho; };
    pushUnique(std::move(nbest[0]));
    for (size_t i = 1; i < nbest.size(); ++i) {
      if (nbest[i].singleWord && !isKanaEcho(nbest[i].text)) pushUnique(std::move(nbest[i]));
    }
    for (size_t i = 1; i < nbest.size(); ++i) {
      if (!nbest[i].text.empty() && !isKanaEcho(nbest[i].text)) pushUnique(std::move(nbest[i]));
    }
    for (size_t i = 1; i < nbest.size(); ++i) {
      if (!nbest[i].text.empty()) pushUnique(std::move(nbest[i]));
    }
  } else {
    for (auto &c : nbest) pushUnique(std::move(c));
  }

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
                                                int maxCandidates, uint16_t leftRid, uint16_t rightLid,
                                                uint32_t prevEntryId, std::string_view prevSurface) const {
  const SpanSlice sl = sliceReading(reading);
  if (sl.M == 0) return {};
  const NextBonusMap nextBonus = buildNextBonusMap(store, useHistory, prevSurface);
  auto lat = buildLattice(reading, sl, store, useHistory, /*allowTypo=*/false);
  auto res = runAStarNBest(lat, sl.M, leftRid, rightLid, maxCandidates, reading, prevEntryId, &nextBonus);
  if (sl.M >= 2 && sl.M <= 18 &&
      (res.empty() || res[0].cost > static_cast<int32_t>(sl.M) * 1750 + 1500)) {
    auto typoLat = buildLattice(reading, sl, store, useHistory, true);
    auto alt = runAStarNBest(typoLat, sl.M, leftRid, rightLid, maxCandidates, reading, prevEntryId, &nextBonus);
    if (!alt.empty() && (res.empty() || alt[0].cost < res[0].cost)) return alt;
  }
  return res;
}

std::vector<JaCandidate> JaLattice::predict(std::string_view reading, std::string_view rawAscii, const JaStore *store,
                                            bool useHistory, int maxCandidates, bool katakanaMode,
                                            PrevContext prev) const {
  std::vector<JaCandidate> out;
  if (reading.empty() || maxCandidates <= 0) return out;
  std::unordered_set<std::string> seen;

  auto pushUnique = [&](JaCandidate c) {
    if (c.text.empty() || static_cast<int>(out.size()) >= maxCandidates) return;
    if (seen.insert(c.text).second) out.push_back(std::move(c));
  };

  const bool kataActive = katakanaMode && hasKanaText(reading);
  const std::string exactKata = kataActive ? hiraganaToKatakana(reading) : std::string{};
  const int32_t costCap = kataActive ? exactKataCostCap() : 0;

  // 1. User history & My words (exact + prefix completions)
  std::vector<JaCandidate> nonKataUser;
  if (store) {
    const auto umatches = store->lookupPrefix(reading, static_cast<size_t>(maxCandidates), kataActive);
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
      if (kataActive && c.text != exactKata && !isKatakanaText(c.text)) {
        nonKataUser.push_back(std::move(c));
      } else {
        if (kataActive && !seen.contains(exactKata) && !out.empty() &&
            static_cast<int>(out.size()) + 1 >= maxCandidates && c.text != exactKata) {
          continue;
        }
        pushUnique(std::move(c));
      }
    }
  }

  // 2. Collect exact conversions and TRIE prefix completions into a unified cost-ranked pool
  // so common prefix completions (e.g. にほ -> 日本語) naturally outrank rare exact homophones (2歩).
  const SpanSlice sl = sliceReading(reading);
  const NextBonusMap nextBonus = buildNextBonusMap(store, useHistory, prev.surface);
  std::vector<JaCandidate> pool;
  std::vector<JaCandidate> kataPool;
  bool hasExactKataInPool = false;
  const int exactCount = touch_ ? std::min(maxCandidates, 6) : std::min(maxCandidates, 4);
  if (sl.M > 0) {
    auto nbest = decodeNBest(reading, store, useHistory, exactCount, prev.rid, 0, prev.entryId, prev.surface);
    for (auto &c : nbest) {
      if (kataActive && (c.text == exactKata || isKatakanaText(c.text))) {
        if (c.text == exactKata) {
          hasExactKataInPool = true;
          if (c.cost > costCap) c.cost = costCap;
        }
        kataPool.push_back(std::move(c));
      } else {
        pool.push_back(std::move(c));
      }
    }
  }

  // 3. Dictionary TRIE exact katakana lookup & prefix completions (BFS up to +8 kana deeper, capped at 1500 nodes)
  uint32_t cur = 0;
  if (walkTrie(sl, cur)) {
    if (kataActive) {
      uint32_t scratch = 0;
      const auto posts = dict_->postingsFor(cur, scratch);
      for (uint32_t eid : posts) {
        const JaEntry &e = dict_->entry(eid);
        if (e.cost > 6800) break;
        std::string surf = dict_->entrySurface(eid, reading);
        if (surf.empty()) continue;
        if (store && store->isSuppressed(reading, surf)) continue;
        if (surf != exactKata && !isKatakanaText(surf)) continue;
        JaCandidate c;
        c.cost = e.cost +
                 startEdgeCost(prev.rid, prev.entryId, &nextBonus, e.lid, eid, surf, /*includePrefixPenalty=*/false) +
                 dict_->connCost(e.rid, 0);
        c.text = std::move(surf);
        c.reading = std::string(reading);
        if (c.text == exactKata) {
          hasExactKataInPool = true;
          if (c.cost > costCap) c.cost = costCap;
        }
        c.entryId = eid;
        c.lid = e.lid;
        c.rid = e.rid;
        kataPool.push_back(std::move(c));
      }
    }

    if (sl.M >= 2 && sl.M <= 12 && !(cur & kTrieLeafBit)) {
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
          size_t takenKata = 0;
          size_t takenOther = 0;
          for (uint32_t eid : posts) {
            if (kataActive ? (takenKata >= 2 && takenOther >= 2) : (takenOther >= 2)) break;
            const JaEntry &e = dict_->entry(eid);
            if (e.cost > 6800) break;  // postings are sorted ascending by cost
            std::string surf = dict_->entrySurface(eid, bn.readUtf8);
            if (surf.empty()) continue;
            if (store && store->isSuppressed(bn.readUtf8, surf)) continue;
            const bool isKata = kataActive && isKatakanaText(surf);
            if (kataActive) {
              if (isKata) {
                if (takenKata >= 2) continue;
                ++takenKata;
              } else {
                if (takenOther >= 2) continue;
                ++takenOther;
              }
            } else {
              ++takenOther;
            }
            JaCandidate c;
            // Calibrate onto the same start+word+EOS scale as exact N-best, balancing exact words vs completions.
            c.cost = e.cost +
                     startEdgeCost(prev.rid, prev.entryId, &nextBonus, e.lid, eid, surf,
                                   /*includePrefixPenalty=*/false) +
                     dict_->connCost(e.rid, 0) + bn.depth * 240 + 950;
            c.text = std::move(surf);
            c.reading = bn.readUtf8;
            c.entryId = eid;
            c.lid = e.lid;
            c.rid = e.rid;
            if (isKata) kataPool.push_back(std::move(c));
            else pool.push_back(std::move(c));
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

  if (kataActive) {
    if (!hasExactKataInPool) {
      JaCandidate exactCand;
      exactCand.text = exactKata;
      exactCand.reading = std::string(reading);
      exactCand.cost = costCap;
      exactCand.lid = nounPos_;
      exactCand.rid = nounPos_;
      kataPool.push_back(std::move(exactCand));
    }
    int32_t exactKataCost = costCap;
    for (const auto &c : kataPool) {
      if (c.text == exactKata && c.cost < exactKataCost) exactKataCost = c.cost;
    }
    // Tier 0: genuine longer katakana completions beating exactKata;
    // Tier 1: exact katakana of the typed letters;
    // Tier 2: same-reading katakana variants (e.g. ヰタ for いた) and higher-cost completions.
    auto kataTier = [&](const JaCandidate &c) -> int {
      if (c.reading.size() > reading.size() && c.cost < exactKataCost) return 0;
      if (c.text == exactKata) return 1;
      return 2;
    };
    std::stable_sort(kataPool.begin(), kataPool.end(), [&](const JaCandidate &a, const JaCandidate &b) {
      const int ta = kataTier(a);
      const int tb = kataTier(b);
      if (ta != tb) return ta < tb;
      if (a.cost != b.cost) return a.cost < b.cost;
      return a.reading.size() < b.reading.size();
    });
    for (auto &c : kataPool) {
      if (c.text != exactKata && c.reading.size() <= reading.size() && c.cost <= exactKataCost) {
        c.cost = exactKataCost + 1;
      }
    }
    for (auto &c : kataPool) {
      // Reserve the final slot for exactKata if somehow crowded out by maxCandidates completions.
      if (!seen.contains(exactKata) && !out.empty() && static_cast<int>(out.size()) + 1 >= maxCandidates &&
          c.text != exactKata) {
        continue;
      }
      pushUnique(std::move(c));
    }
    for (auto &c : nonKataUser) pushUnique(std::move(c));
  }

  // 4. Collect up to 3 exact-reading symbols/brackets/emoji.
  std::vector<JaCandidate> symCands;
  if (dict_ && dict_->valid()) {
    const auto syms = dict_->lookupSymbols(reading);
    for (const auto &s : syms) {
      if (symCands.size() >= 3) break;
      JaCandidate c;
      c.text = std::string(s.value);
      c.reading = std::string(reading);
      c.description = std::string(s.desc);
      c.cursorOffset = s.cursorOffset;
      c.lid = nounPos_;
      c.rid = nounPos_;
      symCands.push_back(std::move(c));
    }
  }

  if (!touch_ && !kataActive) {
    // On PC Composition/Prediction, preserve exact-reading conversions that beat completions at the head
    // (so exact 1-best words like 私, 東京, 日本, 日本語, 今日, 学生 stay #0), then group the top-cost
    // remaining pool + symbols in strictly descending character length (e.g. 4-char -> 3-char -> 2-char -> 1-char),
    // ordered by cost within each length tier, with pure-kana/ASCII fallbacks at the tail (#848).
    const std::string hiraEcho(reading);
    const std::string kataEcho = hiraganaToKatakana(reading);
    auto isKanaEcho = [&](std::string_view t) { return t == hiraEcho || t == kataEcho; };

    std::vector<JaCandidate> exactPool;
    std::vector<JaCandidate> compPool;
    for (auto &c : pool) {
      if (c.reading.size() > reading.size()) compPool.push_back(std::move(c));
      else exactPool.push_back(std::move(c));
    }
    auto byCost = [](const JaCandidate &a, const JaCandidate &b) { return a.cost < b.cost; };
    std::stable_sort(exactPool.begin(), exactPool.end(), byCost);
    std::stable_sort(compPool.begin(), compPool.end(), byCost);

    const int32_t bestCompCost = compPool.empty() ? kInfCost : compPool[0].cost;
    const int32_t bestExactCost = exactPool.empty() ? kInfCost : exactPool[0].cost;
    const int32_t bestAnchorCost = std::min(bestCompCost, bestExactCost);

    size_t exactStart = 0;
    if (!exactPool.empty() && exactPool[0].cost <= bestCompCost) {
      pushUnique(std::move(exactPool[0]));
      exactStart = 1;
      for (; exactStart < exactPool.size() && exactPool[exactStart].cost <= bestCompCost; ++exactStart) {
        if (isKanaEcho(exactPool[exactStart].text)) continue;
        pushUnique(std::move(exactPool[exactStart]));
      }
    }

    struct RankedCand {
      JaCandidate cand;
      size_t cpLen = 0;
      bool isSym = false;
    };
    std::vector<JaCandidate> remRaw;
    remRaw.reserve(compPool.size() + exactPool.size());
    constexpr int32_t kMaxPcCompCostGap = 5500;
    for (auto &c : compPool) {
      if (bestAnchorCost < kInfCost && c.cost > bestAnchorCost + kMaxPcCompCostGap) continue;
      remRaw.push_back(std::move(c));
    }
    for (size_t i = exactStart; i < exactPool.size(); ++i) {
      if (exactPool[i].text.empty() || isKanaEcho(exactPool[i].text)) continue;
      remRaw.push_back(std::move(exactPool[i]));
    }
    std::stable_sort(remRaw.begin(), remRaw.end(), byCost);

    // Budget top-cost candidates before length grouping so weak tail completions cannot crowd out common words
    // or symbols, while deduplicating against already-emitted head items.
    const size_t remSlots = static_cast<size_t>(std::max(0, maxCandidates - static_cast<int>(out.size())));
    std::vector<JaCandidate> uniqueSyms;
    std::unordered_set<std::string> symSeen = seen;
    for (auto &sc : symCands) {
      if (!sc.text.empty() && symSeen.insert(sc.text).second) uniqueSyms.push_back(std::move(sc));
    }
    const size_t symReserve = std::min(uniqueSyms.size(), remSlots);
    const size_t wordCap = remSlots > symReserve ? (remSlots - symReserve) : 0;

    std::vector<RankedCand> remRanked;
    remRanked.reserve(remSlots);
    std::unordered_set<std::string> remSeen = seen;
    for (auto &c : remRaw) {
      if (remRanked.size() >= wordCap) break;
      if (c.text.empty() || !remSeen.insert(c.text).second) continue;
      const size_t len = utf8CharCount(c.text);
      remRanked.push_back({std::move(c), len, false});
    }
    for (auto &sc : uniqueSyms) {
      if (remRanked.size() >= remSlots) break;
      if (sc.text.empty() || !remSeen.insert(sc.text).second) continue;
      const size_t len = utf8CharCount(sc.text);
      remRanked.push_back({std::move(sc), len, true});
    }
    // If symbols overlapped with words, backfill any leftover slots from remRaw.
    for (auto &c : remRaw) {
      if (remRanked.size() >= remSlots) break;
      if (c.text.empty() || !remSeen.insert(c.text).second) continue;
      const size_t len = utf8CharCount(c.text);
      remRanked.push_back({std::move(c), len, false});
    }

    std::stable_sort(remRanked.begin(), remRanked.end(), [](const RankedCand &a, const RankedCand &b) {
      if (a.cpLen != b.cpLen) return a.cpLen > b.cpLen;
      if (a.isSym != b.isSym) return !a.isSym;
      return a.cand.cost < b.cand.cost;
    });
    for (auto &rc : remRanked) pushUnique(std::move(rc.cand));
  } else {
    std::sort(pool.begin(), pool.end(), [](const JaCandidate &a, const JaCandidate &b) { return a.cost < b.cost; });

    size_t poolEmitted = 0;
    for (auto &c : pool) {
      if (poolEmitted == 4 && !symCands.empty()) {
        for (auto &sc : symCands) pushUnique(std::move(sc));
        symCands.clear();
      }
      pushUnique(std::move(c));
      ++poolEmitted;
    }
    for (auto &sc : symCands) pushUnique(std::move(sc));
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
                                              int maxCandidates, uint32_t prevEntryId) const {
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

  // 2. Corpus word bigrams from ja.dict BIGR section (O(log N), < 1 us!)
  if (dict_ && dict_->valid() && prevEntryId != UINT32_MAX) {
    const auto bigrs = dict_->bigramsForEntry(prevEntryId);
    if (!bigrs.empty()) {
      struct ScoredBigr {
        int32_t delta;
        uint32_t nextId;
      };
      std::vector<ScoredBigr> sb;
      sb.reserve(bigrs.size());
      for (const auto &bt : bigrs) {
        if (bt.nextEntryId >= dict_->entryCount()) continue;
        const JaEntry &ne = dict_->entry(bt.nextEntryId);
        // Only entries with explicit UTF-8 surface in STRP (kanji/mixed content words; SUFX supplies particles).
        if (ne.surfOff & (kSurfEqReading | kSurfEqKatakana)) continue;
        sb.push_back({bt.costDelta, bt.nextEntryId});
      }
      std::sort(sb.begin(), sb.end(), [](const ScoredBigr &a, const ScoredBigr &b) { return a.delta < b.delta; });
      const size_t take = std::min<size_t>(sb.size(), 6);
      for (size_t i = 0; i < take && static_cast<int>(out.size()) < maxCandidates; ++i) {
        const uint32_t nid = sb[i].nextId;
        const JaEntry &ne = dict_->entry(nid);
        std::string surf = dict_->entrySurface(nid, "");
        if (surf.empty()) continue;
        JaCandidate c;
        c.text = std::move(surf);
        c.cost = sb[i].delta;
        c.entryId = nid;
        c.lid = ne.lid;
        c.rid = ne.rid;
        pushUnique(std::move(c));
      }
    }
  }

  // 3. Compatible suffixes / particles from SUFX scored with connection matrix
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
