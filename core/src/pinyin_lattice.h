// SebType core: Chinese Pinyin parser, fuzzy/typo matcher, word lattice, and Viterbi+A* decoder. Apache-2.0, SebType.
#pragma once

#include "pinyin_dict.h"
#include "pinyin_store.h"

#include <array>
#include <cstdint>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

namespace sebtype::pinyin {

struct DecodedCandidate {
  std::string text;            // simplified UTF-8 text
  std::string comment;         // optional comment
  std::string preedit;         // spaced pinyin for the covered span (e.g. "ni hao")
  std::string canonicalCode;   // canonical space-separated syllables for learning/deletion
  size_t rawEnd = 0;           // byte offset in active input covered by this candidate
  float score = 0.0f;
  bool learned = false;        // from UserStore learned or My words (#510 pin)
  bool sentence = false;       // pieced together from >1 lattice arcs (#503)
  bool exactFull = false;      // every syllable was exact full pinyin
  bool hasSlip = false;        // used Pass 2 typo/slip edit
  bool hasPassthrough = false; // fell back to raw ASCII passthrough
  bool hasSingleCharBackoff = false; // used a backed-off 1-char -> 1-char transition
  uint32_t backedOffTailCharId = UINT32_MAX; // final 1-char wordId if preceded by a backoff transition
  uint32_t singlePrevTailWordId = UINT32_MAX; // final 2+-char wordId if preceded by a 1-char word
  uint8_t firstWordBytes = 0;  // UTF-8 byte length of leading lattice arc's text
  uint8_t lastWordBytes = 0;   // UTF-8 byte length of trailing lattice arc's text
  uint8_t firstWordSyls = 0;   // syllable count of leading lattice arc
};

// A 9-key syllable or prefix locked via the syllable-prefix sidebar (#739).
struct LockedSyllable {
  size_t rawStart = 0;   // byte offset in active input (or rawInput_ in PinyinEngine)
  size_t rawEnd = 0;     // byte offset excluding trailing '\''
  size_t nextPos = 0;    // byte offset including any immediately following '\''
  uint16_t sylId = 0;    // canonical SyllableId (>0 for complete syllable, 0 for partial/single-letter prefix)
  uint8_t initId = 0;    // initial ID (1..26)
  std::string text;      // canonical syllable or partial prefix text (e.g. "ni", "hao", "h", "sh", "zho")
  bool isPrefix = false; // true for partial-syllable / single-letter prefix lock (continues with following digits)
};

// One entry in the 9-key syllable-prefix disambiguation sidebar (#739).
struct NineKeySidebarEntry {
  std::string text;
  size_t rawStart = 0;
  size_t rawEnd = 0;
  size_t nextPos = 0;
  uint16_t sylId = 0;
  uint8_t initId = 0;
  bool isPrefix = false;
};

struct NineKeyDecodeResult {
  std::vector<DecodedCandidate> candidates;
  std::vector<NineKeySidebarEntry> sidebar;
};

class PinyinLattice {
 public:
  void init(const PinyinDict *dict, bool touch);
  void setTouch(bool touch);
  void setFuzzyMask(uint16_t mask);
  uint16_t fuzzyMask() const { return fuzzyMask_; }

  // Full synchronous decode for active raw input (after any locked partial picks).
  // Returns full-span candidates followed by split-aligned prefix candidates, plus English/CN-EN and optional emoji.
  // When prevWordId != UINT32_MAX, seeds pos=0 with zh.dict preceding-word bigrams.
  std::vector<DecodedCandidate> decode(std::string_view activeInput, const UserStore *store, int maxCandidates,
                                       bool includeEmoji, uint32_t prevWordId = UINT32_MAX) const;

  // Typo/slip corrections (Pass 2 forced, requiring >= 1 edit) for Engine::corrections() (#478).
  std::vector<DecodedCandidate> decodeCorrections(std::string_view activeInput, int maxCandidates) const;

  // 9-key (T9 / 九宫格) lattice decode + ranked syllable-prefix sidebar for the unlocked digit span (#739).
  NineKeyDecodeResult decodeNineKey(std::string_view activeInput, const std::vector<LockedSyllable> &lockedSyls,
                                    const UserStore *store, int maxCandidates, bool includeEmoji,
                                    uint32_t prevWordId = UINT32_MAX) const;

 private:
  struct FuzzyTarget {
    uint16_t sylId;
    float cost;
  };
  struct SlipTarget {
    uint16_t sylId;
    float cost;
  };

  struct SylArc {
    uint16_t start = 0;
    uint16_t end = 0;       // end byte before any following '\''
    uint16_t nextPos = 0;   // byte index after skipping any immediately following '\''
    uint16_t sylId = 0;     // exact or fuzzy/slip syllable id (0 for PartialLast / Initial)
    uint16_t loSyl = 1;     // for PartialLast
    uint16_t hiSyl = 0;     // for PartialLast
    uint8_t initId = 0;     // for Initial arcs (1..26)
    float cost = 0.0f;
    uint8_t kind = 0;       // 0=Exact, 1=Fuzzy, 2=PartialLast, 3=Initial, 4=Slip
    uint8_t edits = 0;      // 0 or 1
    bool locked = false;    // 9-key: locked via syllable sidebar
  };

