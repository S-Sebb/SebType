// SebType core: what the core needs from an engine (Rime for 中文, Mozc for 日本語, English on the phone). Apache-2.0,
// SebType.
#pragma once

#include <sebtype/settings.h>
#include <sebtype/types.h>

#include <chrono>
#include <string>
#include <string_view>
#include <vector>

namespace sebtype {

class RecentContext;

// The longest a list waits for one listComing() says is coming (#694, #711): past it, it shows what it has.
inline constexpr std::chrono::milliseconds kListWait{300};

class Engine {
 public:
  virtual ~Engine() = default;

  // A key the core passes on (never Shift, Ctrl or Alt alone: the core handles those). True when taken.
  virtual bool key(const Key &key) = 0;
  // The work a key left for after its text shows (English's suggestions for the letters typed, #310): does
  // it, and returns whether the candidates changed. The frontend calls it right after showing the key.
  virtual bool settle() { return false; }
  // Text to commit since the last call.
  virtual std::string takeCommit() = 0;
  virtual Preedit preedit() = 0;
  // Preedit reflecting candidate INDEX when it covers the whole active input, or preedit() by default.
  virtual Preedit preeditFor(int /*index*/) { return preedit(); }
  virtual std::string aux() { return {}; }
  virtual bool composing() = 0;
  // The keys typed as the engine keeps them (Rime's input: "nihao"), for a model around it.
  virtual std::string input() { return {}; }
  // The active unpicked input letters/digits (for partial-pick LM scoring); defaults to input().
  virtual std::string activeInput() { return input(); }
  // What focus moving away types in (#277): the preedit as it shows.
  virtual std::string unfinished() { return preedit().text(); }
  // Commits what is being typed (leaving the language), or drops it.
  virtual void flush() = 0;
  // Commits the keys typed as they are (the phone's 🌐, #492): "phizz", not its pinyin split or kana. An engine
  // that keeps no keys drops them.
  virtual void flushInput() { clear(); }
  virtual void clear() = 0;

  // Candidates. Engines that hand the core their whole list are paged by the core (pager.h); an engine
  // that pages itself overrides page(), select() and changePage().
  virtual int pageSize() { return 0; }
  virtual bool candidateAt(int /*index*/, Candidate & /*out*/) { return false; }
  virtual int highlighted() { return -1; }  // in the whole list
  virtual void selectAt(int /*index*/) {}
  // PC expanded-grid selection (#849): defaults to selectAt(); PC Japanese overrides to invalidate pending
  // conversion updates and commit single-segment conversion without affecting touch-mode selectAt().
  virtual void selectExpanded(int index) { selectAt(index); }
  virtual void highlightAt(int /*index*/) {}
  virtual std::string label(int indexOnPage) { return std::to_string((indexOnPage + 1) % 10) + " "; }
  virtual Page page();
  virtual void select(int indexOnPage);
  virtual void changePage(bool next);

  // The English mode inside the language, which the Shift tap toggles.
  virtual bool latin() = 0;
  virtual void setLatin(bool on) = 0;
  // How a tap of this Shift key (Shift_L or Shift_R) switches: false when it doesn't.
  virtual bool shiftTapSwitches(uint32_t /*sym*/) { return true; }
  // The language's one switch: 简 → 繁 in 中文, あ → ア in 日本語.
  virtual bool alternate() = 0;
  virtual void setAlternate(bool on) = 0;

