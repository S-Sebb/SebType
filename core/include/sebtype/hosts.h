// SebType core: the engines it hosts. Apache-2.0, SebType.
#pragma once

#include <sebtype/engine.h>

#include <chrono>
#include <cstdint>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace sebtype {

// 中文: SebType's own pinyin engine backed by an mmapped zh.dict binary lexicon (zero GPL, zero external deps).
struct PinyinPaths {
  std::string dictFile;    // path to zh.dict (or APK path when dictLength > 0)
  int64_t dictOffset = 0;  // Android direct APK mmap offset
  int64_t dictLength = 0;  // 0: whole file
  std::string userDir;     // zh_learned.tsv, zh_my_words.tsv, zh_user_words.tsv
  bool touch = false;      // phone Gaussian vs PC ANSI keyboard geometry
};
std::unique_ptr<Engine> makePinyin(const PinyinPaths &paths);

// 中文: SebType's own Wubi 86 engine backed by an mmapped wb86.dict binary table (zero GPL, zero external deps),
// with z universal wildcard, optional Pinyin fallback/混输, and optional LM tie-breaking (#738).
struct WubiPaths {
  std::string dictFile;    // path to wb86.dict (or container path when dictLength > 0)
  int64_t dictOffset = 0;  // direct container mmap offset
  int64_t dictLength = 0;  // 0: whole file
  std::string userDir;     // wb86_learned.tsv, zh_my_words.tsv
  // Optional Pinyin engine for Pinyin fallback / 混输 (e.g. makePinyin(...)); queried without editing pinyin_*.cpp.
  std::unique_ptr<Engine> pinyinFallback;
  // Optional plain-text LM scorer for tie-breaking multi-candidate Wubi codes:
  // given (contextBefore, candidateTexts), returns log-probabilities (same size, or empty if unavailable).
  std::function<std::vector<float>(const std::string &, const std::vector<std::string> &)> lmScore;
};
std::unique_ptr<Engine> makeWubi(WubiPaths paths);

// 日本語: SebType's own Japanese engine backed by an mmapped ja.dict binary lexicon (zero GPL, zero external deps).
struct JapanesePaths {
  std::string dictFile;       // path to ja.dict (or APK path when dictLength > 0)
  int64_t dictOffset = 0;     // Android direct APK mmap offset
  int64_t dictLength = 0;     // 0: whole file
  std::string userDir;        // ja_learned.tsv, ja_my_words.tsv, ja_imported/
  std::string legacyMozcDir;  // optional: one-time migration source (~/.mozc, %LOCALAPPDATA%\Mozc, .mozc)
  bool touch = false;         // mobile mixed_conversion + zero-query vs PC conversion
};
std::unique_ptr<Engine> makeJapanese(const JapanesePaths &paths);

// Snapshot of one core Japanese LM ranking + base-engine candidate list, emitted when JapaneseModelPaths::onDump
// is set (jabench / dev tuning, #565). Unused in production (zero overhead).
struct JapaneseRankDump {
  struct BaseCandidate {
    int index = 0;
    std::string text;
    int32_t latticeCost = 0;
    bool learned = false;
    bool myWord = false;
    bool scored = false;
    float cond = 0;
    float plain = 0;
  };
  struct GenCandidate {
    int index = 0;
    std::string text;
    float cond = 0;
    float plain = 0;
    bool accepted = false;
  };
  bool ranked = false;
  bool touch = false;
  bool conversion = false;
  bool alone = false;
  int kanaLen = 0;
  std::string reading;
  std::string context;
  std::vector<BaseCandidate> base;
  std::vector<GenCandidate> generated;
};

