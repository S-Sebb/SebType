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
};

class PinyinLattice {
 public:
  void init(const PinyinDict *dict, bool touch);
  void setTouch(bool touch);
  void setFuzzyMask(uint16_t mask);
  uint16_t fuzzyMask() const { return fuzzyMask_; }

  // Full synchronous decode for active raw input (after any locked partial picks).
  // Returns full-span candidates followed by split-aligned prefix candidates, plus English/CN-EN and optional emoji.
  std::vector<DecodedCandidate> decode(std::string_view activeInput, const UserStore *store, int maxCandidates,
                                       bool includeEmoji) const;

  // Typo/slip corrections (Pass 2 forced, requiring >= 1 edit) for Engine::corrections() (#478).
  std::vector<DecodedCandidate> decodeCorrections(std::string_view activeInput, int maxCandidates) const;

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
  };

  void buildKeyboardModel();
  void buildSlipMap();
  void buildFuzzyMap();

  std::vector<std::vector<SylArc>> parseSyllables(std::string_view input, bool allowSlips) const;
  std::vector<std::vector<WordArc>> buildWordLattice(std::string_view input,
                                                     const std::vector<std::vector<SylArc>> &sylDag,
                                                     const UserStore *store, bool allowSlips,
                                                     uint8_t maxWordEdits = 2, bool correctionsOnly = false) const;
  std::vector<DecodedCandidate> runViterbiNBest(std::string_view input,
                                                const std::vector<std::vector<WordArc>> &arcs, int kBest,
                                                int maxEdits, bool requireEdit) const;
  static bool isSuspect(const DecodedCandidate &top, std::string_view input);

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
};

}  // namespace sebtype::pinyin
