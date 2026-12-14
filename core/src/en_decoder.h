// SebType core: native C++20 English spatial autocorrect, completion, and T9 decoder. Apache-2.0, SebType.
#pragma once

#include "en_dict.h"
#include "en_store.h"

#include <sebtype/engine.h>

#include <cstdint>
#include <functional>
#include <string>
#include <string_view>
#include <vector>

namespace sebtype::en {

inline constexpr int kMaxResults = 18;
inline constexpr int kScoreScale = 1000000;
inline constexpr int kWhitelistScore = 2000000000;

enum class CandidateKind : uint8_t {
  Word = 0,       // normal dictionary / learned / completion word
  Shortcut = 1,   // non-whitelist shortcut (e.g. personal dictionary shortcut; never autocorrects)
  Whitelist = 2,  // whitelist shortcut (e.g. i -> I, dont -> don't, alot -> a lot)
};

struct DecoderWord {
  std::string word;
  int score = 0;
  CandidateKind kind = CandidateKind::Word;
  bool appropriateForAutocorrect = true;
};

struct T9Step {
  char digit = 0;        // '2'..'9' for T9 tap, or 0 for explicit apostrophe
  char32_t literal = 0;  // non-zero when explicitly entered (long-press letter, multi-tap, or apostrophe)
  bool upper = false;    // Shift / auto-caps active on this tap
};

struct T9Candidate {
  std::string word;
  int prob = 0;
  bool exact = true;
  bool fromUser = false;
  bool fromMain = false;
  bool shortcut = false;
};

// Precomputed keyboard layout geometry for fast touch-to-key distance and proximity lookup.
class ProximityMap {
 public:
  ProximityMap() { std::fill(std::begin(letterIdx_), std::end(letterIdx_), -1); }
  void setLayout(const Layout &layout);
  std::pair<int, int> keyCenter(char32_t code) const;

  struct TapInfo {
    char primaryBase = 0;        // 'a'..'z' or 0
    char32_t primaryCode = 0;    // raw typed codepoint
    uint32_t proxMask = 0;       // bit i set if ('a' + i) is proximate to this tap
    float dist[26]{};            // 2D Gaussian squared key-cell distance from tap to each key center 'a'..'z'
    bool hasSpaceProx = false;
    float distSpace = 4.0f;
  };

  std::vector<TapInfo> buildTaps(const std::vector<char32_t> &typed, const std::vector<int> &xs,
                                 const std::vector<int> &ys) const;

 private:
  struct KeyGeom {
    char32_t code = 0;
    int x = 0, y = 0, w = 0, h = 0;
    float cx = 0.0f, cy = 0.0f;  // geometric key center
  };

  std::vector<KeyGeom> keys_;
  int letterIdx_[26]{};  // index into keys_ for 'a'..'z', or -1
  int spaceIdx_ = -1;
  float keyW_ = 108.0f;
  float keyH_ = 160.0f;
};

// Damerau-Levenshtein edit distance over base-lowercase code points.
int damerauLevenshtein(std::u32string_view a, std::u32string_view b);

// Normalized decoder score (compatible with sebtype_lm::decide() and non-LM autocorrect threshold).
float normalizedScore(std::u32string_view typed, std::string_view word, int score);

// T9 helpers shared with english.cpp.
char t9Digit(char32_t c);
const char *t9Letters(char digit);
bool t9StepMatches(const T9Step &step, char32_t cp);
size_t t9StepCount(std::string_view s);

// Optional frequency callback: given (word, trieFreq), returns context-adjusted frequency (0..255).
using FreqCallback = std::function<uint8_t(std::string_view, uint8_t)>;

// Optional lightweight context-boost callback: given a candidate word, returns a bounded boost in [0, 1]
// applied strictly to prior rarity so contextual completions and typo candidates rise into the top-6 LM pool
// without reducing spatial edit cost, destabilizing autocorrect thresholds, or breaking exact-word preservation.
using ContextBoostCallback = std::function<float(std::string_view)>;

// Runs spatial touch-proximity autocorrect, completion, multi-word split, and shortcut search over EnDict or MemoryTrie.
std::vector<DecoderWord> suggestEnDict(const EnDict &dict, const ProximityMap &prox,
                                       const std::vector<char32_t> &typed, const std::vector<int> &xs,
                                       const std::vector<int> &ys, int maxResults = kMaxResults,
                                       const ContextBoostCallback &contextBoost = nullptr);

std::vector<DecoderWord> suggestMemoryTrie(const MemoryTrie &trie, const ProximityMap &prox,
                                           const std::vector<char32_t> &typed, const std::vector<int> &xs,
                                           const std::vector<int> &ys, const FreqCallback &freqCb = nullptr,
                                           int maxResults = kMaxResults);

// Runs 9-key (T9) exact match, omitted-apostrophe contraction, shortcut, and prefix completion search.
std::vector<T9Candidate> t9SuggestEnDict(const EnDict &dict, const std::vector<T9Step> &steps,
                                         std::string *bestPrefixOut);

std::vector<T9Candidate> t9SuggestMemoryTrie(const MemoryTrie &trie, const std::vector<T9Step> &steps,
                                             const FreqCallback &freqCb, std::string *bestPrefixOut);

}  // namespace sebtype::en
