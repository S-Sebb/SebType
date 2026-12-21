// SebType core: Japanese learning store, My words, text dictionary importer, CRDT sync, and Mozc migration. Apache-2.0, SebType.
#pragma once

#include "ja_dict.h"

#include <cstdint>
#include <functional>
#include <map>
#include <optional>
#include <set>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

namespace sebtype::ja {

inline constexpr uint16_t kPosNoPos = 0;
inline constexpr uint16_t kPosNoun = 1;
inline constexpr uint16_t kPosProperNoun = 4;
inline constexpr uint16_t kPosSuppressionWord = 44;

struct JaLearnedEntry {
  std::string reading;  // hiragana reading
  std::string surface;  // written UTF-8 text
  int32_t commits = 0;
  int64_t lastTime = 0;
  bool deleted = false;
};

struct JaUserWord {
  std::string reading;
  std::string surface;
  uint16_t posType = kPosNoun;
  std::string comment;
  bool myWord = false;  // true for ja_my_words.tsv, false for ja_imported/*
};

struct JaUserMatch {
  std::string reading;
  std::string surface;
  std::string comment;
  uint16_t posType = kPosNoun;
  int32_t commits = 0;
  int64_t lastTime = 0;
  bool learned = false;
  bool myWord = false;
};

struct JaNextMatch {
  std::string surface;
  int32_t commits = 0;
  int64_t lastTime = 0;
};

struct JaForgottenState {
  int64_t here = 0;
  std::map<std::string, int64_t> devices;
  bool operator==(const JaForgottenState &) const = default;
};

class JaStore {
 public:
  static constexpr std::string_view kHeader = "# SebType ja_learned 1\n";
  static constexpr std::string_view kMozcLearnedHeader = "# SebType mozc_learned 1\n";
  static constexpr size_t kMaxLearned = 20000;
  static constexpr size_t kMaxBigrams = 10000;
  static constexpr int64_t kEarliestTime = 1577836800;  // 2020-01-01
  static constexpr int64_t kMaxFutureSkew = 86400;      // +1 day
  static constexpr int kCompactThreshold = 64;

  JaStore() = default;

  void init(const std::string &userDir, const std::string &legacyMozcDir, const JaDict *dict,
            std::function<int64_t()> clock = nullptr);

  void reload();
  void save();

  // Snapshot of a single learn() mutation so Engine undo can roll it back cleanly.
  struct LearnUndoRecord {
    std::string reading;
    std::string surface;
    bool hadPrev = false;
    JaLearnedEntry prevEntry;
  };
  struct TransitionUndoRecord {
    std::string prevSurface;
    std::string nextSurface;
  };

  // Records a user conversion pick (strict no-op if learning == false).
  // Optionally captures previous state in `undoOut` so undo can roll it back.
  void learn(std::string_view reading, std::string_view surface, bool learning, LearnUndoRecord *undoOut = nullptr);
  // Records a surface->nextSurface transition for zero-query next-word prediction (no-op if learning == false).
  void learnTransition(std::string_view prevSurface, std::string_view nextSurface, bool learning,
                       TransitionUndoRecord *undoOut = nullptr);
  // Rolls back learned picks and transitions recorded during a commit that was undone.
  void rollbackLearn(const std::vector<LearnUndoRecord> &learns,
                     const std::vector<TransitionUndoRecord> &transitions);
  // Writes a tombstone (deleted=1) for Ctrl+Delete so the learned entry is suppressed locally and across sync.
  bool removeLearned(std::string_view reading, std::string_view surface);

  // Wipes all learned history & bigrams and writes per-device watermarks to ja_learned.forgotten.
  // Preserves ja_my_words.tsv and ja_imported/.
  void forget();
  const std::string &forgetError() const { return forgetError_; }

  // Lookups (read-only; remain active even when learning == false / incognito).
  std::vector<JaUserMatch> lookupExact(std::string_view reading) const;
  std::vector<JaUserMatch> lookupPrefix(std::string_view readingPrefix, size_t maxResults,
                                        bool katakanaFirst = false) const;
  std::vector<JaNextMatch> lookupNext(std::string_view prevSurface, size_t maxResults) const;
  bool isSuppressed(std::string_view reading, std::string_view surface) const;

  // Migrated half-width space preference from legacy Mozc config1.db (if detected during migration).
  std::optional<bool> migratedHalfWidthSpace() const { return migratedHalfWidthSpace_; }

  // Pure parsing/formatting helpers (directly unit-tested).
  static std::vector<JaLearnedEntry> parseLearnedTsv(std::string_view content);
  static std::vector<JaLearnedEntry> parseMozcLearnedTxt(std::string_view content);
  static std::string formatLearnedTsv(const std::vector<JaLearnedEntry> &entries);
  static JaForgottenState parseForgotten(std::string_view content);
  static std::string formatForgotten(const JaForgottenState &state);

  // Auto-detecting Mozc / MS-IME / ATOK / Kotoeri text dictionary importer.
  static std::vector<JaUserWord> parseUserDictText(std::string_view content);
  static uint16_t parsePosType(std::string_view posText);

  // Zero-dependency protobuf wire readers for Mozc user_dictionary.db and config1.db.
  struct MozcProtoDict {
    std::string name;
    std::vector<JaUserWord> entries;
  };
  static std::vector<MozcProtoDict> parseMozcUserDictionaryDb(std::string_view bytes);
  static std::optional<bool> parseMozcConfigHalfWidthSpace(std::string_view bytes);

 private:
  int64_t nowSec() const;
  void migrateFromLegacyMozc();
  void loadMigratedPrefs();
  void rebuildIndex();
  void rebuildReading(const std::string &reading);
  void appendWal(const JaLearnedEntry &e);
  void loadUserWordFiles();
  void loadBigrams();
  void saveBigrams();

  std::string userDir_;
  std::string legacyMozcDir_;
  const JaDict *dict_ = nullptr;
  std::function<int64_t()> clock_;
  std::string forgetError_;
  std::optional<bool> migratedHalfWidthSpace_;

  // Own learned entries keyed by (reading, surface)
  std::map<std::pair<std::string, std::string>, JaLearnedEntry> own_;
  // Synced devices' learned entries: deviceId -> entries
  std::map<std::string, std::vector<JaLearnedEntry>> synced_;
  // Incremental per-reading lookup indices for O(1) learn()/removeLearned() updates
  std::unordered_map<std::string, std::vector<std::pair<std::string, JaLearnedEntry>>> syncedByReading_;
  std::unordered_map<std::string, std::vector<JaUserWord>> userWordsByReading_;
  JaForgottenState forgotten_;
  int walWrites_ = 0;
  bool dirCreated_ = false;

  // User transitions (prevSurface -> nextSurface -> {commits, lastTime})
  struct BigramVal {
    int32_t commits = 0;
    int64_t lastTime = 0;
  };
  std::map<std::string, std::map<std::string, BigramVal>> bigrams_;
  bool bigramsDirty_ = false;

  // Static user words (preserved across forget())
  std::vector<JaUserWord> userWords_;

  // Fast merged indices
  std::unordered_map<std::string, std::vector<JaUserMatch>> byReading_;
  std::map<std::string, std::vector<JaUserMatch>> orderedByReading_;
  std::set<std::pair<std::string, std::string>> suppressed_;
};

}  // namespace sebtype::ja
