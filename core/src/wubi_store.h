// SebType core: Wubi 86 user learning store, My words integration, and CRDT sync merge. Apache-2.0, SebType.
#pragma once

#include <cstdint>
#include <functional>
#include <map>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

namespace sebtype::wubi {

class WubiDict;

struct LearnedEntry {
  std::string code;  // 1..4 char 'a'..'y' Wubi 86 code
  std::string text;  // simplified UTF-8 text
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
  bool learned = false;  // true for learned words and My words
  bool myWord = false;
};

struct ForgottenState {
  int64_t here = 0;
  std::map<std::string, int64_t> devices;
};

class WubiStore {
 public:
  static constexpr std::string_view kHeader = "# SebType wb86_learned 1\n";
  static constexpr size_t kMaxLearned = 20000;
  static constexpr int64_t kEarliestTime = 1577836800;  // 2020-01-01
  static constexpr int64_t kMaxFutureSkew = 86400;      // +1 day
  static constexpr int kCompactThreshold = 64;

  WubiStore() = default;

  void init(const std::string &userDir, const WubiDict *dict, std::function<int64_t()> clock = nullptr);
  void reload();
  void save();

  // Records a user pick (no-op if learning == false). If rawCode is not a valid 1..4 char Wubi code,
  // falls back to dict_->encodePhrase(simplifiedText).
  void learn(std::string_view rawCode, std::string_view simplifiedText, bool learning);

  // Writes a tombstone (deleted=1) for Ctrl+Delete.
  bool removeLearned(std::string_view code, std::string_view simplifiedText);

  // Wipes all learned Wubi words locally and records per-device watermarks in wb86_learned.forgotten.
  // Preserves wb86_my_words.tsv, zh_my_words.tsv, and wb86_user_words.tsv.
  void forget();
  const std::string &forgetError() const { return forgetError_; }

  std::vector<UserMatch> lookupExact(std::string_view code) const;
  std::vector<UserMatch> lookupPrefix(std::string_view prefix, size_t maxResults = 16) const;
  std::vector<UserMatch> lookupWildcard(std::string_view pattern, size_t maxResults = 16) const;

  static std::vector<LearnedEntry> parseLearnedTsv(std::string_view content);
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
  void loadSharedZhMyWords();
  void loadUserWords();

  std::string userDir_;
  const WubiDict *dict_ = nullptr;
  std::function<int64_t()> clock_;
  std::string forgetError_;

  std::map<std::pair<std::string, std::string>, LearnedEntry> own_;
  std::map<std::string, std::vector<LearnedEntry>> synced_;
  std::unordered_map<std::string, std::vector<std::pair<std::string, LearnedEntry>>> syncedByCode_;
  ForgottenState forgotten_;
  int walWrites_ = 0;

  struct CustomEntry {
    std::string code;
    std::string text;
    int32_t weight = 1;
    bool myWord = false;
  };
  std::vector<CustomEntry> myWords_;
  std::vector<CustomEntry> userWords_;
  std::unordered_map<std::string, std::vector<CustomEntry>> customByCode_;

  std::unordered_map<std::string, std::vector<UserMatch>> byCode_;
};

}  // namespace sebtype::wubi
