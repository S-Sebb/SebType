// SebType core: Chinese user learning store, My words, imported word lists, and CRDT sync merge. Apache-2.0, SebType.
#pragma once

#include <cstdint>
#include <functional>
#include <map>
#include <string>
#include <string_view>
#include <unordered_map>
#include <unordered_set>
#include <vector>

namespace sebtype::pinyin {

class PinyinDict;

struct LearnedEntry {
  std::string code;   // space-separated canonical syllables (e.g. "wo mei")
  std::string text;   // simplified UTF-8 text (e.g. "我没")
  int32_t commits = 0;
  int64_t lastTime = 0;
  bool deleted = false;
};

struct UserMatch {
  std::string text;
  std::string code;
  int32_t commits = 0;
  int64_t lastTime = 0;
  int32_t weight = 0;
  bool learned = false;  // true for learned words and My words (pins at rank 0 per #510)
  bool myWord = false;
};

struct ForgottenState {
  int64_t here = 0;
  std::map<std::string, int64_t> devices;
};

class UserStore {
 public:
  static constexpr std::string_view kHeader = "# SebType zh_learned 1\n";
  static constexpr size_t kMaxLearned = 20000;
  static constexpr int64_t kEarliestTime = 1577836800;  // 2020-01-01
  static constexpr int64_t kMaxFutureSkew = 86400;      // +1 day
  static constexpr int kCompactThreshold = 64;

  UserStore() = default;

  // Initializes with userDir (may be empty for ephemeral in-memory operation) and optional clock override for tests.
  void init(const std::string &userDir, const PinyinDict *dict, std::function<int64_t()> clock = nullptr);

  // Reloads all files from disk (own zh_learned.tsv + .wal + .forgotten + sync/*/ + zh_my_words.tsv + zh_user_words.tsv).
  void reload();

  // Atomically compacts and writes own zh_learned.tsv, clearing zh_learned.wal.
  void save();

  // Records a user pick (no-op if learning == false). Resolves abbreviations to canonical syllables when possible.
  void learn(std::string_view rawCode, std::string_view simplifiedText, bool learning);

  // Writes a tombstone (deleted=1) for Ctrl+Delete so the learned entry is suppressed locally and across sync.
  bool removeLearned(std::string_view rawCode, std::string_view simplifiedText);

  // Wipes all learned words locally and records per-device watermarks in zh_learned.forgotten so sync never resurrects
  // them. Preserves zh_my_words.tsv and zh_user_words.tsv.
  void forget();
  const std::string &forgetError() const { return forgetError_; }

  // Lookup helpers for the decoder.
  bool hasCodePrefix(const std::string &spacePrefix) const { return codePrefixes_.count(spacePrefix) > 0; }
  std::vector<UserMatch> lookupExact(const std::string &spaceCode) const;
  std::vector<UserMatch> lookupAbbr(uint32_t abbrKey) const;
  std::vector<UserMatch> lookupCustomCode(const std::string &compactCode) const;
  std::vector<UserMatch> lookupNineKeyCustomCode(const std::string &digits) const;

  // Resolves space-separated syllables or initials ("w m" + "我没") into canonical syllables ("wo mei").
  static std::string resolveCanonicalCode(const PinyinDict *dict, std::string_view rawCode,
                                          std::string_view simplifiedText);

  // Pure parsing / formatting helpers (also unit-tested directly).
  static std::vector<LearnedEntry> parseLearnedTsv(std::string_view content);
  static std::vector<LearnedEntry> parseRimeUserdbTxt(std::string_view content);
  static std::string formatLearnedTsv(const std::vector<LearnedEntry> &entries);
  static ForgottenState parseForgotten(std::string_view content);
  static std::string formatForgotten(const ForgottenState &state);

 private:
  int64_t nowSec() const;
  void saveLocked();
  void rebuildIndex();
  void updateCodeIndex(const std::string &code);
  void appendWal(const LearnedEntry &e);
  void loadMyWords();
  void loadUserWords();

  std::string userDir_;
  const PinyinDict *dict_ = nullptr;
  std::function<int64_t()> clock_;
  std::string forgetError_;

  // Own device's learned entries keyed by (code, text)
  std::map<std::pair<std::string, std::string>, LearnedEntry> own_;
  // Other devices' synced entries: deviceId -> list of entries (for forget watermarks)
  std::map<std::string, std::vector<LearnedEntry>> synced_;
  // Synced entries indexed by code for O(1) incremental CRDT updates on learn/delete
  std::unordered_map<std::string, std::vector<std::pair<std::string, LearnedEntry>>> syncedByCode_;
  ForgottenState forgotten_;
  int walWrites_ = 0;
  bool dirCreated_ = false;

  // Static user lists (untouched by forget)
  struct CustomEntry {
    std::string code;     // canonical space-separated code
    std::string compact;  // original code with spaces stripped
    std::string text;
    int32_t weight = 1;
    bool myWord = false;
  };
  std::vector<CustomEntry> myWords_;
  std::vector<CustomEntry> userWords_;
  std::unordered_map<std::string, std::vector<CustomEntry>> customByCode_;

  // Fast merged runtime indices
  std::unordered_map<std::string, std::vector<UserMatch>> byCode_;
  std::unordered_set<std::string> codePrefixes_;
  std::unordered_map<uint32_t, std::vector<UserMatch>> byAbbr_;
  std::unordered_map<std::string, std::vector<UserMatch>> byCompact_;
  std::unordered_map<std::string, std::vector<UserMatch>> byNineKeyCompact_;
};

}  // namespace sebtype::pinyin