// SebType's Japanese model around KanaKanjiEngine (#565): ja.dict's candidates show immediately; the model's
// reranking over top candidates, beam generation (prefix/typo/OOV), and post-commit next words follow from its
// worker thread.
struct JapaneseModelPaths {
  std::string model;                        // engines/sebtype-lm/japanese.sblm (or APK path when modelLength > 0)
  int threads = 1;                          // sebtype-rt worker threads
  std::chrono::milliseconds rankDelay{0};   // tests: artificial delay per ranking, as on a slow phone
  bool synchronous = false;                 // true for jabench harness (deterministic blocking per change)
  bool requireModel = false;                // true for benchmarks: available() waits for load and fails if model fails
  bool nextWords = true;                    // true on phone (zero-query next words), false on PC candidate box
  bool fieldText = true;                    // true on phone (setContext), false on PC (tracks own commits)
  bool polling = true;                      // false on Linux/Windows (#666, #676)
  int beam = 0;                             // 0: default beam width; <0: disable generate()
  int scoreCount = 0;                       // 0: default number of base candidates scored
  // Optional scoring overrides for dev tuning (<0: use built-in tuned defaults).
  float rankWeight = -1.0f;
  float aloneRankWeight = -1.0f;
  float ownPenalty = -1.0f;
  float aloneOwnPenalty = -1.0f;
  float plainWeight = -1.0f;
  float ownPlainWeight = -1.0f;
  int plainCount = -1;
  int confidenceMargin = -1;                // <0: default; >=0: skip LM when base cost[1]-cost[0] >= margin & no fallback
  // Optional dump hook for dev tuning (unused in production).
  std::function<bool()> dumpActive;
  std::function<void(const JapaneseRankDump &)> onDump;
  int64_t modelOffset = 0, modelLength = 0;  // Android direct APK mmap slice (length 0: whole file)
};
// READY runs on the worker when the model's list/conversion for what is typed (or the next words) has come:
// the frontend posts it to its own thread and reads candidates()/preedit()/page() there.
std::unique_ptr<Engine> withJapaneseModel(std::unique_ptr<Engine> base, const JapaneseModelPaths &paths,
                                          std::function<void()> ready);

// English on the phone (#244, #789): SebType's own zero-external-dependency C++20 decoder finds the words
// near the letters typed, SebType's model (engines/sebtype-lm) ranks them, decides what a space corrects and
// predicts the next words. The PCs keep plain English (their factories return no English engine).
struct EnglishPaths {
  // The main dictionary (data/en-dict/en_US.dict), a region of a file (length 0: all of it).
  std::string dictionary;
  int64_t dictionaryOffset = 0, dictionaryLength = 0;
  std::string model;    // SebType's model (engines/sebtype-lm/english.sblm, or APK path when modelLength > 0)
  std::string userDir;  // learned words: userDir/en_history.tsv (migrates legacy ver4 history once)
  std::chrono::milliseconds rankDelay{0};  // tests: each ranking takes this much longer, as on a slow phone
  int64_t modelOffset = 0, modelLength = 0;  // Android direct APK mmap slice (length 0: whole file)
  int threads = 0;  // 0: default (2 when hardware_concurrency > 1, matching Chinese & Japanese)
};
// READY runs on the engine's worker thread when the model has ranked the word being typed or found next words
// for the text so far: the frontend posts it to its own thread and reads candidates() there.
std::unique_ptr<Engine> makeEnglish(const EnglishPaths &paths, std::function<void()> ready);

// Snapshot of one core Chinese ranking + base-engine candidate list, emitted when ChineseModelPaths::onDump is
// set (zhbench dump=1 / tools/chinese-lm/tune.py, #572). Unused in production (zero overhead).
struct ChineseRankDump {
  struct RimeCandidate {
    int index = 0;
    std::string text;
    std::string simplified;
    bool whole = false;
    bool learned = false;
    bool sentence = false;
    bool scored = false;  // true if cond and plain were computed by zh_lm
    float cond = 0;       // conditional log P(text | context, letters)
    float plain = 0;      // plain-text log P(text | context)
  };
  struct GenCandidate {
    int index = 0;           // beam order (0..beam-1)
    std::string text;
    std::string simplified;
    float cond = 0;
    float plain = 0;
    int edits = 0;           // Readings::edits(simplified, letters), capped at kTypos + 1
    bool leavesOut = false;  // edits > kTypos (#563)
    bool misread = false;    // job.word && !readings.spell(simplified, job.syllables)
  };
  struct FixCandidate {
    std::string text;
    std::string simplified;
    int edits = 0;
    bool leavesOut = false;
    bool scored = false;
    float cond = 0;
    float plain = 0;
  };

