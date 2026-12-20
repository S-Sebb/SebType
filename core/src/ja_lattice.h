// SebType core: Japanese kana-to-kanji lattice, POS Viterbi + A* N-best, bunsetsu segmenter, predictor, and typo recovery. Apache-2.0, SebType.
#pragma once

#include "ja_dict.h"
#include "ja_store.h"

#include <cstddef>
#include <cstdint>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

namespace sebtype::ja {

// Preceding committed word context seeded at lattice pos=0 (defaults to BOS with no bigrams/transitions).
struct PrevContext {
  uint16_t rid = 0;               // 0 = BOS
  uint32_t entryId = UINT32_MAX;  // UINT32_MAX = none
  std::string_view surface;       // preceding committed surface for JaStore::lookupNext()
};

struct JaCandidate {
  std::string text;
  std::string reading;      // hiragana reading for learning
  std::string description;  // optional annotation (e.g. "記号", "顔文字", "絵文字", "異体字")
  int32_t cost = 0;
  uint32_t entryId = UINT32_MAX;
  uint16_t lid = 0;
  uint16_t rid = 0;
  int8_t cursorOffset = 0;  // -1 for bracket pairs on mobile
  bool learned = false;
  bool myWord = false;
  bool fromHistory = false;
  bool singleWord = false;
};

struct BunsetsuSegment {
  size_t startChar = 0;
  size_t endChar = 0;
  std::string reading;
  std::string raw;
  std::string surface;
  uint32_t entryId = UINT32_MAX;
  uint16_t lid = 0;
  uint16_t rid = 0;
  int32_t cost = 0;
  int selectedIndex = 0;
  std::vector<JaCandidate> candidates;
  bool candidatesBuilt = false;
};

struct ConversionResult {
  std::vector<BunsetsuSegment> segments;
  int32_t totalCost = 0;
  bool learned = false;
  bool myWord = false;
  bool hasFallback = false;
};

class JaLattice {
 public:
  void init(const JaDict *dict, bool touch);
  void setTouch(bool touch) { touch_ = touch; }

  // Full-sentence conversion into bunsetsu segments (with Pass 2 typo recovery if Pass 1 is low-confidence).
  ConversionResult convert(std::string_view reading, const JaStore *store, bool useHistory = true,
                           PrevContext prev = {}) const;

  // Top-K full-sentence conversion paths WITH exact bunsetsu segmentation (used by withJapaneseModel PC rescoring).
  std::vector<ConversionResult> convertNBest(std::string_view reading, const JaStore *store, bool useHistory = true,
                                             int kBest = 6, bool katakanaMode = false, PrevContext prev = {}) const;

  // Resizes segments[focusIdx] by deltaChars (-1 shrink, +1 expand), re-decoding the focused segment and tail.
  bool resizeSegment(std::vector<BunsetsuSegment> &segments, size_t focusIdx, int deltaChars,
                     std::string_view fullReading, const JaStore *store, bool useHistory = true,
                     bool katakanaMode = false) const;

  // Populates full candidate list for a single segment (lattice N-best + history + mode transforms + single kanji + symbols).
  std::vector<JaCandidate> segmentCandidates(std::string_view segReading, std::string_view segRaw, uint16_t prevRid,
                                             uint16_t nextLid, const JaStore *store, bool useHistory,
                                             int maxCandidates = 40, bool katakanaMode = false,
                                             uint32_t prevEntryId = UINT32_MAX, std::string_view prevSurface = {},
                                             bool capBoundary = false) const;

  // Full-sentence N-best paths (used by touch mixed conversion & Stage 2c/3 ja_lm rescoring).
  std::vector<JaCandidate> decodeNBest(std::string_view reading, const JaStore *store, bool useHistory,
                                       int maxCandidates = 10, uint16_t leftRid = 0, uint16_t rightLid = 0,
                                       uint32_t prevEntryId = UINT32_MAX, std::string_view prevSurface = {}) const;

  // Live suggestion / prefix completion (Composition state on PC & mixed conversion on touch).
  std::vector<JaCandidate> predict(std::string_view reading, std::string_view rawAscii, const JaStore *store,
                                   bool useHistory, int maxCandidates = 12, bool katakanaMode = false,
                                   PrevContext prev = {}) const;

  // Zero-query next-word suggestions after committing prevSurface (mobile touch mode).
  std::vector<JaCandidate> nextWords(std::string_view prevSurface, uint16_t prevRid, const JaStore *store,
                                     int maxCandidates = 10, uint32_t prevEntryId = UINT32_MAX) const;

 private:
  struct LatticeNode {
    uint16_t start = 0;
    uint16_t end = 0;
    uint32_t entryId = UINT32_MAX;
    uint16_t lid = 1;
    uint16_t rid = 1;
    int32_t wordCost = 6000;
    std::string surface;
    bool learned = false;
    bool myWord = false;
    bool isFallback = false;
  };

  struct SpanSlice {
    std::vector<size_t> charOff;
    std::vector<uint8_t> kanaIds;
    std::vector<char32_t> cps;
    size_t M = 0;
  };

  static SpanSlice sliceReading(std::string_view reading);
  std::vector<std::vector<LatticeNode>> buildLattice(std::string_view reading, const SpanSlice &sl,
                                                     const JaStore *store, bool useHistory, bool allowTypo) const;

  struct StringViewHash {
    using is_transparent = void;
    size_t operator()(std::string_view sv) const noexcept { return std::hash<std::string_view>{}(sv); }
  };
  struct StringViewEq {
    using is_transparent = void;
    bool operator()(std::string_view a, std::string_view b) const noexcept { return a == b; }
  };
  using NextBonusMap = std::unordered_map<std::string, int32_t, StringViewHash, StringViewEq>;

  NextBonusMap buildNextBonusMap(const JaStore *store, bool useHistory, std::string_view prevSurface) const;
  int32_t startEdgeCost(uint16_t leftRid, uint32_t prevEntryId, const NextBonusMap *nextBonus, uint16_t lid,
                        uint32_t entryId, std::string_view surface, bool includePrefixPenalty = true,
                        bool capBoundary = true) const;

  struct ViterbiPath {
    std::vector<LatticeNode> nodes;
    int32_t totalCost = 1000000000;
  };
  ViterbiPath runViterbi(const std::vector<std::vector<LatticeNode>> &byStart, size_t M, uint16_t leftRid,
                         uint16_t rightLid, uint32_t prevEntryId = UINT32_MAX,
                         const NextBonusMap *nextBonus = nullptr, bool capBoundary = true) const;
  std::vector<JaCandidate> runAStarNBest(const std::vector<std::vector<LatticeNode>> &byStart, size_t M,
                                         uint16_t leftRid, uint16_t rightLid, int kBest, std::string_view reading,
                                         uint32_t prevEntryId = UINT32_MAX, const NextBonusMap *nextBonus = nullptr,
                                         bool capBoundary = true) const;
  std::vector<BunsetsuSegment> groupBunsetsu(const std::vector<LatticeNode> &path, const SpanSlice &sl,
                                             std::string_view fullReading, size_t baseCharOffset) const;
  int32_t exactKataCostCap() const;
  bool walkTrie(const SpanSlice &sl, uint32_t &outNode) const;

  const JaDict *dict_ = nullptr;
  bool touch_ = false;
  uint16_t nounPos_ = 1;
  uint16_t numPos_ = 1;
  uint16_t alphaPos_ = 1;
};

}  // namespace sebtype::ja
