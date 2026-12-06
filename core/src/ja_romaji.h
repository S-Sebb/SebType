// SebType core: rule-driven Japanese romaji->kana FSM with char-level editing and mode transforms. Apache-2.0, SebType.
#pragma once

#include "ja_dict.h"

#include <cstddef>
#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

namespace sebtype::ja {

enum class InputMode {
  Hiragana,
  FullKatakana,
  HalfKatakana,
  FullAlnum,
  HalfAlnum,
};

// A single logical unit in the composition buffer (one emitted kana/char and the raw ASCII that produced it).
struct RomajiAtom {
  std::string raw;     // raw ASCII typed to produce this atom (for F9/F10 and flushInput())
  std::string hira;    // canonical hiragana (or literal ASCII for Latin run / digits / punct)
  bool latin = false;  // true if entered in Shift+letter Latin run or Alnum mode
};

// Rule-driven romaji trie (loaded from JaDict ROMA section, with built-in fallback table).
class RomajiTable {
 public:
  RomajiTable() = default;
  void loadFromDict(const JaDict *dict, bool touch);
  void loadBuiltin(bool touch);

  struct Match {
    bool isPrefix = false;
    bool hasExact = false;
    bool hasChildren = false;
    std::string_view output;
    std::string_view next;
  };
  Match lookup(std::string_view seq) const;

 private:
  struct Node {
    int children[128];
    int ruleIdx = -1;
    bool hasChild = false;
    Node() {
      for (int &c : children) c = -1;
    }
  };
  struct Rule {
    std::string input;
    std::string output;
    std::string next;
  };
  void clear();
  void addRule(std::string_view in, std::string_view out, std::string_view next);

  std::vector<Node> nodes_;
  std::vector<Rule> rules_;
};

// Stateful romaji composition buffer supporting cursor movement, char-level backspace,
// Shift+letter Latin runs, and deterministic F6-F10 / Ctrl+u,i,o,p,t transforms.
class RomajiBuffer {
 public:
  void init(const RomajiTable *table, bool touch);
  void clear();

  bool empty() const { return atoms_.empty() && pending_.empty(); }
  size_t atomCount() const { return atoms_.size(); }
  size_t cursor() const { return cursor_; }
  const std::string &pending() const { return pending_; }
  bool inLatinRun() const { return latinRun_; }

  InputMode mode() const { return mode_; }
  void setMode(InputMode m) { mode_ = m; }

  // Feeds one ASCII character (0x21..0x7E) or Unicode character (on touch).
  void insertChar(char32_t cp, bool shiftHeld = false);

  // Character-level backspace: deletes last pending romaji char, else atom before cursor_.
  bool backspace();
  // Deletes atom at cursor_ (after flushing pending if needed).
  bool del();

  // Cursor movement (flushes pending 'n' -> 'ん' first).
  void moveCursorLeft();
  void moveCursorRight();
  void moveCursorHome();
  void moveCursorEnd();
  void moveCursorTo(size_t charPos);

  // Flushes pending tail for conversion/commit (pending "n" -> "ん", other pending kept as literal).
  void finalizePending();

  // Canonical hiragana reading for lattice lookup (if finalizeForQuery is true, trailing "n" is treated as "ん"
  // without mutating buffer state!).
  std::string reading(bool finalizeForQuery = true) const;
  // Raw ASCII typed across the whole composition (for F9/F10, flushInput()).
  std::string rawAscii() const;
  // Rendered preedit text according to current InputMode, plus byte cursor offset.
  std::string displayText(int *cursorByteOut = nullptr) const;
  // Slice helpers over atom indices [startAtom, endAtom).
  std::string readingSlice(size_t startAtom, size_t endAtom) const;
  std::string rawSlice(size_t startAtom, size_t endAtom) const;

  // Deterministic mode conversion helpers (F6/F7/F8/F9/F10).
  static std::string toHiragana(std::string_view reading);
  static std::string toFullKatakana(std::string_view reading);
  static std::string toHalfWidth(std::string_view reading, std::string_view raw);
  static std::string toFullAlnum(std::string_view raw, int cycle = 0);
  static std::string toHalfAlnum(std::string_view raw, int cycle = 0);

  // Snapshot support for undo and partial segment commit.
  struct Snapshot {
    std::vector<RomajiAtom> atoms;
    size_t cursor = 0;
    std::string pending;
    bool latinRun = false;
  };
  Snapshot snapshot() const { return {atoms_, cursor_, pending_, latinRun_}; }
  void restore(const Snapshot &s);
  // Removes the first `n` atoms (used after partial commit of first segment).
  void dropPrefixAtoms(size_t n);

 private:
  void feedRomajiByte(char c);
  void flushPendingRuleOrLiteral();
  void insertAtom(std::string raw, std::string hira, bool latin);
  void emitStringAsAtoms(std::string_view raw, std::string_view hira, bool latin);

  const RomajiTable *table_ = nullptr;
  bool touch_ = false;
  InputMode mode_ = InputMode::Hiragana;
  std::vector<RomajiAtom> atoms_;
  size_t cursor_ = 0;
  std::string pending_;
  bool latinRun_ = false;
};

}  // namespace sebtype::ja
