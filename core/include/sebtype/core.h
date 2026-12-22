// SebType core: languages and switching, the candidate list, the settings and the tray menu, the same on
// every platform. A frontend feeds it keys and draws what it says. Apache-2.0, SebType.
#pragma once

#include <sebtype/engine.h>
#include <sebtype/not_ready.h>
#include <sebtype/recent_context.h>
#include <sebtype/settings.h>
#include <sebtype/types.h>

#include <chrono>
#include <cstdlib>
#include <functional>
#include <map>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace sebtype {

const char *langId(Lang lang);  // en, zh, ja
std::string langName(Lang lang);  // English, 中文, 日本語
// The system's language, as the Configurator picks it (#118): the first locale set in LANGUAGE, LC_ALL,
// LC_MESSAGES or LANG, when it is 中文 or 日本語; English for any other.
Lang systemLanguage(const std::function<const char *(const char *)> &getenv = std::getenv);

class Core {
 public:
  using EngineFactory = std::function<std::unique_ptr<Engine>(Lang)>;
  using Clock = std::function<std::chrono::steady_clock::time_point()>;

  explicit Core(EngineFactory factory, Settings settings = {}, Clock clock = std::chrono::steady_clock::now);

  // True when the key was taken; then read commit, preedit and page.
  bool key(const Key &key);

  Lang language() const { return lang_; }
  // A pick in the tray menu: it also becomes the language Win+Space returns to.
  void selectLanguage(Lang lang);
  // Win+Space: the home language ⇄ the last other one.
  void toggleLanguage();
  // Each app keeps its own language (Linux, #665): focus moving to another app puts back the language it was
  // left in, with no popup, and an app focused for the first time starts in the home language. Its Win+Space
  // returns to the other language it last used, or, until it has used one, to the one last used in any app.
  // What is being typed belongs to the app focus left: a change of language drops it. The phone never calls it.
  // When preserveShift is true (Wayland late initial app-ID settle), an in-flight Shift press started after
  // activation is preserved while restoring the newly resolved app's language.
  void focusApp(const std::string &app, bool preserveShift = false);
  // Rebinds the currently focused session to a late-resolved app ID without clobbering the user's current
  // language, Shift-English mode, in-flight Shift press, or composition, while preserving the previous app's
  // pre-session language.
  void rebindApp(const std::string &app);
  // An app that is gone (Linux: an input context with no program name) is forgotten.
  void forgetApp(const std::string &app);
  // Sets the active RAM-only context scope (e.g. Android packageName, Linux appId, Windows client PID).
  // Strictly opt-in: focusApp() and rebindApp() clear the active scope, so callers must call setScope()
  // after focusApp()/rebindApp() once a trusted app ID is known (production platform wiring lands in PR 3).
  // When NAMED is false, or SCOPE is empty / "wayland-unknown", cross-turn history is neither read nor written.
  void setScope(const std::string &scope, bool named = true);
  std::string activeScope() const;
  const RecentContext &recentContext() const { return recent_; }
  // Wipes all in-memory RecentContext/SessionCache buffers and forgets learned history on engines.
  void clearRecentContext();
  void forget();
  void forget(Lang lang);
  // Ends a language's Shift tap English (#489), so a switch into it types the language at once (あ/ア stays).
  // Every switch of the core does it for the language left; Windows also when it switches into SebType from
  // another keyboard, which the core never sees.
  void endLatin(Lang lang);
  // Cancels any armed Shift-tap or held Caps-Lock state without dropping another app's preedit.
  void cancelShift();
  // Syncs the OS Caps Lock state when focus enters a window before any key arrives.
  void setCapsLock(bool on);
  const Settings &settings() const { return settings_; }
  void setSettings(Settings settings);

  std::string takeCommit();
  Preedit preedit();
  Page page();
  std::string aux();
  void select(int indexOnPage);
  void changePage(bool next);
  // Focus left the text field (the PCs, #277): what is being typed goes into it as it shows, as Microsoft's
  // IMEs and Mozc do (pinyin as its letters, Japanese as converted).
  void focusOut();
  // Drops what is being typed (the phone's focus changes, the app's reset on Linux).
  void clear();
  // What focusOut would type in.
  std::string unfinished();
  // Commits what is being typed as the engine would (the phone's 🌐 key in an app's own field).
  void flush();
  // Commits the keys typed as they are, the letters before pinyin or kana (the phone's 🌐, #492).
  void flushInput();

  // Touch keyboards (the phone) and the PC expanded candidate box (#849): the candidates as one list,
  // a slice starting at offset, the highlighted one in it, and selecting/highlighting by global index.
  std::vector<Candidate> candidates(int max);
  std::vector<Candidate> candidateWindow(int offset, int maxCount, bool &hasMore);
  int pageSize();
  int highlighted();
  // Engine::settle on the current engine.
  bool settle();
  void selectCandidate(int index);
  void selectExpandedCandidate(int index);
  void highlightCandidate(int index);
  // The text field: its kind, and whether what is typed in it may be learned (private fields, incognito).
  void setField(Field field, bool learning);
  Field field() const { return field_; }
  bool fieldLearning() const { return fieldLearning_; }
  // The current engine's edit around its last commit.
  Edit takeEdit();
  // The cursor moved inside what is being typed (to a character from its start); the keys on screen; undo of a commit.
  void moveCursor(int chars);
  void setKeys(Keys keys, bool landscape);
  // 9-key syllable-prefix sidebar (#739): valid prefixes for the current unlocked span, and locking one.
  std::vector<std::string> syllablePrefixes();
  bool selectSyllablePrefix(int index);
  // English: the keys' rectangles, and the field's text around the cursor when it changed other than by
  // what was typed (Engine::setLayout, Engine::setContext).
  void setLayout(const Layout &layout);
  void setContext(const std::string &before, const std::string &after = {}, bool selection = false);
  bool undo();
  // Stops a language's engine (the phone frees an idle one; the PCs restart Mozc to read its files again); the
  // next use starts it again.
  void stop(Lang lang);
  // Releases unused scratch buffers and idle LM arena pages across running engines without unloading them.
  void trim();