  // Touch keyboards: the whole list up to max (by default from candidateAt), the field, the keys on screen,
  // the cursor moved inside the preedit (to a character from its start), undo, and the edit around a
  // commit (the PCs too: 日本語's undo deletes its commit).
  virtual std::vector<Candidate> candidates(int max);
  // The phone's setup self-test (ranh → 然后): the engine's own list, up to max, for TEXT typed into an
  // empty composition. What it typed goes again, and the field goes back to FIELD.
  virtual std::vector<Candidate> tryTyping(const std::string &text, int max, Field field);
  // 中文 (#478): up to max of Rime's candidates for LETTERS read with typo corrections (the data's
  // sebtype_corr schema, in a session of its own), whatever is typed: SebType's Chinese model weighs them.
  virtual std::vector<Candidate> corrections(const std::string & /*letters*/, int /*max*/) { return {}; }
  virtual bool corrects() { return false; }  // whether corrections() can give any
  // 中文 (#779): active fuzzy-pinyin bitmask (sebtype::fuzzy::*), 0 when fuzzy pinyin is off.
  virtual uint16_t fuzzyPinyin() const { return 0; }
  // 中文 (#518): puts TEXT (simplified) into Rime's user dictionary under CODE, the syllables typed
  // ("mao gou ji ya"), as if Rime had offered it and the user had picked it.
  virtual void learn(const std::string & /*code*/, const std::string & /*text*/) {}
  // Built-in 简 ⇄ 繁 conversion and per-character readings hooks (used by chinese.cpp via
  // PinyinEngine's zh.dict tables so no external conversion or reading files are needed).
  virtual std::string toTraditional(std::string_view s) const { return std::string(s); }
  virtual std::string toSimplified(std::string_view s) const { return std::string(s); }
  virtual std::vector<std::string> charReadings(char32_t /*cp*/) const { return {}; }
  virtual void setField(Field /*field*/) {}
  virtual void setKeys(Keys /*keys*/, bool /*landscape*/) {}
  // 9-key (T9 / 九宫格) syllable-prefix disambiguation sidebar (#739): ordered valid syllable prefixes for
  // the current unlocked digit span, and locking one by index (advancing the sidebar to the next span).
  virtual std::vector<std::string> syllablePrefixes() { return {}; }
  virtual bool selectSyllablePrefix(int /*index*/) { return false; }
  // English: the keys' rectangles, and the field's text around the cursor whenever it changed other than by
  // this engine's commits and the keys it was given (focus, a cursor move, the app's own edit): before it,
  // the start of what follows it, and whether text is selected.
  virtual void setLayout(const Layout & /*layout*/) {}
  // Clears numeric-separator carry state (e.g. '1' + '.' -> '.') on external non-digit context updates
  // without colliding with Chinese's internal syncBaseContext() during changed().
  virtual void resetDigitSeparator() {}
  virtual void setContext(const std::string & /*before*/, const std::string & /*after*/ = {}, bool /*selection*/ = false) {}
  // Shared RAM-only per-app recent turn history and session cache (#815).
  // SCOPE is empty when cross-turn context must not be read (unnamed app, password/private field, or learning off).
  virtual void setRecentContext(const RecentContext * /*recent*/, const std::string & /*scope*/) {}
  virtual void moveCursor(int /*chars*/) {}
  virtual bool undo() { return false; }
  virtual Edit takeEdit() { return {}; }

  // The settings the engine applies itself; learning is off when the settings or the field say so.
  virtual void applySettings(const Settings & /*settings*/, bool /*learning*/) {}
  // Forgets what was learned from typing, where the engine keeps it itself (Mozc's history; on the PCs also
  // Rime's user dictionaries): it closes its files, deletes them and opens new ones, so nothing learned comes
  // back, while typing or after a restart (#375). A Mozc that loads in the background does it there, busy()
  // until done.
  virtual void forget() {}
  // Why the last forget() left something learned behind (a file it couldn't delete or a folder it couldn't
  // read), once it isn't busy(); empty when it forgot everything.
  virtual std::string forgetError() const { return {}; }
  // Reads its files again, which another program changed (Mozc's dictionary and settings); what was being
  // typed goes.
  virtual void reload() {}

  // Applies changed settings or data (Rime's deploy) and saves learned words (Rime's sync).
  virtual void deploy() {}
  virtual void save() {}
  // Still loading, deploying or saving, in the engine's own thread.
  virtual bool busy() { return false; }
  // False when it can't take keys and isn't busy: it didn't load (#275).
  virtual bool available() { return true; }
  // A list for what is typed now is still to come from the engine's worker (中文's model), or from update(): a
  // frontend without its READY callback, Windows' text service across the server's pipe, asks for the candidates
  // again (#495).
  virtual bool updating() { return false; }
  // The list for the last key is still to come, part of what updating() waits for: the PCs' box keeps what it
  // shows until it does, so a key changes the box once and its list never reorders, as the reference keyboards'
  // (#694).
  virtual bool listComing() { return false; }
  // How much longer the list candidates() last made waits for the one coming (at least 1 ms if it was held, though
  // the hold ended since): the phone's strip asks again then (#711).
  virtual std::chrono::milliseconds listHeld() { return {}; }
  // Makes the list updating() waits for where the engine leaves that to its frontend: 日本語's suggestions,
  // after Windows' server answered the key (MozcPaths::laterSuggestions).
  virtual void update() {}
  // An app turned to this language: what its first key needs, back in memory if Windows paged it out while the
  // engine was idle (Windows' server, after its reply; #674).
  virtual void warm() {}
  // Releases unused scratch buffers and idle LM arena pages under memory pressure without dropping models.
  virtual void trim() {}
};

}  // namespace sebtype
