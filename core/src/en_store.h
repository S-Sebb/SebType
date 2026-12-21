// SebType core: English user history store, personal dictionary, and legacy ver4 migrator. Apache-2.0, SebType.
#pragma once

#include "en_dict.h"

#include <sebtype/engine.h>

#include <cstdint>
#include <map>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

namespace sebtype::en {

// Up to two previous words before the cursor (nearest first), or beginning-of-sentence.
struct NgramContext {
  std::string prev[2];
  int count = 0;
  bool bos = false;  // true when immediately at beginning of sentence (prev[0] is empty)
};

// Lightweight prediction result (for fallback next-word prediction before the neural LM loads).
struct PredictedWord {
  std::string word;
  int score = 0;
};

// SebType's own English user-history store (userDir/en_history.tsv), with forgetting-curve decay,
// bigram/trigram context boosting, atomic saves, and one-time legacy ver4 history migration.
class EnHistoryStore {
 public:
  static constexpr std::string_view kHeader = "# SebType en_history 1\n";
  static constexpr size_t kMaxWords = 10000;
  static constexpr size_t kMaxNgrams = 20000;
  static constexpr int kAutoValidateCount = 3;  // unknown typed word becomes valid after 3 uses

  struct LegacyWord {
    std::string word;
    int32_t count = 1;
    bool valid = false;
  };

  bool open(const std::string &userDir);
  bool save();
  void forget();

  void learn(const NgramContext &ctx, const std::string &word, bool knownOrPicked, int64_t nowSec,
             bool supersedePlainCase = false);
  void removeWord(const std::string &word);

  bool has(std::string_view word) const { return trie_.has(word); }
  const MemoryTrie &trie() const { return trie_; }

  // Returns true when ngrams_ contains at least one recorded transition for ctx.
  bool hasContext(const NgramContext &ctx) const;

  // Returns context-adjusted frequency (0..255) for a candidate word in this history store.
  uint8_t contextFreq(const NgramContext &ctx, std::string_view word, uint8_t baseFreq, int64_t nowSec) const;

  // Next-word predictions for ctx (sorted best-first).
  std::vector<PredictedWord> predict(const NgramContext &ctx, size_t maxResults, int64_t nowSec) const;

  // Extracts validated words from a legacy ver4 dictionary directory (.header + .body files).
  // Returns false if the directory's binary files are unreadable or malformed.
  static bool extractLegacyVer4Words(const std::string &dictDir, std::vector<LegacyWord> &out);

 private:
  struct WordEntry {
    int32_t count = 0;
    int64_t lastTime = 0;
    bool valid = false;
  };
  struct NgramEntry {
    int32_t count = 0;
    int64_t lastTime = 0;
  };

  std::string filePath() const;
  bool loadFile(const std::string &path);
  bool collectLegacyDir(const std::string &dirPath);
  void rebuildTrie(int64_t nowSec);
  static float decayedCount(int32_t count, int64_t lastTime, int64_t nowSec);
  static uint8_t unigramFreq(float effCount);
  static uint8_t ngramFreq(float effCount);

  std::string userDir_;
  std::unordered_map<std::string, WordEntry> words_;
  // Keyed by context string ("\x01" for <BOS>, "prev1" for bigram, "prev2\x02prev1" for trigram)
  // -> map of target word -> NgramEntry.
  std::unordered_map<std::string, std::unordered_map<std::string, NgramEntry>> ngrams_;
  MemoryTrie trie_;
  bool dirty_ = false;
};

// Pure in-memory personal dictionary store (rebuilt directly from Settings::englishWords, zero disk I/O).
class EnPersonalStore {
 public:
  void rebuild(const std::vector<PersonalWord> &words);
  void clear();

  bool empty() const { return trie_.empty(); }
  bool has(std::string_view word) const { return trie_.has(word); }
  const MemoryTrie &trie() const { return trie_; }
  const std::map<std::string, std::string> &spellings() const { return spellings_; }

 private:
  MemoryTrie trie_;
  std::map<std::string, std::string> spellings_;  // lookup spelling (ASCII ') -> saved spelling
};

}  // namespace sebtype::en