  // Work that drops what is being typed, asked for by a sync or the Configurator (#373): Rime's deploy and
  // save, Mozc reading its files again. It waits until typing is idle (nothing being typed, no key for kIdle,
  // no engine busy), so a sync never takes a word being typed (Decisions #2). One asked for again while it
  // waits is done once; several are done in this order.
  enum class Chore { Deploy, ReloadJapanese, Save };
  static constexpr std::chrono::seconds kIdle{5};
  void whenIdle(Chore chore, std::function<void()> work);
  // Does the next chore that waits, if typing is idle; the frontend calls it again while it returns true.
  bool runChores();
  bool choresWait() const { return !chores_.empty(); }

  bool latin();
  bool alternate();
  void setAlternate(bool on);
  bool capsLock() const { return capsLock_; }
  // The tray icon: en, zh, zh-a, zh-caps, hira, kata, ja-a, ja-caps, and zh-wait, zh-off, hira-wait, hira-off
  // while the language isn't ready (the names in pc/icons).
  std::string icon();
  // Whether the language's engine takes keys now; keys it can't take go to the app as typed (#275).
  Readiness readiness();
  // Another language's icon, read only: an engine not started yet is ready (a text service in another
  // language's app asks while this one types, #275).
  std::string icon(Lang lang);
  std::vector<MenuItem> menu();
  void activate(const MenuItem &item);
  // The popup after a switch of language or of 中文's English mode, once
  // (compact: short label such as "abc"/"en"/"あ"), or at the first key typed while the language isn't ready;
  // empty when there is none.
  std::string takeNotice(bool compact);
  // Marks the current language/mode to be announced by the next takeNotice().
  void announce() { notice_ = true; }
  // The language the popup's words are in (#205); English until set.
  void setUiLanguage(Lang lang) { ui_ = lang; }

  // The engine of a language, started on first use; nullptr for English.
  Engine *engine(Lang lang);
  // The engine only when it runs.
  Engine *running(Lang lang);
  // Every started engine.
  void forEachEngine(const std::function<void(Engine &)> &fn);

 private:
  Engine *current() { return engine(lang_); }
  std::string icon(Lang lang, Engine *e);
  void switchTo(Lang lang);
  bool isOther(Lang lang) const;  // on, and not the home language
  bool canRecordRecent() const;
  std::string effectiveScope() const;
  void syncRecentContext();
  std::string captureCommitReading(Engine *e) const;
  void collectEdit(Engine *e);
  void observeCommit(const std::string &committed, const std::string &reading, bool recordSession = true);
  void flushPendingTurn();

  EngineFactory factory_;
  Settings settings_;
  Clock clock_;
  // Declared before engines_ so all engines (and worker threads) destroy before recent_.
  RecentContext recent_;
  std::map<Lang, std::unique_ptr<Engine>> engines_;
  std::string scope_;
  std::string pendingTurn_;
  Edit edit_;
  Lang lang_ = Lang::English;
  Lang ui_ = Lang::English;
  Lang lastOther_ = Lang::English;  // the focused app's
  Lang recentOther_ = Lang::English;  // in any app: a new app's
  bool ownOther_ = false;  // lastOther_ is the focused app's own choice, not recentOther_ lent to it
  struct AppLanguages {
    Lang lang;
    std::optional<Lang> lastOther;  // until the app uses one, recentOther_
  };
  std::map<std::string, AppLanguages> apps_;  // the apps focus left
  std::string app_;                           // the focused one
  AppLanguages focusedEntry_{Lang::English, std::nullopt};  // app_'s state when focusApp() entered it
  bool hasFocusedEntry_ = false;
  bool capsLock_ = false;
  bool capsDown_ = false;   // Caps Lock key is held down, to ignore auto-repeat presses until release
  bool latinBeforeCaps_ = false;  // Chinese Shift-English (abc) state saved when Caps Lock turned on
  uint32_t shiftDown_ = 0;  // the Shift key pressed alone, until another key comes
  std::chrono::steady_clock::time_point shiftAt_;
  std::chrono::steady_clock::time_point lastKey_;  // or the start, before any
  std::map<Chore, std::function<void()>> chores_;
  std::vector<uint32_t> swallow_;  // releases of keys the core took on press
  std::string commit_;
  bool notice_ = false;
  Readiness notReady_ = Readiness::Ready;  // the popup says so (#275)
  bool warned_ = false;  // said once until the language is ready again
  Field field_ = Field::Text;
  bool fieldLearning_ = true;
  Keys keys_ = Keys::Kana;
  bool landscape_ = false;
  Layout layout_;
};

}  // namespace sebtype