  struct WordArc {
    uint16_t start = 0;
    uint16_t end = 0;       // byte offset excluding trailing '\''
    uint16_t nextPos = 0;   // byte offset including trailing '\''
    uint32_t wordId = UINT32_MAX;
    std::string text;
    std::string preedit;
    std::string canonicalCode;
    float unigram = -15.0f;
    float extraCost = 0.0f;
    float userBonus = 0.0f;
    uint8_t sylCount = 1;
    uint8_t edits = 0;
    bool isWord = false;
    bool learned = false;
    bool exactFull = false;
    bool hasPassthrough = false;
    bool endsWithSep = false;      // 9-key: join following WordArc with '\'' instead of ' '
    uint16_t unlockedSylId = 0;    // 9-key: syllable id starting at unlockedStart (if covered)
    uint16_t unlockedEnd = 0;      // 9-key: byte end of that syllable
    uint16_t unlockedNextPos = 0;  // 9-key: nextPos after that syllable
    bool myWord = false;           // 9-key: UserStore My word flag for cross-reading ranking
    int32_t userCommits = 0;       // 9-key: UserStore commit count for cross-reading ranking
    int64_t userLastTime = 0;      // 9-key: UserStore recency timestamp for cross-reading ranking
    int32_t userWeight = 0;        // 9-key: UserStore My word weight for cross-reading ranking
    bool isLatin = false;          // curated LATN kind=1 full-span arc (#804)
  };

  struct NineKeyPartialPrefix {
    std::string text;
    uint16_t loSyl = 1;
    uint16_t hiSyl = 0;
    float bestUni = -15.0f;
  };

  void buildKeyboardModel();
  void buildSlipMap();
  void buildFuzzyMap();
  void buildNineKeyMap();
  void buildNineKeyFuzzyMap();

  std::vector<std::vector<SylArc>> parseSyllables(std::string_view input, bool allowSlips) const;
  std::vector<std::vector<WordArc>> buildWordLattice(std::string_view input,
                                                     const std::vector<std::vector<SylArc>> &sylDag,
                                                     const UserStore *store, bool allowSlips,
                                                     uint8_t maxWordEdits = 2, bool correctionsOnly = false,
                                                     uint32_t prevWordId = UINT32_MAX) const;
  std::vector<std::vector<SylArc>> parseNineKeySyllables(std::string_view input,
                                                         const std::vector<LockedSyllable> &lockedSyls) const;
  std::vector<std::vector<WordArc>> buildNineKeyWordLattice(std::string_view input,
                                                            const std::vector<std::vector<SylArc>> &sylDag,
                                                            const std::vector<LockedSyllable> &lockedSyls,
                                                            const UserStore *store, size_t unlockedStart) const;
  std::vector<NineKeySidebarEntry> computeNineKeySidebar(std::string_view input,
                                                         const std::vector<std::vector<SylArc>> &sylDag,
                                                         const std::vector<std::vector<WordArc>> &lattice,
                                                         const std::vector<LockedSyllable> &lockedSyls,
                                                         size_t unlockedStart,
                                                         std::string_view topLeadingToken) const;
  std::vector<DecodedCandidate> runViterbiNBest(std::string_view input,
                                                const std::vector<std::vector<WordArc>> &arcs, int kBest,
                                                int maxEdits, bool requireEdit,
                                                uint32_t prevWordId = UINT32_MAX) const;
  float contextBigramBonus(uint32_t prevWordId, uint32_t wordId, float unigram) const;
  static bool isSuspect(const DecodedCandidate &top, std::string_view input);
  bool isCommonExactSingleSyllable(const std::vector<std::vector<SylArc>> &dag, size_t start0, size_t n) const;

  const PinyinDict *dict_ = nullptr;
  bool touch_ = false;
  uint16_t fuzzyMask_ = 0;

  // Keyboard spatial model (Palin 2019 phone / Dhakal 2018 PC)
  std::array<std::array<float, 26>, 26> subCost_{};
  std::array<std::vector<uint8_t>, 26> nearKeys_{};
  float cOmit_ = 4.4f, cInsert_ = 5.5f, cSwap_ = 6.0f;

  // Startup precomputed omission/doubling/transposition slip map
  std::unordered_map<std::string, std::vector<SlipTarget>> slipMap_;

  // Runtime fuzzy expansion table mapping typed fuzzy spelling (including non-canonical spellings like "tin" -> "ting")
  // to canonical SyllableId targets.
  std::unordered_map<std::string, std::vector<FuzzyTarget>> fuzzyStringMap_;
  bool fuzzyBuilt_ = false;

  // Precomputed 9-key (T9) syllable & prefix indices (built once in init; zero overhead for 26-key).
  std::vector<float> sylBestUnigram_;
  std::vector<bool> sylTrieExists_;
  std::vector<std::string> sylDigits_;
  std::array<float, 27> initBestUnigram_{};
  std::unordered_map<std::string, std::vector<uint16_t>> nineKeyExactMap_;
  std::unordered_map<std::string, std::vector<uint16_t>> nineKeyPrefixMap_;
  std::unordered_map<std::string, std::vector<NineKeyPartialPrefix>> nineKeyPartialPrefixMap_;
  std::unordered_map<std::string, std::vector<FuzzyTarget>> nineKeyFuzzyMap_;
};

}  // namespace sebtype::pinyin