  bool ranked = false;  // false when rank() did not run (e.g. > MAX_LETTERS or non-whole preedit)
  bool alone = false;   // no Han characters in context
  bool word = false;    // base engine's first candidate is a dictionary word covering the whole input (#503)
  int syllables = 0;    // preedit syllable count
  int letters = 0;      // input letter count (without ')
  int pageSize = 0;     // base engine's pageSize()
  int scoreCount = 0;   // effective scoreCount used by rank()
  int beam = 0;         // effective beam width used by rank()
  int maxGenSyllables = 0;
  bool traditional = false;
  std::vector<RimeCandidate> rime;
  std::vector<GenCandidate> generated;
  std::optional<FixCandidate> fix;
};

// SebType's Chinese model around 中文's engine (#264): RIME's candidates show at once; the model's order over
// Rime's first ones, its own candidates and, with nothing typed, the next words follow from its worker thread.
struct ChineseModelPaths {
  std::string model;   // engines/sebtype-lm/chinese.sblm (or APK path when modelLength > 0)
  int threads = 1;     // the model's
  std::chrono::milliseconds rankDelay{0};  // tests: each list takes this much longer, as on a slow phone
  // The Chinese harness (android/test/chinese-lm): each change returns once the model's list for it has
  // come, so a key's time is Rime's and the model's.
  bool synchronous = false;
  int beam = 0;  // 0: core's default kBeam; harness override for comparing against a reference model's beam
  std::string readings;  // rime-data's sebtype_readings.txt: each character's pinyin, "字<TAB>reading" lines
  // The phone's strip shows the next words with nothing typed; the PCs' candidate box doesn't, where digits and
  // space type themselves with nothing composing.
  bool nextWords = true;
  // The phone passes the field's text with each change (setContext). The PCs don't: there the context is what
  // this engine committed and the characters it let through, and any other key it lets through with nothing
  // composing (Backspace, an arrow, Ctrl+A) or a focus change ends it, as the app's text is no longer known.
  bool fieldText = true;
  // The model's threads spin briefly between decodes instead of sleeping immediately: Linux and Windows turn it off (#666, #676).
  bool polling = true;
  // Number of base-engine candidates scored by zh_lm (0: default 4).
  int scoreCount = 0;
  // Maximum syllable count for zh_lm::generate() (0: unlimited; e.g. 12 for PinyinEngine to avoid #563 early EOS).
  int maxGenSyllables = 0;
  // Optional harness dump hook (zhbench dump=1, #572): when onDump is set and (dumpActive is empty or returns
  // true) on a change, core captures all features rank()/fix()/list() consume (plus plain scores for all dumped
  // candidates and extra base candidates up to dumpScoreCount) and invokes onDump. Unused in production.
  std::function<bool()> dumpActive;
  std::function<void(const ChineseRankDump &)> onDump;
  int dumpScoreCount = 0;  // 0: only score what rank() scores; >0: also score base candidates up to this count
  int64_t modelOffset = 0, modelLength = 0;  // Android direct APK mmap slice (length 0: whole file)
};
// READY runs on the worker when the model's list for what is typed (or the next words) has come: the
// frontend posts it to its own thread and reads candidates() there, as for English.
std::unique_ptr<Engine> withChineseModel(std::unique_ptr<Engine> rime, const ChineseModelPaths &paths,
                                         std::function<void()> ready);

}  // namespace sebtype
