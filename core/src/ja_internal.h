// SebType core: internal bridge between KanaKanjiEngine (japanese.cpp) and withJapaneseModel (japanese_model.cpp).
// Pure C++20 STL, zero external deps. Apache-2.0, SebType.
#pragma once

#include "ja_lattice.h"

#include <cstdint>
#include <string>
#include <vector>

namespace sebtype::ja {

struct RankedConversion {
  std::string text;
  std::vector<BunsetsuSegment> segments;
  int32_t totalCost = 0;
  bool learned = false;
  bool myWord = false;
  bool hasFallback = false;
};

// Implemented by JapaneseEngine (japanese.cpp) so withJapaneseModel (japanese_model.cpp) can rescore
// full-sentence PC conversions while preserving exact bunsetsu segment boundaries, inspect romaji/conversion
// state, and record LM-generated candidate commits cleanly in JaStore. Mock engines that do not implement
// ModelBridge fall back to standard Engine virtual methods.
class ModelBridge {
 public:
  virtual ~ModelBridge() = default;

  virtual bool isTouch() const = 0;
  virtual bool inConversion() const = 0;
  virtual bool inPrediction() const = 0;
  virtual bool isNoHistory() const = 0;
  virtual bool isForcedModeTransform() const = 0;
  virtual bool hasPendingRomaji() const = 0;
  virtual std::string pendingRomaji() const = 0;

  // Canonical hiragana + optional trailing pending ASCII romaji (exact format of ja_lm <T> input).
  virtual std::string lmTypedInput() const = 0;
  // Finalized hiragana reading (trailing 'n' treated as 'ん', for lattice & learning).
  virtual std::string fullReading() const = 0;
  virtual std::string rawAscii() const = 0;
  virtual std::string lastCommittedSurface() const = 0;

  // Top-K full-sentence conversion paths WITH bunsetsu segments (PC conversion rescoring).
  virtual std::vector<RankedConversion> nBestConversions(int k) const = 0;

  // Touch/Composition base candidate costs alongside candidate texts (for confidence gating & scoring).
  virtual std::vector<JaCandidate> currentBaseList(int max) const = 0;

  // Replaces current PC Conversion segments with an LM-chosen lattice conversion (preserving exact bunsetsu
  // boundaries) and optionally promotes LM-ranked first-segment alternatives right after index 0.
  virtual void applyConversionResult(std::vector<BunsetsuSegment> segments,
                                     std::vector<std::string> firstSegBoost) = 0;

  // Replaces current PC Conversion with a single-segment LM-generated surface (e.g., typo fix not in lattice).
  virtual void applyGeneratedConversion(std::string surface, std::vector<std::string> firstSegBoost) = 0;

  // Commits an LM-only candidate in Touch/Composition mode, recording learning/undo/next-words cleanly.
  virtual void commitLmCandidate(const std::string &reading, const std::string &surface, bool recordLearn) = 0;
};

}  // namespace sebtype::ja
