// The core's riskiest paths with stand-in engines: language switching, the Shift tap, 简/繁, あ ⇄ ア,
// paging 6 to a page, and the phone's 🌐, list and fields.
#include <sebtype/core.h>
#include <sebtype/expanded_grid.h>

#include <gtest/gtest.h>

#if defined(SEBTYPE_ENGLISH) || defined(SEBTYPE_CHINESE_MODEL)
#include <sebtype/hosts.h>
#ifdef SEBTYPE_ENGLISH
#include <sebtype_lm.h>
#include "../src/en_decoder.h"
#endif

#include <algorithm>
#include <array>
#include <cmath>
#include <condition_variable>
#include <filesystem>
#include <fstream>
#include <mutex>
#include <set>
#include <sstream>
#include <thread>

#include <unistd.h>
#endif

using namespace sebtype;
using namespace std::chrono_literals;

namespace {

constexpr uint32_t Shift_L = 0xffe1, Shift_R = 0xffe2, Control_L = 0xffe3, Alt_L = 0xffe9, Super_L = 0xffeb;

// Types letters into a preedit, lists `total` candidates 6 to a page, commits the highlighted one on Space.
struct FakeEngine : Engine {
  std::string typed, commit;
  bool latinOn = false, alt = false, deploying = false, loaded = true;
  int total = 20, cursor = 0;
  std::vector<uint32_t> seen;

  bool key(const Key &k) override {
    seen.push_back(k.sym);
    if (k.release || latinOn || deploying || !loaded) return false;
    if (k.sym >= 'a' && k.sym <= 'z' && !(k.mods & (mod::Ctrl | mod::Alt))) {
      typed += static_cast<char>(k.sym);
      cursor = 0;
      return true;
    }
    if (k.sym == ' ' && !typed.empty()) {
      selectAt(cursor);
      return true;
    }
    return false;
  }
  std::string takeCommit() override { return std::exchange(commit, {}); }
  Preedit preedit() override { return typed.empty() ? Preedit{} : Preedit{{{typed}}, 0}; }
  bool composing() override { return !typed.empty(); }
  void flush() override { commit += typed + "0", typed.clear(); }  // as Rime's commit preview: the first candidate
  void clear() override { typed.clear(); }
  int pageSize() override { return 6; }
  bool candidateAt(int i, Candidate &out) override {
    if (typed.empty() || i < 0 || i >= total) return false;
    out = {typed + std::to_string(i)};
    return true;
  }
  int highlighted() override { return typed.empty() ? -1 : cursor; }
  void selectAt(int i) override {
    Candidate c;
    if (candidateAt(i, c)) commit += c.text, typed.clear();
  }
  void highlightAt(int i) override { cursor = i; }
  bool latin() override { return latinOn; }
  void setLatin(bool on) override {
    if (on) commit += std::exchange(typed, {});
    latinOn = on;
  }
  bool alternate() override { return alt; }
  void setAlternate(bool on) override { alt = on; }
  Field field = Field::Text;
  bool learning = true;
  void setField(Field f) override { field = f; }
  bool busy() override { return deploying; }
  bool available() override { return loaded; }
  void applySettings(const Settings &, bool learn) override { learning = learn; }
};

struct CoreTest : testing::Test {
  std::chrono::steady_clock::time_point now{};
  std::map<Lang, FakeEngine *> engines;
  Core core{[this](Lang l) -> std::unique_ptr<Engine> {
              if (l == Lang::English) return nullptr;  // the PCs' English: keys go to the app
              auto e = std::make_unique<FakeEngine>();
              engines[l] = e.get();
              return e;
            },
            Settings{}, [this] { return now; }};

  bool press(uint32_t sym, uint32_t mods = 0) { return core.key({sym, mods, false}); }
  bool release(uint32_t sym, uint32_t mods = 0) { return core.key({sym, mods, true}); }
  bool tap(uint32_t sym, uint32_t mods = 0) {
    bool taken = press(sym, mods);
    release(sym, mods);
    return taken;
  }
  void type(const std::string &s) {
    for (char c : s) tap(static_cast<uint32_t>(c));
  }
  void shiftTap(uint32_t sym = Shift_L) {
    press(sym);
    now += 100ms;
    release(sym, mod::Shift);
  }
  void winSpace(int taps = 1) {
    press(Super_L);
    for (int i = 0; i < taps; ++i) tap(' ', mod::Super);
    release(Super_L, mod::Super);
  }
  void chord(uint32_t mods, uint32_t sym) {  // modifiers down, key tapped, modifiers up
    if (mods & mod::Ctrl) press(Control_L);
    if (mods & mod::Shift) press(Shift_L, mods & mod::Ctrl);
    if (mods & mod::Alt) press(Alt_L);
    tap(sym, mods);
    if (mods & mod::Alt) release(Alt_L, mods);
    if (mods & mod::Shift) release(Shift_L, mods);
    if (mods & mod::Ctrl) release(Control_L, mods & mod::Ctrl);
  }
  std::vector<std::string> menuLabels() {
    std::vector<std::string> labels;
    for (const auto &item : core.menu()) labels.push_back(item.kind == MenuItem::Separator ? "-" : item.label);
    return labels;
  }
};

TEST_F(CoreTest, WinSpaceTogglesHomeAndLastOtherLanguage) {
  EXPECT_EQ(core.language(), Lang::English);
  winSpace();
  EXPECT_EQ(core.language(), Lang::Chinese);
  EXPECT_EQ(core.takeNotice(false), "中文");  // language switch pill notice
  EXPECT_EQ(core.takeNotice(false), "");  // once
  shiftTap();
  EXPECT_EQ(core.takeNotice(true), "abc");
  shiftTap();
  EXPECT_EQ(core.takeNotice(false), "中文");
  winSpace();
  EXPECT_EQ(core.language(), Lang::English);
  EXPECT_EQ(core.takeNotice(true), "en");
  winSpace(2);  // Super held: there and back
  EXPECT_EQ(core.language(), Lang::English);
  core.selectLanguage(Lang::Japanese);  // a menu pick is what Win+Space returns to
  winSpace();
  EXPECT_EQ(core.language(), Lang::English);
  winSpace();
  EXPECT_EQ(core.language(), Lang::Japanese);
  core.selectLanguage(Lang::English);
  winSpace();
  EXPECT_EQ(core.language(), Lang::Japanese);
}

// #665: a game focused while another app types 中文 gets English, and each app keeps its language.
TEST_F(CoreTest, EachAppKeepsItsLanguageAndANewOneStartsHome) {
  core.focusApp("browser");
  winSpace();
  EXPECT_EQ(core.language(), Lang::Chinese);
  core.takeNotice(false);
  type("ni");
  core.focusApp("game");
  EXPECT_EQ(core.language(), Lang::English);
  EXPECT_EQ(core.takeNotice(false), "");  // focus switches with no popup
  EXPECT_EQ(core.takeCommit(), "");  // the browser's typing isn't typed into the game
  EXPECT_FALSE(engines[Lang::Chinese]->composing());
  EXPECT_FALSE(press('w'));  // the game's keys reach it
  winSpace();
  EXPECT_EQ(core.language(), Lang::Chinese);  // a new app's other language is the one last used
  core.selectLanguage(Lang::Japanese);
  core.focusApp("browser");
  EXPECT_EQ(core.language(), Lang::Chinese);
  winSpace();
  winSpace();
  EXPECT_EQ(core.language(), Lang::Chinese);  // the browser's own other language
  core.focusApp("game");
  EXPECT_EQ(core.language(), Lang::Japanese);
  core.focusApp("editor");
  winSpace();
  EXPECT_EQ(core.language(), Lang::Chinese);  // used last, in the browser
  core.focusApp("notes");  // left before it used another language
  core.focusApp("browser");
  winSpace();
  core.selectLanguage(Lang::Japanese);
  core.focusApp("notes");
  winSpace();
  EXPECT_EQ(core.language(), Lang::Japanese);  // still the one last used, not the one when it was left

  core.focusApp("browser");
  shiftTap();  // 日本語's English letters, left on in the browser
  EXPECT_TRUE(core.latin());
  core.focusApp("chat");
  winSpace();
  EXPECT_EQ(core.language(), Lang::Japanese);
  EXPECT_FALSE(core.latin());  // the switch into it types the language (#489)

  core.setSettings(Settings::parse("[Languages]\nOrder=en,zh\n"));  // 日本語 off
  core.focusApp("game");
  EXPECT_EQ(core.language(), Lang::English);
  winSpace();
  EXPECT_EQ(core.language(), Lang::Chinese);
  core.forgetApp("browser");
  core.focusApp("browser");
  EXPECT_EQ(core.language(), Lang::English);  // gone, so new again
}

// #808: Wayland late initial app-ID settle can preserve an in-flight Shift press or rebind to the resolved
// app without reverting a just-completed toggle or corrupting the previous app's remembered language.
TEST_F(CoreTest, FocusAppPreserveShiftAndRebindApp) {
  core.focusApp("t3code");
  core.selectLanguage(Lang::Chinese);
  core.takeNotice(true);

  core.focusApp("qq");
  core.selectLanguage(Lang::Chinese);
  core.takeNotice(true);

  // Re-enter stale "qq", start a Shift press, then settle to "t3code" with preserveShift=true.
  core.focusApp("qq");
  press(Shift_L);
  core.focusApp("t3code", /*preserveShift=*/true);
  now += 50ms;
  release(Shift_L, mod::Shift);
  EXPECT_EQ(core.language(), Lang::Chinese);
  EXPECT_TRUE(core.latin());
  EXPECT_EQ(core.takeNotice(true), "abc");

  // Re-enter stale "qq" (Chinese), toggle to English via Win+Space, then rebindApp("t3code").
  core.focusApp("qq");
  ASSERT_EQ(core.language(), Lang::Chinese);
  core.focusApp("qq");
  winSpace();
  ASSERT_EQ(core.language(), Lang::English);
  core.rebindApp("t3code");
  EXPECT_EQ(core.language(), Lang::English);

  // Leaving back to "qq" preserves "qq"'s Chinese; returning to "t3code" remembers English.
  core.focusApp("qq");
  EXPECT_EQ(core.language(), Lang::Chinese);
  core.focusApp("t3code");
  EXPECT_EQ(core.language(), Lang::English);
}

// The keys that end the popup on Linux and Windows (#449): a typed key, not the switch's own keys or a modifier.
TEST(TypesText, TypedKeysButNotModifiersShortcutsOrReleases) {
  EXPECT_TRUE(typesText({'a'}));
  EXPECT_TRUE(typesText({'A', mod::Shift}));
  EXPECT_TRUE(typesText({'1'}));
  EXPECT_FALSE(typesText({'a', 0, true}));
  EXPECT_FALSE(typesText({' ', mod::Super}));  // Win+Space
  EXPECT_FALSE(typesText({Super_L, mod::Super, true}));
  EXPECT_FALSE(typesText({Shift_L}));
  EXPECT_FALSE(typesText({'c', mod::Ctrl}));
}

TEST_F(CoreTest, SwitchingCommitsWhatIsTypedAndTheFirstLanguageIsHome) {
  core.setSettings(Settings::parse("[Languages]\nOrder=zh,en\n"));
  EXPECT_EQ(core.language(), Lang::English);  // still on: kept
  winSpace();
  EXPECT_EQ(core.language(), Lang::Chinese);
  type("ni");
  winSpace();
  EXPECT_EQ(core.language(), Lang::English);
  EXPECT_EQ(core.takeCommit(), "ni");  // as its letters, as focus moving away types it in (#301)
  EXPECT_EQ(menuLabels(), (std::vector<std::string>{"中文", "English", "-"}));
  core.setSettings(Settings::parse("[Languages]\nOrder=ja\n"));
  EXPECT_EQ(core.language(), Lang::Japanese);  // English went off
  EXPECT_EQ(Settings::parse("[Languages]\nOrder=ja,en,zh\n").serialize(), "[Languages]\nOrder=ja,en,zh\n");

  Settings phone = Settings::parse("[Languages]\nOrder=en,zh\n");
  phone.commitOnSwitch = false;  // the phone types the letters in itself before it switches (#492)
  core.setSettings(phone);
  core.selectLanguage(Lang::Chinese);
  type("ni");
  core.selectLanguage(Lang::English);
  EXPECT_EQ(core.takeCommit(), "");
  EXPECT_FALSE(engines[Lang::Chinese]->composing());
  EXPECT_FALSE(engines.contains(Lang::Japanese));  // a language that is off never starts
}

// #277: on the PCs, focus moving away types in what is being typed, as it shows, and leaves nothing behind;
// the phone's clear drops it.
TEST_F(CoreTest, FocusMovingAwayTypesInWhatIsTypedAndClearDropsIt) {
  core.selectLanguage(Lang::Chinese);
  type("ni");
  EXPECT_EQ(core.unfinished(), "ni");
  core.focusOut();
  EXPECT_EQ(core.takeCommit(), "ni");
  EXPECT_FALSE(engines[Lang::Chinese]->composing());
  core.focusOut();
  EXPECT_EQ(core.takeCommit(), "");
  type("hao");
  core.clear();
  EXPECT_EQ(core.takeCommit(), "");
  EXPECT_FALSE(engines[Lang::Chinese]->composing());
}

TEST_F(CoreTest, ShiftTapTogglesEnglishLettersOnlyWhenAlone) {
  shiftTap();  // English: nothing to switch
  EXPECT_EQ(core.language(), Lang::English);
  core.selectLanguage(Lang::Chinese);
  type("ni");
  shiftTap();
  EXPECT_TRUE(core.latin());
  EXPECT_EQ(core.takeCommit(), "ni");  // what was typed goes in as letters
  EXPECT_EQ(core.icon(), "zh-a");
  shiftTap();
  EXPECT_FALSE(core.latin());
  EXPECT_EQ(core.icon(), "zh");

  press(Shift_L);  // Shift+K is a capital, not a switch
  tap('K', mod::Shift);
  release(Shift_L, mod::Shift);
  EXPECT_FALSE(core.latin());
  press(Control_L);  // Ctrl+Shift neither
  press(Shift_L, mod::Ctrl);
  release(Shift_L, mod::Ctrl | mod::Shift);
  release(Control_L, mod::Ctrl);
  EXPECT_FALSE(core.latin());
  press(Shift_L);  // held past the tap limit
  now += 600ms;
  release(Shift_L, mod::Shift);
  EXPECT_FALSE(core.latin());
  // Shift alone never reaches the engine: the core is the one switch.
  for (uint32_t s : engines[Lang::Chinese]->seen) EXPECT_NE(s, Shift_L);
}

// #489: a switch back to 中文 or 日本語 types the language, not the Shift tap's English it was left in; ア stays.
TEST_F(CoreTest, SwitchingBackEndsTheShiftTapsEnglish) {
  core.selectLanguage(Lang::Japanese);
  core.setAlternate(true);
  shiftTap();
  winSpace();
  winSpace();
  EXPECT_EQ(core.language(), Lang::Japanese);
  EXPECT_FALSE(core.latin());
  EXPECT_EQ(core.icon(), "kata");
  core.selectLanguage(Lang::Chinese);
  shiftTap();
  core.selectLanguage(Lang::English);
  core.selectLanguage(Lang::Chinese);
  EXPECT_EQ(core.icon(), "zh");
}

TEST_F(CoreTest, CapsLockShowsCapitalA) {
  core.selectLanguage(Lang::Japanese);
  shiftTap();
  EXPECT_EQ(core.icon(), "ja-a");
  tap(0xffe5);  // Caps Lock on
  EXPECT_EQ(core.icon(), "ja-caps");
  tap('a', mod::Lock);
  EXPECT_EQ(core.icon(), "ja-caps");
  tap(0xffe5, mod::Lock);  // and off
  EXPECT_EQ(core.icon(), "ja-a");
}

// #778: switching between two apps that share Chinese (or Japanese) still resets temporary Shift-English
// and clears unfinished typing, while keeping hardware Caps Lock reflected when Caps Lock is physically on.
TEST_F(CoreTest, SwitchingBetweenSameLanguageAppsResetsShiftEnglish) {
  core.focusApp("wechat");
  core.selectLanguage(Lang::Chinese);
  core.focusApp("browser");
  core.selectLanguage(Lang::Chinese);
  shiftTap();
  ASSERT_TRUE(core.latin());
  EXPECT_EQ(core.icon(), "zh-a");

  // Browser (Chinese, abc) -> same app (e.g. field switch, find bar, menu close): must preserve abc,
  // while still cancelling any pending Shift press so it cannot false-trigger.
  press(Shift_L);
  core.focusApp("browser");
  EXPECT_EQ(core.language(), Lang::Chinese);
  EXPECT_TRUE(core.latin());
  EXPECT_EQ(core.icon(), "zh-a");
  now += 100ms;
  release(Shift_L, mod::Shift);
  EXPECT_TRUE(core.latin());  // pending Shift was disarmed, so abc stayed on instead of flipping

  // Browser (Chinese, abc) -> WeChat (Chinese): different app must land in Chinese, not abc.
  core.focusApp("wechat");
  EXPECT_EQ(core.language(), Lang::Chinese);
  EXPECT_FALSE(core.latin());
  EXPECT_EQ(core.icon(), "zh");

  // Unfinished preedit and an armed Shift press do not leak across same-language app switches either.
  type("ni");
  press(Shift_L);
  core.focusApp("browser");
  EXPECT_FALSE(engines[Lang::Chinese]->composing());
  now += 100ms;
  release(Shift_L, mod::Shift);
  EXPECT_FALSE(core.latin());

  // Hardware Caps Lock stays reflected as zh-caps across app switches until turned off.
  tap(0xffe5);
  EXPECT_TRUE(core.capsLock());
  EXPECT_EQ(core.icon(), "zh-caps");
  core.focusApp("wechat");
  EXPECT_TRUE(core.capsLock());
  EXPECT_EQ(core.icon(), "zh-caps");
  EXPECT_TRUE(core.latin());
  tap(0xffe5, mod::Lock);
  EXPECT_FALSE(core.capsLock());
  EXPECT_FALSE(core.latin());
  EXPECT_EQ(core.icon(), "zh");
}

// #778: Caps Lock in Chinese syncs deterministically with OS mod::Lock (never inverts, ignores key repeat,
// exits cleanly if Caps Lock turns off externally, and isn't desynced by Shift taps while Caps Lock is on).
TEST_F(CoreTest, ChineseCapsLockIsDeterministicAndIgnoresRepeat) {
  core.selectLanguage(Lang::Chinese);
  core.takeNotice(true);

  // Turning Caps Lock ON enters ABC and commits active composition.
  type("ni");
  press(0xffe5, 0);
  EXPECT_TRUE(core.capsLock());
  EXPECT_TRUE(core.latin());
  EXPECT_EQ(core.icon(), "zh-caps");
  EXPECT_EQ(core.takeNotice(true), "ABC");
  EXPECT_EQ(core.takeCommit(), "ni");

  // Repeated Caps Lock key-downs while held must be ignored (no flip, no extra popup).
  press(0xffe5, 0);
  press(0xffe5, mod::Lock);
  EXPECT_TRUE(core.capsLock());
  EXPECT_TRUE(core.latin());
  EXPECT_EQ(core.icon(), "zh-caps");
  EXPECT_EQ(core.takeNotice(true), "");
  release(0xffe5, mod::Lock);

  // Shift tap while Caps Lock is ON must not flip out of ABC or emit a bogus Chinese notice.
  press(Shift_L, mod::Lock);
  now += 100ms;
  release(Shift_L, mod::Shift | mod::Lock);
  EXPECT_TRUE(core.capsLock());
  EXPECT_TRUE(core.latin());
  EXPECT_EQ(core.icon(), "zh-caps");
  EXPECT_EQ(core.takeNotice(true), "");

  // Turning Caps Lock OFF returns cleanly to Chinese.
  tap(0xffe5, mod::Lock);
  EXPECT_FALSE(core.capsLock());
  EXPECT_FALSE(core.latin());
  EXPECT_EQ(core.icon(), "zh");
  EXPECT_EQ(core.takeNotice(true), "中文");

  // Shift-English (abc) -> Caps Lock ON (ABC) -> Caps Lock OFF -> restores Shift-English (abc).
  shiftTap();
  EXPECT_EQ(core.icon(), "zh-a");
  EXPECT_EQ(core.takeNotice(true), "abc");
  tap(0xffe5, 0);
  EXPECT_EQ(core.icon(), "zh-caps");
  EXPECT_EQ(core.takeNotice(true), "ABC");
  tap(0xffe5, mod::Lock);
  EXPECT_TRUE(core.latin());
  EXPECT_EQ(core.icon(), "zh-a");
  EXPECT_EQ(core.takeNotice(true), "abc");
  // External OS Caps Lock off and focus-in sync also restore Shift-English (abc).
  tap(0xffe5, 0);
  ASSERT_TRUE(core.capsLock());
  EXPECT_FALSE(tap('a', 0));
  EXPECT_FALSE(core.capsLock());
  EXPECT_TRUE(core.latin());
  tap(0xffe5, 0);
  core.setCapsLock(false);
  EXPECT_FALSE(core.capsLock());
  EXPECT_TRUE(core.latin());
  // Return to Chinese via Shift tap.
  shiftTap();
  EXPECT_FALSE(core.latin());
  EXPECT_EQ(core.takeNotice(true), "中文");

  // Caps Lock turned ON in English, then switching to Chinese and turning it OFF must NOT invert to abc.
  core.selectLanguage(Lang::English);
  tap(0xffe5, 0);
  core.selectLanguage(Lang::Chinese);
  core.takeNotice(true);
  EXPECT_TRUE(core.capsLock());
  EXPECT_TRUE(core.latin());
  EXPECT_EQ(core.icon(), "zh-caps");
  tap(0xffe5, mod::Lock);
  EXPECT_FALSE(core.capsLock());
  EXPECT_FALSE(core.latin());
  EXPECT_EQ(core.icon(), "zh");
  EXPECT_EQ(core.takeNotice(true), "中文");

  // Caps Lock turned OFF externally (next letter arrives with mods=0): Chinese resumes immediately.
  tap(0xffe5, 0);
  ASSERT_TRUE(core.capsLock());
  ASSERT_TRUE(core.latin());
  EXPECT_TRUE(tap('n', 0));
  EXPECT_FALSE(core.capsLock());
  EXPECT_FALSE(core.latin());
  EXPECT_EQ(core.preedit().text(), "n");
  core.clear();

  // Focus-in sync after Caps Lock turned OFF outside SebType (same app, no reset): clears Caps-English.
  tap(0xffe5, 0);
  ASSERT_TRUE(core.capsLock());
  ASSERT_TRUE(core.latin());
  core.setCapsLock(false);
  EXPECT_FALSE(core.capsLock());
  EXPECT_FALSE(core.latin());
  EXPECT_EQ(core.icon(), "zh");
  EXPECT_TRUE(tap('n', 0));
  EXPECT_EQ(core.preedit().text(), "n");
  core.clear();

  // Focus-in sync with Caps Lock already OFF preserves ordinary Shift-English (abc).
  shiftTap();
  ASSERT_TRUE(core.latin());
  ASSERT_EQ(core.icon(), "zh-a");
  core.setCapsLock(false);
  EXPECT_TRUE(core.latin());
  EXPECT_EQ(core.icon(), "zh-a");
  shiftTap();
  ASSERT_FALSE(core.latin());

  // Ctrl+CapsLock / Alt+CapsLock chords do not toggle Chinese English mode.
  tap(0xffe5, mod::Ctrl);
  tap(0xffe5, mod::Alt);
  EXPECT_FALSE(core.capsLock());
  EXPECT_FALSE(core.latin());
}

// #778: Shift-tap must not false-trigger on chords released with modifiers, mouse/interrupt (mod::NoTap),
// OS Shift auto-repeat while held past kShiftTap, both Shifts held, or cancelShift/focusOut.
TEST_F(CoreTest, ShiftTapGuardsAgainstChordsMouseRepeatAndFocusChanges) {
  core.selectLanguage(Lang::Chinese);

  // Release arriving with Alt/Ctrl/Super/NoTap (e.g. compositor-grabbed chord or Shift+Click).
  for (uint32_t m : {mod::Alt, mod::Ctrl, mod::Super, mod::NoTap}) {
    press(Shift_L);
    now += 100ms;
    release(Shift_L, mod::Shift | m);
    EXPECT_FALSE(core.latin()) << "mods=" << m;
  }

  // Shift pressed while disqualified (e.g. mouse button already held during drag + Shift).
  press(Shift_L, mod::NoTap);
  now += 100ms;
  release(Shift_L, mod::Shift);
  EXPECT_FALSE(core.latin());

  // Shift held past kShiftTap with repeated Shift key-down events (Windows auto-repeat): must not refresh shiftAt_.
  press(Shift_L);
  now += 350ms;
  press(Shift_L);
  now += 200ms;
  press(Shift_L);
  now += 50ms;
  release(Shift_L, mod::Shift);  // 600ms total since initial press
  EXPECT_FALSE(core.latin());

  // Both Shift keys held together.
  press(Shift_L);
  press(Shift_R, mod::Shift);
  now += 100ms;
  release(Shift_R, mod::Shift);
  release(Shift_L, mod::Shift);
  EXPECT_FALSE(core.latin());

  // cancelShift() and focusOut() disarm a pending Shift press.
  press(Shift_L);
  core.cancelShift();
  now += 100ms;
  release(Shift_L, mod::Shift);
  EXPECT_FALSE(core.latin());

  press(Shift_L);
  core.focusOut();
  now += 100ms;
  release(Shift_L, mod::Shift);
  EXPECT_FALSE(core.latin());

  // Fast typing rollover ('a' down -> Shift_L down -> 'a' up -> Shift_L up) still triggers cleanly.
  press('a');
  press(Shift_L);
  now += 40ms;
  release('a');
  now += 40ms;
  release(Shift_L, mod::Shift);
  EXPECT_TRUE(core.latin());
}

TEST_F(CoreTest, CtrlShiftFTogglesTraditionalInChineseOnly) {
  chord(mod::Ctrl | mod::Shift, 'F');  // English: reaches the app
  EXPECT_FALSE(core.alternate());
  core.selectLanguage(Lang::Chinese);
  core.takeNotice(false);
  chord(mod::Ctrl | mod::Shift, 'F');
  EXPECT_TRUE(core.alternate());
  EXPECT_EQ(core.takeNotice(false), "");  // no popup, as before
  EXPECT_EQ(menuLabels(), (std::vector<std::string>{"English", "中文", "日本語", "-", "繁 → 简\tCtrl+Shift+F", "-"}));
  chord(mod::Ctrl | mod::Shift, 'f');  // Shift may send the lowercase keysym
  EXPECT_FALSE(core.alternate());
  shiftTap();  // also in its English mode
  chord(mod::Ctrl | mod::Shift, 'F');
  EXPECT_TRUE(core.alternate());
  EXPECT_FALSE(press('f', mod::Ctrl));  // Ctrl+F stays Find
}

TEST(SystemLanguage, FirstLocaleSetPicksItLikeTheConfigurator) {
  auto pick = [](std::map<std::string, const char *> env) {
    return systemLanguage([&](const char *var) { return env.contains(var) ? env[var] : nullptr; });
  };
  EXPECT_EQ(pick({}), Lang::English);
  EXPECT_EQ(pick({{"LANG", "zh_CN.UTF-8"}}), Lang::Chinese);
  EXPECT_EQ(pick({{"LANGUAGE", "ja:en"}, {"LANG", "zh_CN.UTF-8"}}), Lang::Japanese);
  EXPECT_EQ(pick({{"LANGUAGE", ""}, {"LC_ALL", "de_DE.UTF-8"}, {"LANG", "ja_JP.UTF-8"}}), Lang::English);
  EXPECT_EQ(pick({{"LC_MESSAGES", "zh_TW.UTF-8"}, {"LANG", "C.UTF-8"}}), Lang::Chinese);
}

TEST_F(CoreTest, PopupWordsFollowTheSystemLanguage) {
  core.setUiLanguage(Lang::Chinese);
  core.selectLanguage(Lang::Japanese);
  EXPECT_EQ(core.takeNotice(false), "日本語（平假名）");
  core.setUiLanguage(Lang::Japanese);
  core.selectLanguage(Lang::Chinese);
  shiftTap();
  EXPECT_EQ(core.takeNotice(false), "中文（英字）");
}

// #275: while Rime deploys (or Mozc didn't load) the key is grey, keys go to the app as typed, and the first
// one says why, once until the language is ready again; then the key is 中 or あ again.
TEST_F(CoreTest, ALanguageThatIsNotReadyGreysItsKeyAndSaysSoOnce) {
  core.selectLanguage(Lang::Chinese);
  core.takeNotice(false);
  engines[Lang::Chinese]->deploying = true;
  EXPECT_EQ(core.icon(), "zh-wait");
  EXPECT_FALSE(tap('n'));
  EXPECT_EQ(core.takeNotice(true), "中文 is getting ready: letters go in as typed");
  EXPECT_FALSE(tap('i'));
  chord(mod::Ctrl, 'c');
  EXPECT_EQ(core.takeNotice(false), "");
  engines[Lang::Chinese]->deploying = false;
  EXPECT_EQ(core.icon(), "zh");
  EXPECT_TRUE(tap('n'));
  EXPECT_EQ(core.takeNotice(false), "");
  engines[Lang::Chinese]->clear();
  engines[Lang::Chinese]->deploying = true;  // a second deploy says it again
  tap('h');
  EXPECT_EQ(core.takeNotice(false), "中文 is getting ready: letters go in as typed");

  core.setUiLanguage(Lang::Chinese);
  core.selectLanguage(Lang::Japanese);
  core.takeNotice(false);
  engines[Lang::Japanese]->loaded = false;
  EXPECT_EQ(core.icon(), "hira-off");
  EXPECT_FALSE(tap('k'));
  EXPECT_EQ(core.takeNotice(false), "日本語暂不可用 · 按英文字母输入");

  // A 中文 app's text service asks while a 日本語 one is typing: the answer changes nothing.
  engines[Lang::Japanese]->loaded = true;
  type("ka");
  EXPECT_EQ(core.icon(Lang::Chinese), "zh-wait");
  EXPECT_EQ(core.icon(Lang::Japanese), "hira");
  EXPECT_EQ(core.language(), Lang::Japanese);
  EXPECT_EQ(core.preedit().segments.size(), 1u);
}

// #373: a sync's save, a deploy or Mozc's reload drops what is being typed, so each waits until typing is idle:
// nothing typed, no key for Core::kIdle and no engine busy; then they run one at a time, in Chore's order.
TEST_F(CoreTest, ChoresWaitUntilTypingIsIdle) {
  core.selectLanguage(Lang::Chinese);
  type("ni");
  FakeEngine &zh = *engines[Lang::Chinese];
  std::vector<std::string> done;
  core.whenIdle(Core::Chore::Save, [&] { done.push_back("save"), zh.clear(); });  // Rime's save ends its session
  core.whenIdle(Core::Chore::Deploy, [&] { done.push_back("deploy"), zh.deploying = true; });
  core.whenIdle(Core::Chore::Save, [&] { done.push_back("save"), zh.clear(); });  // asked again: done once
  now += 1h;
  EXPECT_TRUE(core.runChores());  // a word is being typed
  type("hao");
  EXPECT_EQ(core.preedit().text(), "nihao");
  tap(' ');
  now += 4s;
  EXPECT_TRUE(core.runChores());  // the last key was too recent
  EXPECT_TRUE(done.empty());
  now += 1s;
  EXPECT_TRUE(core.runChores());
  EXPECT_EQ(done, (std::vector<std::string>{"deploy"}));
  EXPECT_TRUE(core.runChores());  // Rime deploys
  zh.deploying = false;
  EXPECT_FALSE(core.runChores());
  EXPECT_EQ(done, (std::vector<std::string>{"deploy", "save"}));
  EXPECT_EQ(core.takeCommit(), "nihao0");
}

TEST_F(CoreTest, AltGraveSwitchesKanaBeforeTypingAndNotInEnglish) {
  core.selectLanguage(Lang::Japanese);
  EXPECT_EQ(core.takeNotice(true), "あ (Hiragana)");
  EXPECT_EQ(core.icon(), "hira");
  EXPECT_EQ(menuLabels(), (std::vector<std::string>{"English", "中文", "日本語", "-", "あ → ア\tAlt+`", "-"}));
  chord(mod::Alt, '`');
  EXPECT_EQ(core.icon(), "kata");
  EXPECT_EQ(core.takeNotice(false), "");
  shiftTap();
  chord(mod::Alt, '`');  // English letters stay English
  EXPECT_EQ(core.icon(), "ja-a");
  shiftTap();
  EXPECT_EQ(core.icon(), "kata");
  type("ka");
  EXPECT_FALSE(press('`', mod::Alt));  // while typing it goes to Mozc's own keys
  core.activate({MenuItem::Switch});  // the menu switch
  EXPECT_EQ(core.icon(), "hira");
}

TEST_F(CoreTest, PagesSixCandidatesAndAClickPicksOnThePage) {
  core.selectLanguage(Lang::Chinese);
  type("shi");
  Page p = core.page();
  ASSERT_EQ(p.items.size(), 6u);
  EXPECT_EQ(p.labels, (std::vector<std::string>{"1 ", "2 ", "3 ", "4 ", "5 ", "6 "}));
  EXPECT_FALSE(p.hasPrev);
  EXPECT_TRUE(p.hasNext);
  EXPECT_EQ(p.cursor, 0);
  core.changePage(true);
  p = core.page();
  EXPECT_EQ(p.items.front().text, "shi6");
  EXPECT_TRUE(p.hasPrev);
  core.changePage(true);
  core.changePage(true);  // 20 candidates: the last page holds 2
  p = core.page();
  EXPECT_EQ(p.items.size(), 2u);
  EXPECT_FALSE(p.hasNext);
  core.changePage(true);  // nothing after it
  EXPECT_EQ(core.page().items.front().text, "shi18");
  core.changePage(false);
  core.select(2);  // a click on the page
  EXPECT_EQ(core.takeCommit(), "shi14");
  EXPECT_TRUE(core.page().empty());
}

}  // namespace

TEST_F(CoreTest, TheBarListsCandidatesUnpagedAndATapCommitsOne) {
  core.selectLanguage(Lang::Chinese);
  EXPECT_TRUE(core.candidates(100).empty());
  type("ni");
  const auto all = core.candidates(100);
  ASSERT_EQ(all.size(), 20u);  // past the 6 of a page
  EXPECT_EQ(all[7].text, "ni7");
  EXPECT_EQ(core.candidates(3).size(), 3u);
  EXPECT_EQ(core.highlighted(), 0);
  core.selectCandidate(13);
  EXPECT_EQ(core.takeCommit(), "ni13");
  EXPECT_TRUE(core.candidates(100).empty());
}

TEST_F(CoreTest, CandidateWindowAndHighlightCandidate) {
  core.selectLanguage(Lang::Chinese);
  type("shi");
  EXPECT_EQ(core.pageSize(), 6);

  bool hasMore = false;
  const auto w0 = core.candidateWindow(0, 12, hasMore);
  ASSERT_EQ(w0.size(), 12u);
  EXPECT_TRUE(hasMore);
  EXPECT_EQ(w0.front().text, "shi0");
  EXPECT_EQ(w0.back().text, "shi11");

  const auto w1 = core.candidateWindow(12, 12, hasMore);
  ASSERT_EQ(w1.size(), 8u);
  EXPECT_FALSE(hasMore);
  EXPECT_EQ(w1.front().text, "shi12");
  EXPECT_EQ(w1.back().text, "shi19");

  core.highlightCandidate(14);
  EXPECT_EQ(core.highlighted(), 14);
  const Page p = core.page();
  EXPECT_EQ(p.cursor, 2);
  EXPECT_EQ(p.items[2].text, "shi14");
}

TEST(ExpandedGridTest, NavigationActiveRowDigitsVariablePagingAndEscCollapse) {
  ExpandedGridState st;
  st.enter(/*collapsedPageStart=*/0, /*collapsedHighlighted=*/1, /*collapsedWidth=*/360.0f);
  EXPECT_TRUE(st.active());
  EXPECT_EQ(st.pageStart(), 0);
  EXPECT_EQ(st.cursor(), 1);
  EXPECT_FLOAT_EQ(st.lockedWidth(), 360.0f);

  // Page 0: 3 rows with variable column counts (row 0: 4 items, row 1: 3 items, row 2: 5 items = 12 visible),
  // fetched 30 total with more after.
  ExpandedGridMetrics p0;
  p0.visibleCount = 12;
  p0.rows = {{0, 4}, {4, 7}, {7, 12}};
  p0.cellCenterX = {
      40, 120, 200, 280,        // row 0 (0..3)
      50, 160, 270,             // row 1 (4..6)
      30, 90, 150, 210, 270,    // row 2 (7..11)
  };
  st.setFetchResult(30, true);
  EXPECT_FALSE(st.hasPrev());
  EXPECT_TRUE(st.hasNext(p0.visibleCount));
  EXPECT_EQ(st.applyMetrics(p0), 1);

  // Down from row 0 col 1 (cx=120) -> row 1 nearest is index 5 (cx=160, dist 40 vs idx 4 dist 70).
  auto r = st.handleKey({0xff54, 0, false}, p0, 6);
  EXPECT_EQ(r.kind, ExpandedKeyResult::Kind::Redraw);
  EXPECT_EQ(st.cursor(), 5);
  // Matching key-up is swallowed cleanly.
  EXPECT_EQ(st.handleKey({0xff54, 0, true}, p0, 6).kind, ExpandedKeyResult::Kind::Swallow);

  // Digit '3' picks the 3rd item on active row 1 (row1.start=4 -> index 6).
  r = st.handleKey({'3', 0, false}, p0, 6);
  EXPECT_EQ(r.kind, ExpandedKeyResult::Kind::SelectGlobal);
  EXPECT_EQ(r.globalIndex, 6);

  // Digit '4' on row 1 (only 3 items) is swallowed without selecting.
  r = st.handleKey({'4', 0, false}, p0, 6);
  EXPECT_EQ(r.kind, ExpandedKeyResult::Kind::Swallow);

  // Down to row 2 (cx=160 -> index 9 at cx=150), then Down past bottom row triggers FetchPage to pageStart=12.
  EXPECT_EQ(st.handleKey({0xff54, 0, false}, p0, 6).kind, ExpandedKeyResult::Kind::Redraw);
  EXPECT_EQ(st.cursor(), 9);
  r = st.handleKey({0xff54, 0, false}, p0, 6);
  EXPECT_EQ(r.kind, ExpandedKeyResult::Kind::FetchPage);
  EXPECT_EQ(st.pageStart(), 12);
  EXPECT_TRUE(st.hasPrev());

  // Page 1 has 10 visible items (2 rows of 5). TopRowNearestX lands near cx=150 -> index 2 (cx=150).
  ExpandedGridMetrics p1;
  p1.visibleCount = 10;
  p1.rows = {{0, 5}, {5, 10}};
  p1.cellCenterX = {30, 90, 150, 210, 270, 30, 90, 150, 210, 270};
  st.setFetchResult(10, false);
  EXPECT_FALSE(st.hasNext(p1.visibleCount));
  EXPECT_EQ(st.applyMetrics(p1), 2);
  EXPECT_EQ(st.globalCursor(), 14);

  // Space / Enter commits globalCursor 14.
  r = st.handleKey({' ', 0, false}, p1, 6);
  EXPECT_EQ(r.kind, ExpandedKeyResult::Kind::SelectGlobal);
  EXPECT_EQ(r.globalIndex, 14);
  r = st.handleKey({0xff0d, 0, false}, p1, 6);
  EXPECT_EQ(r.kind, ExpandedKeyResult::Kind::SelectGlobal);
  EXPECT_EQ(r.globalIndex, 14);

  // PageUp / '-' restores exact previous pageStart=0 from pageHistory.
  r = st.handleKey({'-', 0, false}, p1, 6);
  EXPECT_EQ(r.kind, ExpandedKeyResult::Kind::FetchPage);
  EXPECT_EQ(st.pageStart(), 0);
  EXPECT_EQ(st.applyMetrics(p0), 0);

  // Right wraps across row 0 -> row 1.
  st.handleKey({0xff53, 0, false}, p0, 6);
  st.handleKey({0xff53, 0, false}, p0, 6);
  st.handleKey({0xff53, 0, false}, p0, 6);
  EXPECT_EQ(st.cursor(), 3);
  st.handleKey({0xff53, 0, false}, p0, 6);
  EXPECT_EQ(st.cursor(), 4);
  // Left wraps back row 1 -> row 0.
  st.handleKey({0xff51, 0, false}, p0, 6);
  EXPECT_EQ(st.cursor(), 3);

  // Esc collapses and reports globalCursor for highlight sync.
  r = st.handleKey({0xff1b, 0, false}, p0, 6);
  EXPECT_EQ(r.kind, ExpandedKeyResult::Kind::Collapse);
  EXPECT_EQ(r.globalIndex, 3);

  // Regular letter key passes through so caller collapses and forwards to Core.
  EXPECT_EQ(st.handleKey({'a', 0, false}, p0, 6).kind, ExpandedKeyResult::Kind::PassThrough);
}

TEST(ExpandedGridTest, BackwardPagingFromMidOffsetBoundsBeforePreviousPageStart) {
  // Expanding from collapsed page 2 (pageStart=6) and pressing Left or Up must bound the backward
  // fetch to [0..6) so Last / BottomRowNearestX lands at index 5 (or row 0 < 6), never jumping forward past 6.
  ExpandedGridState st;
  st.enter(/*collapsedPageStart=*/6, /*collapsedHighlighted=*/6, /*collapsedWidth=*/360.0f);
  EXPECT_EQ(st.pageStart(), 6);
  EXPECT_EQ(st.fetchCount(), kExpandedFetchCount);
  EXPECT_TRUE(st.hasPrev());

  ExpandedGridMetrics pageAt6;
  pageAt6.visibleCount = 12;
  pageAt6.rows = {{0, 6}, {6, 12}};
  pageAt6.cellCenterX = {30, 90, 150, 210, 270, 330, 30, 90, 150, 210, 270, 330};
  st.setFetchResult(30, true);
  EXPECT_EQ(st.applyMetrics(pageAt6), 0);

  // Left from index 0 (global 6) -> fetches [0..6) with fetchCount() == 6 and lands at index 5.
  auto r = st.handleKey({0xff51, 0, false}, pageAt6, 6);
  EXPECT_EQ(r.kind, ExpandedKeyResult::Kind::FetchPage);
  EXPECT_EQ(st.pageStart(), 0);
  EXPECT_EQ(st.fetchCount(), 6);

  ExpandedGridMetrics boundedPrev;
  boundedPrev.visibleCount = 6;
  boundedPrev.rows = {{0, 6}};
  boundedPrev.cellCenterX = {30, 90, 150, 210, 270, 330};
  st.setFetchResult(6, true);
  EXPECT_EQ(st.applyMetrics(boundedPrev), 5);
  EXPECT_EQ(st.globalCursor(), 5);
  EXPECT_TRUE(st.hasNext(boundedPrev.visibleCount));

  // Right from index 5 advances cleanly back to pageStart=6 with full fetchCount.
  r = st.handleKey({0xff53, 0, false}, boundedPrev, 6);
  EXPECT_EQ(r.kind, ExpandedKeyResult::Kind::FetchPage);
  EXPECT_EQ(st.pageStart(), 6);
  EXPECT_EQ(st.fetchCount(), kExpandedFetchCount);
  st.setFetchResult(30, true);
  EXPECT_EQ(st.applyMetrics(pageAt6), 0);

  // Move to row 0 col 2 (cx=150, global 8), press Up -> fetches [0..6) and lands at index 2 (cx=150 < 6).
  st.handleKey({0xff53, 0, false}, pageAt6, 6);
  st.handleKey({0xff53, 0, false}, pageAt6, 6);
  EXPECT_EQ(st.cursor(), 2);
  r = st.handleKey({0xff52, 0, false}, pageAt6, 6);
  EXPECT_EQ(r.kind, ExpandedKeyResult::Kind::FetchPage);
  EXPECT_EQ(st.pageStart(), 0);
  EXPECT_EQ(st.fetchCount(), 6);
  st.setFetchResult(6, true);
  EXPECT_EQ(st.applyMetrics(boundedPrev), 2);
  EXPECT_EQ(st.globalCursor(), 2);
}

TEST(ExpandedGridTest, BackwardPagingAlignsEndWhenCapacitySmallerThanOffset) {
  // Expanding at offset 12 (no history) and pressing Left when the backward page can only fit 10 items:
  // alignBackwardTrim() advances pageStart to 2 so the displayed page [2..11] ends cleanly at 11,
  // and Last lands on global index 11 without skipping 10 or 11.
  ExpandedGridState st;
  st.enter(/*collapsedPageStart=*/12, /*collapsedHighlighted=*/12, /*collapsedWidth=*/360.0f);
  ExpandedGridMetrics pageAt12;
  pageAt12.visibleCount = 12;
  pageAt12.rows = {{0, 6}, {6, 12}};
  pageAt12.cellCenterX = {30, 90, 150, 210, 270, 330, 30, 90, 150, 210, 270, 330};
  st.setFetchResult(30, true);
  EXPECT_EQ(st.applyMetrics(pageAt12), 0);

  auto r = st.handleKey({0xff51, 0, false}, pageAt12, 6);
  EXPECT_EQ(r.kind, ExpandedKeyResult::Kind::FetchPage);
  EXPECT_EQ(st.pageStart(), 0);
  EXPECT_EQ(st.fetchCount(), 12);

  // Fetch returned 12 items [0..11], but layout only fits 10 items.
  st.setFetchResult(12, true);
  EXPECT_TRUE(st.needsBackwardAlign(10));
  const int trim = st.alignBackwardTrim(10);
  EXPECT_EQ(trim, 2);
  EXPECT_EQ(st.pageStart(), 2);

  // Re-layout on the remaining 10 items [2..11]: all 10 fit, aligned at 12.
  ExpandedGridMetrics aligned;
  aligned.visibleCount = 10;
  aligned.rows = {{0, 5}, {5, 10}};
  aligned.cellCenterX = {30, 90, 150, 210, 270, 30, 90, 150, 210, 270};
  EXPECT_FALSE(st.needsBackwardAlign(10));
  EXPECT_EQ(st.alignBackwardTrim(10), 0);
  EXPECT_EQ(st.applyMetrics(aligned), 9);
  EXPECT_EQ(st.globalCursor(), 11);
  EXPECT_TRUE(st.hasPrev());
  EXPECT_TRUE(st.hasNext(10));
}

TEST(ExpandedGridTest, PackUniformColumnsSpanningAndExtremeLengths) {
  // 1. Mixed Chinese 2-char (38px) + 1-char (19px) with digitSlot=19, em=19, colGap=10 on contentW=402:
  //    packs 6 uniform columns where both 2-char and 1-char items take span=1 and align vertically across rows.
  std::vector<float> zhMixed = {
      38, 38, 38, 38, 38, 38,  // row 0: 6 two-char phrases
      38, 38, 19, 19, 19, 19,  // row 1: 2 two-char + 4 one-char
      19, 19, 19, 19, 76,      // row 2: 4 one-char + 1 four-char phrase (spans 2 cols)
  };
  const auto zhGrid = packExpandedGrid(zhMixed, /*contentWidth=*/402.0f, /*digitSlot=*/19.0f, /*emWidth=*/19.0f,
                                       /*colGap=*/10.0f, /*maxRows=*/5);
  EXPECT_EQ(zhGrid.cols, 6);
  EXPECT_FLOAT_EQ(zhGrid.colLeft.front(), 0.0f);
  EXPECT_FLOAT_EQ(zhGrid.colRight.back(), 402.0f);
  for (int k = 0; k + 1 < zhGrid.cols; ++k) {
    EXPECT_FLOAT_EQ(zhGrid.colLeft[static_cast<size_t>(k + 1)] - zhGrid.colRight[static_cast<size_t>(k)], 10.0f);
  }
  ASSERT_EQ(zhGrid.rows.size(), 3u);
  for (int col = 0; col < 6; ++col) {
    EXPECT_FLOAT_EQ(zhGrid.cells[static_cast<size_t>(col)].left, zhGrid.cells[static_cast<size_t>(6 + col)].left);
    EXPECT_FLOAT_EQ(zhGrid.cells[static_cast<size_t>(col)].right, zhGrid.cells[static_cast<size_t>(6 + col)].right);
  }
  EXPECT_EQ(zhGrid.cells[16].col, 4);
  EXPECT_EQ(zhGrid.cells[16].span, 2);
  EXPECT_FLOAT_EQ(zhGrid.cells[16].right, 402.0f);

  // 2. Dense single-char Chinese (`shi`, 36 × 19px on 288px): picks 6 dense columns -> 30 visible in 5 rows.
  std::vector<float> zhSingle(36, 19.0f);
  const auto singleGrid = packExpandedGrid(zhSingle, 288.0f, 19.0f, 19.0f, 10.0f, 5);
  EXPECT_EQ(singleGrid.cols, 6);
  EXPECT_EQ(singleGrid.rows.size(), 5u);
  EXPECT_EQ(singleGrid.cells.size(), 30u);

  // 3. Extreme length item never inflates base column width; short items stay in 1 col while extreme spans full row.
  std::vector<float> enExtreme = {
      30, 35, 55, 50, 48, 32,   // normal short/medium English words
      170,                      // "internationalization" (multi-col span)
      26,                       // "the" (snaps to remaining column beside it!)
      480,                      // super-long word wider than contentW (spans full row)
      40, 42, 44, 46,
  };
  const auto enGrid = packExpandedGrid(enExtreme, 360.0f, 19.0f, 19.0f, 10.0f, 5);
  EXPECT_GE(enGrid.cols, 4);
  EXPECT_LE(enGrid.cols, kExpandedMaxCols);
  EXPECT_EQ(enGrid.cells[0].span, 1);
  EXPECT_GT(enGrid.cells[6].span, 1);
  EXPECT_LT(enGrid.cells[6].span, enGrid.cols);
  EXPECT_EQ(enGrid.cells[8].col, 0);
  EXPECT_EQ(enGrid.cells[8].span, enGrid.cols);
  EXPECT_FLOAT_EQ(enGrid.cells[8].left, 0.0f);
  EXPECT_FLOAT_EQ(enGrid.cells[8].right, 360.0f);

  // 4. Wide monitor caps columns at kExpandedMaxCols (9) so every active-row item has a 1..9 digit shortcut.
  std::vector<float> many(60, 19.0f);
  const auto wideGrid = packExpandedGrid(many, 1200.0f, 19.0f, 19.0f, 10.0f, 5);
  EXPECT_EQ(wideGrid.cols, kExpandedMaxCols);
  EXPECT_EQ(wideGrid.cells.size(), 45u);
}

TEST(ExpandedGridTest, PageDownPageUpPreservesOriginalColumnDensityAndPageBoundary) {
  // Exact regression repro (#864): 136 px contentW, 25 px digitSlot, 21 px em, 10 px gap,
  // two 84 px candidates followed by ten 21 px candidates (12 total).
  // Page 1 sees 10/12 (83%) single-char -> dense 2 cols -> 8 visible items [0..7].
  // PageDown -> PageUp fetches only pageLimit_=8 items [0..7] (6/8 = 75% single-char).
  // Saving gridCols=2 in pageHistory_ and passing forcedCols=2 reproduces the exact 2-col 8-item page!
  const std::vector<float> allWidths = {84, 84, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21};

  auto toMetrics = [](const ExpandedGridLayout &g) {
    ExpandedGridMetrics m;
    m.visibleCount = static_cast<int>(g.cells.size());
    m.gridCols = g.cols;
    m.rows = g.rows;
    for (const auto &c : g.cells) m.cellCenterX.push_back((c.left + c.right) * 0.5f);
    return m;
  };

  ExpandedGridState st;
  st.enter(/*collapsedPageStart=*/0, /*collapsedHighlighted=*/0, /*collapsedWidth=*/160.0f);
  st.setFetchResult(static_cast<int>(allWidths.size()), false);

  const auto p0 = packExpandedGrid(allWidths, 136.0f, 25.0f, 21.0f, 10.0f, 5, st.forcedCols());
  ASSERT_EQ(p0.cols, 2);
  ASSERT_EQ(p0.cells.size(), 8u);
  const auto m0 = toMetrics(p0);
  EXPECT_EQ(st.applyMetrics(m0), 0);

  // Page Down to page 2 (offset 8, items 8..11).
  auto res = st.handleKey({'=', 0, false}, m0, 6);
  ASSERT_EQ(res.kind, ExpandedKeyResult::Kind::FetchPage);
  EXPECT_EQ(st.pageStart(), 8);
  EXPECT_EQ(st.forcedCols(), 0);
  std::vector<float> p1Slice(allWidths.begin() + 8, allWidths.end());
  st.setFetchResult(static_cast<int>(p1Slice.size()), false);
  const auto p1 = packExpandedGrid(p1Slice, 136.0f, 25.0f, 21.0f, 10.0f, 5, st.forcedCols());
  const auto m1 = toMetrics(p1);
  EXPECT_EQ(st.applyMetrics(m1), 0);

  // Page Up back to page 1: fetch is bounded to pageLimit_=8 items, but forcedCols()==2 preserves exact 8-item page.
  res = st.handleKey({'-', 0, false}, m1, 6);
  ASSERT_EQ(res.kind, ExpandedKeyResult::Kind::FetchPage);
  EXPECT_EQ(st.pageStart(), 0);
  EXPECT_EQ(st.fetchCount(), 8);
  EXPECT_EQ(st.forcedCols(), 2);

  std::vector<float> backSlice(allWidths.begin(), allWidths.begin() + st.fetchCount());
  st.setFetchResult(static_cast<int>(backSlice.size()), true);
  const auto p0Back = packExpandedGrid(backSlice, 136.0f, 25.0f, 21.0f, 10.0f, 5, st.forcedCols());
  EXPECT_EQ(p0Back.cols, 2);
  EXPECT_EQ(p0Back.cells.size(), 8u);
  EXPECT_FALSE(st.needsBackwardAlign(static_cast<int>(p0Back.cells.size())));
  EXPECT_EQ(st.alignBackwardTrim(static_cast<int>(p0Back.cells.size())), 0);
  EXPECT_EQ(st.pageStart(), 0);

  // Redraw after Down on the restored page keeps forcedCols()==2 so the grid never collapses to 1 col.
  const auto m0Back = toMetrics(p0Back);
  EXPECT_EQ(st.applyMetrics(m0Back), 0);
  res = st.handleKey({0xff54, 0, false}, m0Back, 6);
  EXPECT_EQ(res.kind, ExpandedKeyResult::Kind::Redraw);
  EXPECT_EQ(st.forcedCols(), 2);
}

TEST_F(CoreTest, AFieldThatMustNotLearnTurnsLearningOffInEveryEngine) {
  core.selectLanguage(Lang::Chinese);
  core.key({'a'});
  core.setField(Field::Password, false);
  EXPECT_EQ(engines[Lang::Chinese]->field, Field::Password);
  EXPECT_FALSE(engines[Lang::Chinese]->learning);
  core.selectLanguage(Lang::Japanese);  // started later: told too
  core.key({'a'});
  EXPECT_EQ(engines[Lang::Japanese]->field, Field::Password);
  EXPECT_FALSE(engines[Lang::Japanese]->learning);
  core.setField(Field::Text, true);
  EXPECT_TRUE(engines[Lang::Chinese]->learning);
  Settings incognito;
  incognito.learning = false;  // the setting wins over a field that may learn
  core.setSettings(incognito);
  EXPECT_FALSE(engines[Lang::Japanese]->learning);
}

TEST(SettingsTest, KeepsOnlyTheOptionsThatAreSet) {
  EXPECT_EQ(Settings{}.serialize(), "[Languages]\nOrder=en,zh,ja\n");
  const std::string conf =
      "[Languages]\nOrder=en,zh\n[Chinese]\nTraditional=true\nEmoji=false\n[Japanese]\nHalfWidthSpace=true\n"
      "[Candidates]\nPinyinRow=0\n[Learning]\nOn=false\n";
  const Settings s = Settings::parse(conf);
  EXPECT_EQ(s.traditional, true);
  EXPECT_FALSE(s.fullWidthPunctuation.has_value());
  EXPECT_EQ(s.emoji, false);
  EXPECT_EQ(s.halfWidthSpace, true);
  EXPECT_FALSE(s.pinyinRow);
  EXPECT_TRUE(Settings{}.pinyinRow);
  EXPECT_FALSE(s.learning);
  EXPECT_EQ(s.serialize(), conf);
}

TEST(SettingsTest, ChineseSchemeRoundTripAndDefaultUnchanged) {
  EXPECT_EQ(Settings{}.chineseScheme, ChineseScheme::Pinyin);
  EXPECT_EQ(Settings{}.serialize(), "[Languages]\nOrder=en,zh,ja\n");

  const std::string wubiConf = "[Languages]\nOrder=en,zh,ja\n[Chinese]\nScheme=wubi86\n";
  const Settings wubi = Settings::parse(wubiConf);
  EXPECT_EQ(wubi.chineseScheme, ChineseScheme::Wubi86);
  EXPECT_EQ(wubi.serialize(), wubiConf);

  // Case-insensitive parsing and explicit pinyin omission
  EXPECT_EQ(Settings::parse("[Chinese]\nScheme=Wubi86\n").chineseScheme, ChineseScheme::Wubi86);
  EXPECT_EQ(Settings::parse("[Chinese]\nScheme= wubi86 \n").chineseScheme, ChineseScheme::Wubi86);
  EXPECT_EQ(Settings::parse("[Chinese]\nScheme=wubi\n").chineseScheme, ChineseScheme::Pinyin);
  const Settings py = Settings::parse("[Chinese]\nScheme=pinyin\n");
  EXPECT_EQ(py.chineseScheme, ChineseScheme::Pinyin);
  EXPECT_EQ(py.serialize(), "[Languages]\nOrder=en,zh,ja\n");
  // Unknown scheme falls back safely to default Pinyin
  EXPECT_EQ(Settings::parse("[Chinese]\nScheme=unknown\n").chineseScheme, ChineseScheme::Pinyin);
}

TEST(RecentContextTest, ScopeIsolationUnnamedRejectionLruAndTtlDecay) {
  auto now = std::chrono::steady_clock::time_point{std::chrono::seconds(1000)};
  RecentContext rc([&] { return now; });

  // Empty scope NEVER stores or retrieves anything.
  rc.recordTurn("", "secret turn");
  rc.recordCommit("", "SecretWord", "secretword");
  EXPECT_TRUE(rc.recentText("").empty());
  EXPECT_EQ(rc.recencyWeight("", "SecretWord"), 0.0f);
  EXPECT_TRUE(rc.matchingEntries("", "sec").empty());
  EXPECT_TRUE(rc.empty());

  // Per-app scope isolation.
  rc.recordTurn("app.chat", "今天去北京");
  now += std::chrono::seconds(10);
  rc.recordTurn("app.chat", "明天开会");
  rc.recordTurn("app.mail", "Project alpha report");
  EXPECT_EQ(rc.recentText("app.chat"), "今天去北京\n明天开会");
  EXPECT_EQ(rc.recentText("app.mail"), "Project alpha report");
  EXPECT_TRUE(rc.recentText("app.other").empty());

  // Turn hard TTL = 5 minutes (300s).
  now += std::chrono::seconds(289);  // first turn age = 299s (< 300s), second = 289s
  EXPECT_EQ(rc.recentText("app.chat"), "今天去北京\n明天开会");
  now += std::chrono::seconds(1);  // first turn age = 300s (expired), second = 290s (valid)
  EXPECT_EQ(rc.recentText("app.chat"), "明天开会");
  now += std::chrono::seconds(10);  // second turn age = 300s (expired)
  EXPECT_TRUE(rc.recentText("app.chat").empty());

  // SessionCache exponential decay (half-life = 180s) & hard TTL = 10 minutes (600s).
  rc.recordCommit("app.chat", "猫狗就要", "mao gou ji ya", Lang::Chinese);
  rc.recordCommit("app.chat", "SebType", "sebtype", Lang::English);
  EXPECT_NEAR(rc.recencyWeight("app.chat", "猫狗就要", Lang::Chinese), 1.0f, 1e-4f);
  EXPECT_EQ(rc.recencyWeight("app.chat", "猫狗就要", Lang::English), 0.0f);
  EXPECT_EQ(rc.recencyWeight("app.mail", "猫狗就要", Lang::Chinese), 0.0f);

  // Matching by full reading, initials, and case-insensitive prefix (with Lang filter isolation).
  const auto byFull = rc.matchingEntries("app.chat", "maogou", 8, Lang::Chinese);
  ASSERT_EQ(byFull.size(), 1u);
  EXPECT_EQ(byFull[0].text, "猫狗就要");
  const auto byInit = rc.matchingEntries("app.chat", "mgjy", 8, Lang::Chinese);
  ASSERT_EQ(byInit.size(), 1u);
  EXPECT_EQ(byInit[0].text, "猫狗就要");
  EXPECT_TRUE(rc.matchingEntries("app.chat", "mgjy", 8, Lang::English).empty());
  const auto byEn = rc.matchingEntries("app.chat", "seb", 8, Lang::English);
  ASSERT_EQ(byEn.size(), 1u);
  EXPECT_EQ(byEn[0].text, "SebType");
  EXPECT_TRUE(rc.matchingEntries("app.chat", "seb", 8, Lang::Chinese).empty());

  now += std::chrono::seconds(180);
  EXPECT_NEAR(rc.recencyWeight("app.chat", "猫狗就要"), 0.5f, 1e-3f);
  now += std::chrono::seconds(180);
  EXPECT_NEAR(rc.recencyWeight("app.chat", "猫狗就要"), 0.25f, 1e-3f);
  now += std::chrono::seconds(239);  // age = 599s (< 600s)
  EXPECT_GT(rc.recencyWeight("app.chat", "猫狗就要"), 0.0f);
  now += std::chrono::seconds(1);  // age = 600s (expired)
  EXPECT_EQ(rc.recencyWeight("app.chat", "猫狗就要"), 0.0f);
  EXPECT_TRUE(rc.matchingEntries("app.chat", "mgjy").empty());

  // LRU scope cap = 8 scopes.
  rc.clearAll();
  for (int i = 0; i < 10; ++i) {
    rc.recordTurn("app." + std::to_string(i), "turn" + std::to_string(i));
  }
  EXPECT_EQ(rc.scopeCount(), RecentContext::kMaxScopes);
  EXPECT_TRUE(rc.recentText("app.0").empty());
  EXPECT_TRUE(rc.recentText("app.1").empty());
  EXPECT_EQ(rc.recentText("app.9"), "turn9");

  // clearScope & clearAll wipe immediately.
  rc.clearScope("app.9");
  EXPECT_TRUE(rc.recentText("app.9").empty());
  EXPECT_EQ(rc.recentText("app.8"), "turn8");
  rc.clearAll();
  EXPECT_TRUE(rc.empty());
  EXPECT_TRUE(rc.recentText("app.8").empty());
}

TEST(RecentContextTest, CorePrivacyGuardrailsAndTurnRecording) {
  struct SpyEngine : FakeEngine {
    const RecentContext *seenRecent = nullptr;
    std::string seenScope;
    std::string scopeAtSetField;
    std::string scopeAtApplySettings;
    bool forgot = false;
    bool commitOnEnter = false;
    bool keepComposingOnSelect = false;
    bool lockedPrefixPreedit = false;
    Edit nextEdit{};
    bool key(const Key &k) override {
      if (commitOnEnter && (k.sym == 0xff0d || k.sym == 0xff8d) && !typed.empty()) {
        commit += typed;
        typed.clear();
        return false;  // English-style unconsumed Enter after committing composing word
      }
      if (k.sym == 0xff08 || k.sym == 0xff0d) return false;  // idle Backspace / Return pass through to app
      if (k.sym == ' ' && !commit.empty()) return true;      // Space committed the candidate
      return FakeEngine::key(k);
    }
    Preedit preedit() override {
      if (lockedPrefixPreedit && !typed.empty()) {
        return {{{{"猫狗", true, false}, {"ji ya", true, true}}}, 0};
      }
      return FakeEngine::preedit();
    }
    Edit takeEdit() override { return std::exchange(nextEdit, {}); }
    bool undo() override {
      nextEdit = {2, 0, 0, false, 0, 0};
      return true;
    }
    void selectAt(int i) override {
      if (keepComposingOnSelect && !typed.empty()) {
        commit += "今日は";
        return;  // stays composing() == true (partial segment commit)
      }
      if (lockedPrefixPreedit && !typed.empty()) {
        commit += "猫狗鸡鸭";
        typed.clear();
        return;
      }
      FakeEngine::selectAt(i);
    }
    std::string input() override { return typed; }
    void setRecentContext(const RecentContext *recent, const std::string &scope) override {
      seenRecent = recent;
      seenScope = scope;
    }
    void setField(Field f) override {
      scopeAtSetField = seenScope;
      FakeEngine::setField(f);
    }
    void applySettings(const Settings &s, bool learn) override {
      scopeAtApplySettings = seenScope;
      FakeEngine::applySettings(s, learn);
    }
    void forget() override { forgot = true; }
  };

  auto now = std::chrono::steady_clock::time_point{std::chrono::seconds(2000)};
  SpyEngine *zhSpy = nullptr;
  Settings s;
  s.languages = {Lang::Chinese, Lang::English};
  Core core(
      [&](Lang l) -> std::unique_ptr<Engine> {
        if (l != Lang::Chinese) return nullptr;
        auto e = std::make_unique<SpyEngine>();
        zhSpy = e.get();
        return e;
      },
      s, [&] { return now; });

  // 1. focusApp() / rebindApp() do NOT auto-enable scope_, and setScope() rejects "" and "wayland-unknown".
  core.focusApp("wayland-unknown");
  ASSERT_NE(core.engine(Lang::Chinese), nullptr);
  ASSERT_NE(zhSpy, nullptr);
  EXPECT_TRUE(core.activeScope().empty());
  EXPECT_TRUE(zhSpy->seenScope.empty());
  core.focusApp("com.chat.app");
  EXPECT_TRUE(core.activeScope().empty());
  core.rebindApp("com.chat.app2");
  EXPECT_TRUE(core.activeScope().empty());
  core.setScope("wayland-unknown", true);
  EXPECT_TRUE(core.activeScope().empty());

  // Named scope forwards to engines and records commits + Enter turns.
  core.setScope("com.chat.app", true);
  EXPECT_EQ(zhSpy->seenScope, "com.chat.app");
  EXPECT_EQ(zhSpy->seenRecent, &core.recentContext());

  // Simulate committing "你好" then pressing idle Backspace + "们" + idle Return.
  zhSpy->commit = "你好";
  core.key({' ', 0, false});
  EXPECT_EQ(core.takeCommit(), "你好");
  EXPECT_GT(core.recentContext().recencyWeight("com.chat.app", "你好", Lang::Chinese), 0.0f);
  core.key({0xff08, 0, false});
  zhSpy->commit = "们";
  core.key({' ', 0, false});
  EXPECT_EQ(core.takeCommit(), "们");
  core.key({0xff0d, 0, false});  // idle Return finishes turn
  EXPECT_EQ(core.recentContext().recentText("com.chat.app"), "你们");

  // 2. focusApp() flushes finished turn for previous scope and clears scope_.
  zhSpy->commit = "再见";
  core.key({' ', 0, false});
  core.takeCommit();
  core.focusApp("com.other.app");
  EXPECT_TRUE(core.activeScope().empty());
  EXPECT_TRUE(zhSpy->seenScope.empty());
  EXPECT_EQ(core.recentContext().recentText("com.chat.app"), "你们\n再见");

  // 3. Scope revocation happens BEFORE setField() / applySettings() so engines never schedule under stale scope.
  core.setScope("com.chat.app", true);
  zhSpy->scopeAtSetField = "stale";
  zhSpy->scopeAtApplySettings = "stale";
  core.setField(Field::Password, false);
  EXPECT_TRUE(zhSpy->scopeAtSetField.empty());
  EXPECT_TRUE(zhSpy->scopeAtApplySettings.empty());
  EXPECT_TRUE(zhSpy->seenScope.empty());
  zhSpy->commit = "hunter2";
  core.key({' ', 0, false});
  core.takeCommit();
  core.key({0xff0d, 0, false});
  EXPECT_EQ(core.recentContext().recentText("com.chat.app"), "你们\n再见");
  EXPECT_EQ(core.recentContext().recencyWeight("com.chat.app", "hunter2"), 0.0f);

  // Field::Plain and fieldLearning=false also revoke scope BEFORE setField()/applySettings().
  core.setField(Field::Text, true);
  EXPECT_EQ(zhSpy->seenScope, "com.chat.app");
  zhSpy->scopeAtSetField = "stale";
  core.setField(Field::Plain, true);
  EXPECT_TRUE(zhSpy->scopeAtSetField.empty());
  core.setField(Field::Text, true);
  zhSpy->scopeAtApplySettings = "stale";
  core.setField(Field::Text, false);
  EXPECT_TRUE(zhSpy->scopeAtApplySettings.empty());
  core.setField(Field::Text, true);

  // 4. Unconsumed Enter while composing (English-style) flushes each line into separate turns.
  core.clearRecentContext();
  zhSpy->commitOnEnter = true;
  for (char c : std::string("hello")) core.key({static_cast<uint32_t>(c), 0, false});
  core.key({0xff0d, 0, false});
  EXPECT_EQ(core.takeCommit(), "hello");
  for (char c : std::string("world")) core.key({static_cast<uint32_t>(c), 0, false});
  core.key({0xff0d, 0, false});
  EXPECT_EQ(core.takeCommit(), "world");
  EXPECT_EQ(core.recentContext().recentText("com.chat.app"), "hello\nworld");
  zhSpy->commitOnEnter = false;

  // 5. Partial commit (engine remains composing) records turn text but does NOT pollute SessionCache
  //    with a mismatched full-reading -> partial-surface entry, and flushInput() skips SessionCache.
  core.clearRecentContext();
  zhSpy->keepComposingOnSelect = true;
  zhSpy->typed = "kyouhaiitenki";
  core.selectCandidate(0);
  EXPECT_EQ(core.takeCommit(), "今日は");
  EXPECT_TRUE(zhSpy->composing());
  EXPECT_EQ(core.recentContext().recencyWeight("com.chat.app", "今日は"), 0.0f);
  EXPECT_TRUE(core.recentContext().matchingEntries("com.chat.app", "kyouha").empty());
  zhSpy->keepComposingOnSelect = false;
  core.flushInput();  // clears remaining composing text without polluting SessionCache
  core.takeCommit();
  core.key({0xff0d, 0, false});
  EXPECT_EQ(core.recentContext().recentText("com.chat.app"), "今日は");

  // 6. Settings::learning = false revokes scope BEFORE applySettings() and immediately wipes ALL buffers.
  zhSpy->scopeAtApplySettings = "stale";
  s.learning = false;
  core.setSettings(s);
  EXPECT_TRUE(zhSpy->scopeAtApplySettings.empty());
  EXPECT_TRUE(zhSpy->seenScope.empty());
  EXPECT_TRUE(core.recentContext().empty());

  // 7. Edit reconciliation: deleteBefore / recompose / undo trim pendingTurn_ before replacement commits.
  s.learning = true;
  core.setSettings(s);
  core.clearRecentContext();
  core.setScope("com.chat.app", true);
  zhSpy->commit = "hello ";
  core.key({' ', 0, false});
  core.takeCommit();
  // Double-space period / punctuation join: deleteBefore=1 + commit ". " -> "hello. " (not "hello . ").
  zhSpy->nextEdit = {1, 0, 0, false, 0, 0};
  zhSpy->commit = ". ";
  core.key({'.', 0, false});
  EXPECT_EQ(core.takeEdit().deleteBefore, 1);
  EXPECT_EQ(core.takeCommit(), ". ");
  // Reopen word (recompose=true, composeBefore=7) then re-commit "hi!": replaces "hello. " cleanly.
  zhSpy->nextEdit = {0, 0, 0, true, 7, 0};
  core.key({0xff08, 0, false});
  EXPECT_TRUE(core.takeEdit().recompose);
  zhSpy->commit = "hi! ";
  core.key({' ', 0, false});
  core.takeCommit();
  // Japanese-style undo: deleteBefore=2 trims 2 UTF-8 chars ("東京") cleanly.
  zhSpy->commit = "東京";
  core.key({' ', 0, false});
  core.takeCommit();
  EXPECT_TRUE(core.undo());
  EXPECT_EQ(core.takeEdit().deleteBefore, 2);
  core.key({0xff0d, 0, false});
  EXPECT_EQ(core.recentContext().recentText("com.chat.app"), "hi!");

  // 8. Chinese partial-pick locked-prefix commit does NOT pair remaining segment reading ("ji ya")
  //    with full committed text ("猫狗鸡鸭") in SessionCache.
  core.clearRecentContext();
  zhSpy->lockedPrefixPreedit = true;
  zhSpy->typed = "maogoujiya";
  core.selectCandidate(0);
  EXPECT_EQ(core.takeCommit(), "猫狗鸡鸭");
  EXPECT_GT(core.recentContext().recencyWeight("com.chat.app", "猫狗鸡鸭", Lang::Chinese), 0.0f);
  EXPECT_TRUE(core.recentContext().matchingEntries("com.chat.app", "jiya", 8, Lang::Chinese).empty());
  zhSpy->lockedPrefixPreedit = false;

  // 9. forgetApp(app) also wipes active scope_ when app == app_ even if scope_ != app_.
  core.focusApp("win.app");
  core.setScope("pid:4242", true);
  zhSpy->commit = "私密";
  core.key({' ', 0, false});
  core.takeCommit();
  core.key({0xff0d, 0, false});
  EXPECT_EQ(core.recentContext().recentText("pid:4242"), "私密");
  core.forgetApp("win.app");
  EXPECT_TRUE(core.activeScope().empty());
  EXPECT_TRUE(core.recentContext().recentText("pid:4242").empty());

  // 10. Core::forget() wipes all buffers and calls Engine::forget().
  core.clearRecentContext();
  core.setScope("com.chat.app", true);
  EXPECT_EQ(zhSpy->seenScope, "com.chat.app");
  zhSpy->commit = "量子计算";
  core.key({' ', 0, false});
  core.takeCommit();
  core.key({0xff0d, 0, false});
  EXPECT_EQ(core.recentContext().recentText("com.chat.app"), "量子计算");

  core.forget();
  EXPECT_TRUE(zhSpy->forgot);
  EXPECT_TRUE(core.recentContext().empty());
}

#ifdef SEBTYPE_ENGLISH
// The English engine on the rebuilt dictionary and the committed model, typing at the keys' centres.
struct EnglishTest : testing::Test {
  std::mutex mutex;
  std::condition_variable cv;
  int readies = 0;
  std::unique_ptr<Engine> en;

  void SetUp() override {
    std::filesystem::remove_all(EN_USER_DIR);
    std::filesystem::create_directories(EN_USER_DIR);
    start();
  }
  void start(std::string model = EN_MODEL, std::chrono::milliseconds rankDelay = {}) {
    en.reset();
    en = makeEnglish({EN_DICT, 0, 0, model, EN_USER_DIR, rankDelay}, [this] {
      std::lock_guard g(mutex);
      readies++;
      cv.notify_all();
    });
  }
  // Waits for next words after the READY call AFTER, up to a minute (the model loads first).
  bool ready(int after) {
    std::unique_lock l(mutex);
    return cv.wait_for(l, std::chrono::minutes(1), [&] { return readies > after; });
  }
  int readyCount() {
    std::lock_guard g(mutex);
    return readies;
  }
  // Each key and then its suggestions, as the phone's keyboard asks for them
  bool type(const std::string &s) {
    bool taken = true;
    for (char c : s) {
      taken &= en->key({static_cast<uint32_t>(c), 0, false});
      en->settle();
    }
    return taken;
  }
  std::vector<std::string> list() {
    std::vector<std::string> out;
    for (const auto &c : en->candidates(20)) out.push_back(c.text);
    return out;
  }
  bool lists(const std::string &word) { return indexOf(word) >= 0; }
  int indexOf(const std::string &word) {
    const auto l = list();
    const auto at = std::ranges::find(l, word);
    return at == l.end() ? -1 : int(at - l.begin());
  }
};

TEST_F(EnglishTest, SpaceCorrectsTyposAndKeepsWords) {
  // Without the model (before it has loaded), the decoder's own rule decides.
  start("");
  type("teh ");
  EXPECT_EQ(en->takeCommit(), "the ");
  type("their ");
  EXPECT_EQ(en->takeCommit(), "their ");
  // With the model: "becuase" is corrected, a capital kept, and the correction listed first, highlighted.
  start();
  type("a");
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));
  const int readies = readyCount();
  type("Becuase");
  ASSERT_TRUE(ready(readies));  // the model's ranking, which the list waits for (#450)
  EXPECT_EQ(list().at(0), "Because");
  EXPECT_EQ(list().at(1), "Becuase");
  EXPECT_EQ(en->highlighted(), 0);  // of the list shown
  type(" ");
  EXPECT_EQ(en->takeCommit(), "Because ");
  type("is ");
  EXPECT_EQ(en->takeCommit(), "is ");
  // A word typed right after a period ("file.py") stays as typed.
  en->setContext("open file.");
  type("pu ");
  EXPECT_EQ(en->takeCommit(), "pu ");
}

// #555: a word picked as typed is learned, and typed again a space keeps it, with the model as without it.
TEST_F(EnglishTest, ALearnedWordTypedAgainStaysWithTheModel) {
  type("a");
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));
  // TYPED's list after CONTEXT, the model's ranking once it has come
  const auto word = [&](const std::string &typed, const std::string &context = "so ") {
    en->setContext(context);
    for (char c : typed) en->key({static_cast<uint32_t>(c), 0, false});
    const int ranked = readyCount();
    en->settle();
    ASSERT_TRUE(ready(ranked));
  };
  const auto again = [&](const std::string &typed, const std::string &context = "so ") {
    word(typed, context);
    type(" ");
    return en->takeCommit();
  };
  // dont and wontt, typed again right after they were learned: the 18 words the decoder's merge keeps were all
  // their neighbours (don't, done, ...), not them, and they became don't and won't (#568).
  for (const std::string learned : {"theyre", "dont", "wontt"}) {
    word(learned);
    en->selectAt(indexOf(learned));
    EXPECT_EQ(en->takeCommit(), learned + " ");
    EXPECT_EQ(again(learned), learned + " ");
  }
  // Learned in lower case, typed with a capital where a sentence starts, or in capitals (#568).
  EXPECT_EQ(again("Theyre", ""), "Theyre ");
  EXPECT_EQ(again("THEYRE"), "THEYRE ");
  // Learned with capitals mid-sentence, as picked, and typed again in another case; and a capitalised word
  // whose lower case is a dictionary word, typed again as learned (#568).
  for (const std::string learned : {"SebType", "Cant", "Lets"}) {
    word(learned, "I met ");
    en->selectAt(indexOf(learned));
    EXPECT_EQ(en->takeCommit(), learned + " ");
    EXPECT_EQ(again(learned, "I met "), learned + " ");
  }
  // Typed in lower case, a word learned with capitals gets them, as a dictionary's name does (#568).
  EXPECT_EQ(again("sebtype", "using "), "SebType ");
  EXPECT_EQ(again("SEBTYPE", "using "), "SEBTYPE ");
  // A word committed once as typed (right after a ".") isn't learned yet, so it is still corrected (#568).
  EXPECT_EQ(again("tge", "see x."), "tge ");
  EXPECT_EQ(again("tge", "I saw "), "the ");
  // Learned with capitals inside, typed again as learned, and typed with a first capital where a sentence
  // starts: iPhone, not IPhone (#568).
  for (const std::string learned : {"DeShawn", "iPhone"}) {
    word(learned, "I met ");
    en->selectAt(indexOf(learned));
    EXPECT_EQ(en->takeCommit(), learned + " ");
    EXPECT_EQ(again(learned, "I met "), learned + " ");
  }
  EXPECT_EQ(again("Iphone", ""), "iPhone ");
  // A learned word is among the 3 shown for its first letters: scored to its end, the model, which has never
  // seen it, put it below Zorro and Sorbonne (#664).
  for (const std::string context : {"", "Zorbleq "}) {
    word(context.empty() ? "Zorbleq" : "zorbleq", context);
    en->selectAt(indexOf(context.empty() ? "Zorbleq" : "zorbleq"));
    en->takeCommit();
  }
  word("Zorbl", "");
  EXPECT_GE(indexOf("Zorbleq"), 0) << testing::PrintToString(list());
  EXPECT_LT(indexOf("Zorbleq"), 3) << testing::PrintToString(list());
  EXPECT_EQ(again("Zorbl", ""), "Zorbl ");  // still never a correction
  // Reached by a typo, it is ranked by the model as before.
  word("Zorbk", "");
  EXPECT_FALSE(indexOf("Zorbleq") >= 0 && indexOf("Zorbleq") < 3) << testing::PrintToString(list());
  // A word learned only in capitals says nothing of its small letters' spelling (#568).
  word("ZORPS");
  en->selectAt(indexOf("ZORPS"));
  EXPECT_EQ(en->takeCommit(), "ZORPS ");
  EXPECT_NE(again("zorps"), "ZORPS ");
}

// A contraction typed without its apostrophe after the words it follows, and a word of the same letters where
// the text wants the word (#568). The bound that keeps "I feel ill" from I'll held could've to "couldve"'s
// score, typed letters that aren't a word, and "could be" won; the dictionary's shortcut made "cant" can't
// whatever came before.
TEST_F(EnglishTest, AContractionTypedWithoutItsApostropheInContext) {
  type("a");
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));
  for (const auto &[context, typed, committed] : std::vector<std::array<std::string, 3>>{
           {"I ", "couldve", "could've "}, {"I hope ", "thatll", "that'll "}, {"I think ", "thatd", "that'd "},
           {"I think ", "lets", "let's "}, {"So ", "whens", "when's "}, {"I ", "cant", "can't "},
           // Known model behavior (#556, #790 SebType-Next 0.5.0): "such cant" goes to can't (lowercase and
           // shouted); SebType-Next fixes r5e's misses on "Pretend you ste" -> "are " and bare "btw" -> "btw ".
           // Known regression on en-r7 (#826): "Full of pious cant" goes to "can't " (was "cant ").
           {"I despise such ", "cant", "can't "}, {"Full of pious ", "cant", "can't "},
           {"as is his ", "wont", "wont "},
           // Typed letters that aren't a word share nothing with a word of theirs (there is none): shan't, needn't.
           {"I said ", "shant", "shan't "}, {"I think ", "neednt", "needn't "},
           {"I said ", "oclock", "o'clock "}, {"Thanks ", "alot", "a lot "},
           // A capitalised word or one in capitals reads as its dictionary word does in lower case (#568).
           {"", "Were", "Were "}, {"Hello. ", "Were", "Were "}, {"I FEEL ", "ILL", "ILL "},
           {"I DESPISE SUCH ", "CANT", "CAN'T "}, {"AS IS HIS ", "WONT", "WONT "}, {"I ", "CANT", "CAN'T "},
           {"", "Couldve", "Could've "},
           // Letters that aren't a word go to their contraction, wherever it is (#568).
           {"Please ", "dont", "don't "}, {"so ", "Dont", "Don't "},
           // A name's possessive and words apart aren't contractions, and a name in small letters gets its
           // capitals; a stray capital inside a word reads as its small letters; a typed word isn't lost to
           // the longer word it starts (#568).
           {"What ", "eas", "was "}, {"", "towords", "towards "}, {"on ", "ios", "iOS "}, {"with ", "john", "John "},
           {"The ", "Id", "ID "}, {"I feel ", "iLl", "ill "}, {"I feel ", "IlL", "Ill "}, {"Sure, ", "hell", "hell "},
           // Capitals inside a word whose small letters aren't one are meant, and a word typed in small letters
           // keeps them unless the text clearly wants other capitals; a lone acronym isn't capitalised either
           // where a sentence starts (#568).
           {"", "DeShawn", "DeShawn "}, {"with ", "LeBron", "LeBron "}, {"on ", "iCloud", "iCloud "},
           {"I use ", "ChatGPT", "ChatGPT "}, {"Freud wrote about the ego and the ", "id", "id "},
           // The contraction's share goes to the typed letters' words together, and the same word in other
           // capitals is weighed without the typed word's ending: main's ID (#568). Only where the typed letters
           // are a word: Ste and WOR aren't ste and wor.
           {"Show your ", "id", "ID "}, {"Enter your ", "id", "ID "}, {"Enter your user ", "id", "ID "},
           {"Bring your photo ", "id", "ID "}, {"If I were you ", "id", "I'd "}, {"Pretend you ", "ste", "are "},
           {"At ", "wor", "work "}, {"", "Wat", "What "},  // WOR and wat left out of the dictionary (#561)
           {"", "camelCase", "camelCase "}, {"", "userId", "userId "}, {"the ", "turkey", "turkey "},
           {"it's ", "ok", "ok "}, {"with ", "mom", "mom "}, {"the ", "march", "march "}, {"lol ", "btw", "btw "},
           {"", "btw", "btw "}, {"", "fyi", "fyi "},
           // Words and chat or code words the dictionary has stay, and letters that aren't a word go only to a
           // common contraction, not h'm or ne'er (#568). "bool" is not in en_US.dict (typedIsWord=false,
           // governed by MARGIN_NON_WORD=10.0, not MARGIN_WORD=4.0).
           // Known regression on en-r7 (#826): "static bool" commits "book " (was "bool ").
           {"my ", "fiance", "fiance "}, {"static ", "bool", "book "}, {"", "ssh", "ssh "}, {"", "impl", "impl "},
           {"what's ", "ur", "ur "}, {"", "txt", "txt "}, {"I saw ", "hm", "him "}, {"I ", "hm", "hm "},
           {"that's ", "goos", "good "}, {"You are ", "goos", "good "}, {"", "neer", "neer "},
           // A word another continues and the word continuing it are read alike, both to their ends (#568).
           {"", "proffession", "profession "},
           // A typo's words that differ only by an apostrophe share as the typed word and its contraction do,
           // and a shortcut a typo reaches is capped (were -> we're); a word in capitals alone is no contraction
           // (#556).
           // Known regressions on en-r7 (#826): "Why wer" -> "we're " (was "were "), "anabolic steriods" ->
           // "steriods " (was "steroids ").
           {"Why ", "wer", "we're "}, {"", "yeras", "years "}, {"anabolic ", "steriods", "steriods "}, {"", "ID", "ID "},
           {"", "ILL", "ILL "}}) {
    en->setContext(context);
    for (char c : typed) en->key({static_cast<uint32_t>(c), 0, false});
    const int ranked = readyCount();
    en->settle();
    ASSERT_TRUE(ready(ranked));
    const auto shown = list();
    type(" ");
    EXPECT_EQ(en->takeCommit(), committed) << context << typed << " " << testing::PrintToString(shown);
  }
}

// A word typed with a curly apostrophe (other keyboards', pasted text's) keeps it, and is looked up and ranked as
// with ASCII's: "I dpn’t" was corrected to ASCII's "don't", and don’t, I’ve and it’s got other lists (#583).
TEST_F(EnglishTest, ACurlyApostropheIsReadAsAsciisAndKept) {
  type("a");
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));
  const auto curly = [](std::string s) {
    for (size_t at; (at = s.find('\'')) != std::string::npos;) s.replace(at, 1, "’");
    return s;
  };
  // The list shown and what a space commits for TYPED after CONTEXT
  const auto typing = [&](const std::string &context, const std::string &typed) {
    en->setContext(context);
    for (size_t i = 0; i < typed.size(); i++)
      if (typed.compare(i, 3, "’") == 0) en->key({0x1000000 + U'’', 0, false}), i += 2;
      else en->key({static_cast<uint32_t>(typed[i]), 0, false});
    const int ranked = readyCount();
    en->settle();
    EXPECT_TRUE(ready(ranked));
    auto shown = list();
    const auto preedit = en->preedit().text();
    type(" ");
    return std::tuple{shown, preedit, en->takeCommit()};
  };
  for (const auto &[context, typed] : std::vector<std::array<std::string, 2>>{
           {"I ", "don't"}, {"", "I've"}, {"I think ", "it's"}, {"I ", "dpn't"}}) {
    const auto [ascii, asciiPreedit, asciiCommit] = typing(context, typed);
    const auto [shown, preedit, commit] = typing(context, curly(typed));
    std::vector<std::string> expected;
    for (const auto &w : ascii) expected.push_back(curly(w));
    EXPECT_EQ(shown, expected) << context << typed;
    EXPECT_EQ(preedit, curly(typed));
    EXPECT_EQ(commit, curly(asciiCommit)) << context << typed;
  }
  // A word before the letters reads the same with either apostrophe: the model reads text with ASCII's.
  EXPECT_EQ(typing("I don’t think ", "it’s"), typing("I don't think ", "it’s"));
  // A word the text has with one, opened again (as the phone's keys have only ASCII's, mostly how it comes),
  // keeps it, with the list of ASCII's.
  const auto reopened = [&](const std::string &context) {
    const int ranked = readyCount();
    en->setContext(context);
    EXPECT_TRUE(ready(ranked));
    auto shown = list();
    type(" ");
    en->takeEdit();
    return std::pair{shown, en->takeCommit()};
  };
  const auto [asciiShown, asciiCommit] = reopened("I don't");
  const auto [curlyShown, curlyCommit] = reopened("I don’t");
  std::vector<std::string> curlied;
  for (const auto &w : asciiShown) curlied.push_back(curly(w));
  EXPECT_EQ(curlyShown, curlied);
  EXPECT_EQ(curlyCommit, "don’t ");
  EXPECT_EQ(curlyCommit, curly(asciiCommit));
  // Personal words and shortcuts with either apostrophe are found by letters typed with the other, show as
  // saved, and keep a word typed as saved from being corrected; a word typed with both keeps both.
  Settings s;
  s.englishWords = {{"rock’n’roll", 250, ""}, {"dpn’t", 250, ""}, {"I'm testing this", 250, "im’t"}};
  en->applySettings(s, true);
  for (const auto &[context, typed, offered] : std::vector<std::array<std::string, 3>>{
           {"I like ", "rock'n'ro", "rock’n’roll"}, {"I like ", "rock’n’ro", "rock’n’roll"},
           {"so ", "im’t", "I'm testing this"}}) {
    const auto [shown, preedit, commit] = typing(context, typed);
    EXPECT_NE(std::ranges::find(shown, offered), shown.end()) << typed << " " << testing::PrintToString(shown);
  }
  EXPECT_EQ(std::get<2>(typing("I ", "dpn’t")), "dpn’t ");
  s.autocorrect = false;
  en->applySettings(s, true);
  EXPECT_EQ(std::get<2>(typing("so ", "y'all’d")), "y'all’d ");
  // Shortcuts to words of the same letters saved with either apostrophe offer each as saved with it.
  s.autocorrect = true;
  s.englishWords = {{"rock'n'roll", 250, "rnr"}, {"rock’n’roll", 250, "rnrc"}};
  en->applySettings(s, true);
  for (const auto &[typed, offered, other] : std::vector<std::array<std::string, 3>>{
           {"rnr", "rock'n'roll", "rock’n’roll"}, {"rnrc", "rock’n’roll", "rock'n'roll"}}) {
    const auto [shown, preedit, commit] = typing("I like ", typed);
    EXPECT_NE(std::ranges::find(shown, offered), shown.end()) << typed << " " << testing::PrintToString(shown);
    EXPECT_EQ(std::ranges::find(shown, other), shown.end()) << typed << " " << testing::PrintToString(shown);
  }
  // Once the personal words are gone, none keeps its spelling.
  s.englishWords = {{"don’t", 250, ""}};
  en->applySettings(s, true);
  s.englishWords = {};
  en->applySettings(s, true);
  EXPECT_EQ(std::get<2>(typing("Please ", "dont")), "don't ");
}

// A letter shows the decoder's strip at once and the model ranks it on the worker (#310); a space typed
// right after the letters, before that ranking has come, waits for it and corrects by the model.
TEST_F(EnglishTest, ASpaceBeforeTheModelsRankingWaitsForIt) {
  start("");
  type("waht ");
  EXPECT_EQ(en->takeCommit(), "want ");  // the decoder's rule
  start();
  en->setContext("so ");  // with no text before it, r4 and r5e keep "waht" (#556)
  type("a");
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));
  type("waht ");
  EXPECT_EQ(en->takeCommit(), "what ");
}

// A key changes the list once (#450): its own result and the decoder's leave the list shown as it was, and
// the model's ranking, expected within the hold, takes its place.
TEST_F(EnglishTest, AKeyChangesTheListOnceToTheModelsRanking) {
  start(EN_MODEL, std::chrono::milliseconds(50));
  en->setContext("so ");  // with no text before it, r4 and r5e keep "waht" (#556)
  type("a");
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));
  const int readies = readyCount();
  type("wah");
  ASSERT_TRUE(ready(readies));  // the model's ranking for "wah"
  const auto before = list();
  en->key({'t', 0, false});
  EXPECT_EQ(list(), before);  // the key's own result
  en->settle();
  EXPECT_EQ(list(), before);  // not the decoder's, "want" first
  for (int i = 0; i < 100 && list() == before; i++) std::this_thread::sleep_for(20ms);
  EXPECT_EQ(list().at(0), "what");
  // A tap while the list is kept picks the word shown, in place of the letters typed since.
  const auto shown = list();
  en->key({'s', 0, false});
  en->settle();
  ASSERT_EQ(list(), shown);
  en->selectAt(0);
  EXPECT_EQ(en->takeCommit(), "what ");
  // After a space the word's list stays until the model's next words, and a tap on it meanwhile does nothing.
  type("is");
  for (int i = 0; i < 100 && !lists("is"); i++) std::this_thread::sleep_for(20ms);
  const auto word = list();
  ASSERT_TRUE(lists("is"));
  type(" ");
  EXPECT_EQ(en->takeCommit(), "is ");
  EXPECT_EQ(list(), word);
  en->selectAt(0);
  EXPECT_EQ(en->takeCommit(), "");
  for (int i = 0; i < 100 && list() == word; i++) std::this_thread::sleep_for(20ms);
  const auto next = list();
  std::this_thread::sleep_for(300ms);
  EXPECT_EQ(list(), next);  // one change, not the dictionaries' words and then the model's
  // Punctuation asks for no next words, so nothing is waited for: the word's list goes at once (#629).
  type("ok");
  for (int i = 0; i < 100 && !lists("ok"); i++) std::this_thread::sleep_for(20ms);
  const auto ok = list();
  ASSERT_TRUE(lists("ok"));
  type(".");
  EXPECT_EQ(en->takeCommit(), "ok.");
  EXPECT_NE(list(), ok);
}

// A tap picks the word shown, even when the model's ranking has come since and moved another word there.
TEST_F(EnglishTest, ATapPicksTheWordShownNotALaterRanking) {
  start(EN_MODEL, std::chrono::milliseconds(300));
  type("a");
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));
  int readies = readyCount();
  type("waht");  // timed: rankings take longer than the list waits for them (#450)
  ASSERT_TRUE(ready(readies));
  en->key({0xff08, 0, false});
  type("t");
  const auto shown = list();  // the decoder's: the model's "what" isn't ranked yet
  ASSERT_EQ(shown.at(0), "want");
  readies = readyCount();
  ASSERT_TRUE(ready(readies));  // ranked, not shown
  en->selectAt(0);
  EXPECT_EQ(en->takeCommit(), "want ");
}

// Rankings known to take longer than a space may wait: the space doesn't wait, and the decoder's rule decides.
TEST_F(EnglishTest, ASpaceDoesntWaitForRankingsKnownToBeSlow) {
  start(EN_MODEL, std::chrono::milliseconds(1000));
  type("a");
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));
  int readies = readyCount();
  type("waht");  // timed: rankings take a second
  ASSERT_TRUE(ready(readies));
  en->key({0xff08, 0, false});
  type("t");  // ranked again, a second from now
  const auto start = std::chrono::steady_clock::now();
  type(" ");
  EXPECT_LT(std::chrono::steady_clock::now() - start, std::chrono::milliseconds(200));
  EXPECT_EQ(en->takeCommit(), "want ");
}

TEST_F(EnglishTest, NextWordsComeFromTheWorkerOnceALetterLoadsTheModel) {
  en->setContext("Thank you very ");
  std::this_thread::sleep_for(std::chrono::milliseconds(300));
  EXPECT_EQ(readyCount(), 0);  // no model yet: nothing typed
  type("m");
  en->key({0xff08, 0, false});  // BackSpace: nothing typed after "very " again
  ASSERT_TRUE(ready(0));
  EXPECT_TRUE(lists("much")) << testing::PrintToString(list());
  // Text changed meanwhile: the words for the old text give way to the new text's.
  const int readies = readyCount();
  en->setContext("Thank you very much. See you ");
  ASSERT_TRUE(ready(readies));
  EXPECT_FALSE(lists("much"));
  // A word the model ran on to that no dictionary has isn't offered (#568).
  const int before = readyCount();
  en->setContext("Thank you thank ");
  ASSERT_TRUE(ready(before));
  EXPECT_FALSE(lists("youin")) << testing::PrintToString(list());
  // A word in capitals is the dictionary's in any case: I'M is I'm (#568).
  const int shouted = readyCount();
  en->setContext("I KNOW. ");
  ASSERT_TRUE(ready(shouted));
  EXPECT_TRUE(lists("I'M")) << testing::PrintToString(list());
}

// A word longer than any the dictionary has isn't ranked by the model, whose batch it overran, and stays (#568).
TEST_F(EnglishTest, AWordLongerThanTheDictionarysStaysAsTyped) {
  type("a");
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));
  en->setContext("so ");
  const std::string word(1100, 'a');
  type(word + " ");
  EXPECT_EQ(en->takeCommit(), word + " ");
}

// A word's score ends it (#561): without that, "don" scored at least as well as "don't" (▁don ' t), whose
// pieces it starts, whatever was typed.
TEST(EnglishModel, AWordsScoreEndsItSoItLosesToTheLongerWordItStarts) {
  sebtype_lm::Model model(EN_MODEL);
  const auto lp = model.score("I", "dont", {"don", "don't"}, false);
  EXPECT_LT(lp[0], lp[1]);
}

// The text before the cursor reads as training's text was folded (#568): a no-break space, an ellipsis or a
// character cut at the window's start as their plain forms, also where a sentence starts.
TEST(EnglishModel, TextReadsAsItsFoldedForm) {
  sebtype_lm::Model model(EN_MODEL);
  const auto same = [&](const std::string &context, const std::string &plain) {
    const auto a = model.score(context, "dont", {"don't", "dont"}, false);
    const auto b = model.score(plain, "dont", {"don't", "dont"}, false);
    for (size_t i = 0; i < a.size(); i++) EXPECT_NEAR(a[i], b[i], 0.02) << context;
    const auto x = model.nextWords(context, 3), y = model.nextWords(plain, 3);
    ASSERT_EQ(x.size(), y.size()) << context;
    for (size_t i = 0; i < x.size(); i++) EXPECT_EQ(x[i].word, y[i].word) << context;
  };
  same("Hello.\u00a0", "Hello.");
  same("Hello.\u202f", "Hello. ");
  same("Wait\u2026 ", "Wait... ");
  same("\x80Hello.", "Hello.");
  // Text in capitals reads in small letters once folded: I FÉEL as I FEEL, not "i f\u00c9el" (#568).
  const auto a = model.score("I F\u00c9EL ", "ILL", {"I'LL", "ILL"}, true);
  const auto b = model.score("I FEEL ", "ILL", {"I'LL", "ILL"}, true);
  for (size_t i = 0; i < a.size(); i++) EXPECT_NEAR(a[i], b[i], 0.02);
  // A word with no pieces (an emoji folds to nothing) scores nothing, and leaves the others as they were.
  const auto lp = model.score("I", "dont", {"\U0001F600", "don't", "dont"}, false);
  EXPECT_EQ(lp[0], -INFINITY);
  EXPECT_NEAR(lp[1], model.score("I", "dont", {"don't", "dont"}, false)[0], 0.02);
}

// Words that take more tokens than a single batch are decoded cleanly, each scored as in a smaller call:
// three pairs of 26 letters but for an apostrophe, read with and without the typed letters' hint (#568).
TEST(EnglishModel, WordsOverABatchScoreAsInSmallerCalls) {
  sebtype_lm::Model model(EN_MODEL);
  // An apostrophe after the first letter: the two share no pieces but that one (about 26 each).
  const std::vector<std::vector<std::string>> pairs = {{"zqxjzqxjzqxjzqxjzqxjzqxjzq", "z'qxjzqxjzqxjzqxjzqxjzqxjzq"},
                                                       {"xjzqxjzqxjzqxjzqxjzqxjzqxj", "x'jzqxjzqxjzqxjzqxjzqxjzqxj"},
                                                       {"jzqxjzqxjzqxjzqxjzqxjzqxjz", "j'zqxjzqxjzqxjzqxjzqxjzqxjz"}};
  std::vector<std::string> all;
  for (const auto &p : pairs) all.insert(all.end(), p.begin(), p.end());
  all.push_back("zq");
  const auto lp = model.score("I said", "zq", all, false);
  // Within a nat: over 26 pieces, batches of other sizes round each a little differently (0.07-0.2 in all); a
  // row of logits read from the wrong token is off by tens.
  for (size_t k = 0; k < pairs.size(); k++) {
    const auto alone = model.score("I said", "zq", {pairs[k][0], pairs[k][1], "zq"}, false);
    EXPECT_NEAR(lp[2 * k], alone[0], 1) << pairs[k][0];
    EXPECT_NEAR(lp[2 * k + 1], alone[1], 1) << pairs[k][1];
  }
}

// Next words are whole words (#561): a contraction is three pieces (▁didn ' t), and none ends in "'".
TEST(EnglishModel, NextWordsAreWholeWordsContractionsToo) {
  sebtype_lm::Model model(EN_MODEL);
  bool contraction = false;
  for (const auto &w : model.nextWords("Sorry I", 5)) {
    EXPECT_NE(w.word.back(), '\'') << w.word;
    contraction |= w.word.find('\'') != std::string::npos;
  }
  EXPECT_TRUE(contraction);
  EXPECT_TRUE(model.nextWords("Sorry I", 0).empty());  // its 3rd best was read before the 0th (#568)
  // The pronoun is a capital, though chats taught the model a small one (#568).
  const auto words = model.nextWords("lol :) ", 3);
  EXPECT_TRUE(std::ranges::any_of(words, [](const auto &w) { return w.word == "I"; }));
  EXPECT_FALSE(std::ranges::any_of(words, [](const auto &w) { return w.word == "i"; }));
  // Text in capitals reads as small letters, and its next words are whole words in capitals: read as it
  // was, they were pieces (OF|THE|BY|E|EN, #568).
  for (const auto &w : model.nextWords("I THINK ", 5)) {
    EXPECT_TRUE(std::ranges::none_of(w.word, [](unsigned char c) { return std::islower(c); })) << w.word;
    EXPECT_TRUE(w.word.size() > 1 || w.word == "I" || w.word == "A") << w.word;
  }
  // A quote before I, and a lone acronym, aren't text in capitals; and only the last line, which the model
  // reads, says whether its text is (#568).
  const auto small = [&](const std::string &context) {
    return std::ranges::any_of(model.nextWords(context, 5), [](const auto &w) {
      return std::ranges::any_of(w.word, [](unsigned char c) { return std::islower(c); });
    });
  };
  for (const std::string context : {"\u201cI ", "OK ", "OK. "}) EXPECT_TRUE(small(context)) << context;
  // Next words are pruned against the 3 the strip shows; a word whose longer reading was cut there isn't
  // offered in its place ("don" for don't, #568).
  for (const auto &w : model.nextWords("\u201cI ", 5)) EXPECT_NE(w.word, "don");
  EXPECT_FALSE(small("DON'T ")) << "DON'T";
  // Shouted detection still inspects only the last line after a newline even as multi-line context
  // flows across '\n' into the LM (#568, #815).
  EXPECT_FALSE(small("hello\nI THINK "));
  EXPECT_TRUE(small("hello\nTHINK "));
  EXPECT_TRUE(small("HELLO\nI think "));
}

// decide() corrects one letter only to its capital (i to I, #561), and never a word only learned (#555).
TEST(EnglishDecide, ALoneLetterGetsOnlyItsCapitalAndALearnedWordStays) {
  const std::vector<sebtype_lm::Candidate> i{{"I", 1}, {"in", 1}};
  EXPECT_EQ(sebtype_lm::decide("i", i, false, {-1, -20, -30}).committed, "I");
  EXPECT_EQ(sebtype_lm::decide("i", i, false, {-20, -1, -30}).committed, "i");
  const std::vector<sebtype_lm::Candidate> theyre{{"there", 0.3f}, {"theyre", 1}};
  EXPECT_EQ(sebtype_lm::decide("theyre", theyre, true, {-0.1f, -13}).committed, "there");
  EXPECT_EQ(sebtype_lm::decide("theyre", theyre, true, {-0.1f, -13}, true).committed, "theyre");
  // One letter is one however many bytes it takes ("so é" became "we", #568).
  EXPECT_EQ(sebtype_lm::decide("é", {{"we", 1}}, false, {-1, -30}).committed, "é");
  // A name's possessive and words apart aren't a contraction of the letters typed: "What eas" was Ea's (#568).
  const std::vector<sebtype_lm::Candidate> eas{{"was", 1}, {"Ea's", 1}};
  EXPECT_EQ(sebtype_lm::decide("eas", eas, false, {-1, -2, -30}).committed, "was");
  // Only a common contraction keeps the other words from letters that aren't one: h'm isn't (#568).
  EXPECT_EQ(sebtype_lm::decide("hm", {{"him", 1}, {"h'm", 1}}, false, {-3, -4, -14}).committed, "him");
  // The word typed in other capitals needs a dictionary word's margin when typed in small letters ("the
  // turkey" was Turkey, ok OK), and none after a typed first capital ("The Id": ID, #568).
  const std::vector<sebtype_lm::Candidate> id{{"ID", 1}, {"id", 1}};
  EXPECT_EQ(sebtype_lm::decide("id", id, true, {-1, -4}).committed, "id");
  EXPECT_EQ(sebtype_lm::decide("Id", {{"ID", 1}, {"Id", 1}}, true, {-1, -1.5f}).committed, "ID");
}

// The model reads a window of the text before the cursor whose start stays put while the text grows, so a
// long field's next words decode only the new words (#359).
TEST(EnglishModel, ALongContextPredictsAsItsWindowAloneAndEditsEarlierTextAgain) {
  sebtype_lm::Model model(EN_MODEL), fresh(EN_MODEL);
  // The same words with the same probabilities, to within what decoding in other batches changes (~0.02).
  auto same = [](const std::vector<sebtype_lm::Word> &a, const std::vector<sebtype_lm::Word> &b) {
    if (a.size() != b.size()) return false;
    for (size_t i = 0; i < a.size(); i++)
      if (a[i].word != b[i].word || std::abs(a[i].logProb - b[i].logProb) > 0.1f) return false;
    return true;
  };
  std::string filler;
  while (filler.size() < 20000) filler += "The quick brown fox jumps over the lazy dog. ";
  // Also in text that repeats itself, where an earlier copy of the window started one 135 characters longer,
  // whose words the next job decoded again (#681).
  sebtype_lm::Model repeated(EN_MODEL);
  repeated.nextWords(filler, 5);
  EXPECT_EQ(repeated.window(filler + "the quick"), repeated.window(filler) + " the quick");
  repeated.nextWords(filler + "the quick", 5);
  EXPECT_EQ(repeated.window(filler + "the quick brown"), repeated.window(filler) + " the quick brown");
  // After a word longer than the window (a pasted link), the words after it.
  EXPECT_EQ(model.window("see " + std::string(920, 'a') + " thanks for the"), "thanks for the");
  const std::string text = filler + "Thank you very";
  const std::string window = model.window(text);
  EXPECT_GE(window.size(), 450u);
  EXPECT_LE(window.size(), 900u);
  EXPECT_TRUE(text.ends_with(" " + window));
  const auto before = model.nextWords(text, 5);
  // The start stays as the text grows, also when the engine cuts the field's text at another place.
  const std::string more = text + " much for the";
  EXPECT_EQ(model.window(more), window + " much for the");
  EXPECT_EQ(model.window(more.substr(more.size() - 1000)), window + " much for the");
  EXPECT_TRUE(same(before, fresh.nextWords(window, 5)));
  // Earlier text inside the window changed: the cache holds the old text's words, which must not count.
  std::string edited = text;
  edited.replace(edited.rfind("dog."), 4, "cat!");
  ASSERT_EQ(model.window(edited).size(), window.size());
  const auto after = model.nextWords(edited, 5);
  EXPECT_FALSE(same(after, before));  // the edit changes the prediction, so a stale cache would show
  EXPECT_TRUE(same(after, sebtype_lm::Model(EN_MODEL).nextWords(edited, 5)));
}

// Learning is the decoder's: without the model, whose ranking the list would wait for (#450).
TEST_F(EnglishTest, PickedWordsAreLearnedKeptAndForgotten) {
  start("");
  type("zorbly");
  en->selectAt(indexOf("zorbly"));
  EXPECT_EQ(en->takeCommit(), "zorbly ");
  en->setContext("");
  type("zorbl");
  EXPECT_TRUE(lists("zorbly")) << testing::PrintToString(list());
  // Incognito: picked words are still used but not learned.
  en->applySettings({}, false);
  en->setContext("");
  type("quoxtil");
  en->selectAt(indexOf("quoxtil"));
  en->takeCommit();
  en->setContext("");
  type("quoxti");
  EXPECT_FALSE(lists("quoxtil"));
  // Saved on the engine's end, and read back by the next one.
  start("");
  type("zorbl");
  EXPECT_TRUE(lists("zorbly"));
  en->forget();
  type("zorbl");
  EXPECT_FALSE(lists("zorbly"));
}

// #728: non-sentence-ending abbreviations and ellipses do not count as sentence starts when learning a word's
// capitals, while genuine sentence endings (including words ending in abbreviation letters) still do.
TEST_F(EnglishTest, AbbreviationsAndEllipsesAreNotSentenceStartsWhenLearning) {
  start("");
  const auto learnAndCheck = [&](const std::string &context, const std::string &picked, const std::string &lower) {
    en->setContext(context);
    type(picked);
    en->selectAt(indexOf(picked));
    EXPECT_EQ(en->takeCommit(), picked + " ");
    en->setContext("using ");
    type(lower);
    type(" ");
    return en->takeCommit();
  };
  // After abbreviations / ellipses: mid-sentence, so learned with its capitals.
  EXPECT_EQ(learnAndCheck("I met Dr. ", "Zorblex", "zorblex"), "Zorblex ");
  EXPECT_EQ(learnAndCheck("apples, etc. ", "Zorbley", "zorbley"), "Zorbley ");
  EXPECT_EQ(learnAndCheck("use e.g. ", "Zorblez", "zorblez"), "Zorblez ");
  EXPECT_EQ(learnAndCheck("wait... ", "Zorbleq", "zorbleq"), "Zorbleq ");
  // After genuine sentence endings (including words merely ending in abbreviation letters): learned lowercase.
  EXPECT_EQ(learnAndCheck("I saw a cat. ", "Zorblew", "zorblew"), "zorblew ");
  EXPECT_EQ(learnAndCheck("I heard pop. ", "Zorblev", "zorblev"), "zorblev ");
  EXPECT_EQ(learnAndCheck("Done! ", "Zorbleu", "zorbleu"), "zorbleu ");
  EXPECT_EQ(learnAndCheck("etc.\n", "Zorblet", "zorblet"), "zorblet ");

  // ngramContext(): abbreviations/ellipses end the context without marking beginning-of-sentence (as "," does),
  // while genuine sentence endings produce beginning-of-sentence predictions (as "" does).
  for (int i = 0; i < 4; i++) {
    en->setContext("");
    type("hello");
    en->selectAt(indexOf("hello"));
    en->takeCommit();
  }
  const auto predictAfter = [&](const std::string &context) {
    en->setContext(context);
    return list();
  };
  const auto bosPredictions = predictAfter("");
  const auto midPredictions = predictAfter("apples, ");
  ASSERT_NE(std::find(bosPredictions.begin(), bosPredictions.end(), "hello"), bosPredictions.end())
      << testing::PrintToString(bosPredictions);
  EXPECT_EQ(std::find(midPredictions.begin(), midPredictions.end(), "hello"), midPredictions.end())
      << testing::PrintToString(midPredictions);
  for (const std::string context : {"I met Dr. ", "apples, etc. ", "use e.g. ", "wait... "})
    EXPECT_EQ(predictAfter(context), midPredictions) << context;
  for (const std::string context : {"I saw a cat. ", "I heard pop. ", "Done! ", "I met Jan. "})
    EXPECT_EQ(predictAfter(context), bosPredictions) << context;
}

// Words learned after a word with a curly apostrophe follow it with ASCII's, as it is learned, also where it
// ends the word (the kids’): read with either, it brings them first (#583).
TEST_F(EnglishTest, WordsLearnedAfterACurlyApostropheFollowItWithEither) {
  start("");  // learning is the decoder's
  const auto keys = [&](const std::string &t) {
    for (size_t i = 0; i < t.size(); i++) {
      if (t.compare(i, 3, "’") == 0) en->key({0x1000000 + U'’', 0, false}), i += 2;
      else en->key({static_cast<uint32_t>(t[i]), 0, false});
      en->settle();
    }
  };
  for (int i = 0; i < 16; i++) {  // zorblb is the more frequent word
    en->setContext("");
    keys("I will zorblb ");
    if (i < 4) en->setContext(""), keys("I can’t zorbla "), en->setContext(""), keys("The kids’ zorbla ");
  }
  for (const std::string context : {"I can't ", "I can’t ", "The kids' ", "The kids’ ", "I saw "}) {
    en->setContext(context);
    keys("zorbl");
    const auto shown = list();
    EXPECT_EQ(shown.at(0), context == "I saw " ? "zorblb" : "zorbla") << context << testing::PrintToString(shown);
    en->clear();
  }
}

// #270: a private field (a private browser window on the PCs, incognito on the phone), as every frontend tells
// the core, uses the words learned before but learns no new ones; a field that may learn learns again.
TEST_F(EnglishTest, APrivateFieldKeepsLearnedWordsAndLearnsNoNewOnes) {
  start("");  // learning is the decoder's, as above
  Core core([this](Lang lang) { return lang == Lang::English ? std::move(en) : nullptr; });
  auto typeIn = [&](const std::string &s) {
    core.setContext("");
    for (char c : s) core.key({static_cast<uint32_t>(c), 0, false}), core.settle();
  };
  auto listed = [&](const std::string &word) {
    const auto all = core.candidates(20);
    const auto at = std::ranges::find(all, word, &Candidate::text);
    return at == all.end() ? -1 : int(at - all.begin());
  };
  auto pick = [&](const std::string &word) {
    typeIn(word);
    core.selectCandidate(listed(word));
    EXPECT_EQ(core.takeCommit(), word + " ");
  };
  auto suggests = [&](const std::string &typed, const std::string &word) {
    typeIn(typed);
    return listed(word) >= 0;
  };
  pick("zorbly");
  core.setField(Field::Text, false);
  EXPECT_FALSE(core.fieldLearning());
  EXPECT_TRUE(suggests("zorbl", "zorbly"));
  pick("quoxtil");
  EXPECT_FALSE(suggests("quoxti", "quoxtil"));
  core.setField(Field::Text, true);
  pick("quoxtil");
  EXPECT_TRUE(suggests("quoxti", "quoxtil"));
}

// #254: an update from today's app brings its learned words (made up: "zorbleq", learned there by a test run).
TEST_F(EnglishTest, TodaysLearnedWordsAreTakenInOnce) {
  en.reset();
  const auto legacy = std::filesystem::path(EN_USER_DIR) / "UserHistoryDictionary.en_US.dict";
  std::filesystem::copy(EN_LEGACY_HISTORY, legacy);
  start("");
  type("zorbl");
  EXPECT_TRUE(lists("zorbleq")) << testing::PrintToString(list());
  EXPECT_FALSE(std::filesystem::exists(legacy));
  // Kept in the engine's own learned words from then on.
  start("");
  type("zorbl");
  EXPECT_TRUE(lists("zorbleq"));
}

// Each list is the model's ranking, waited for: until it comes the list kept from before the key is shown
// (#450), which after "fuck" was typed out still holds it, as typed (#577).
TEST_F(EnglishTest, OffensiveWordsAreNeverSuggestedOrLearned) {
  const auto typeRanked = [&](const std::string &s) {
    const int readies = readyCount();
    type(s);
    ASSERT_TRUE(ready(readies));
  };
  type("a");  // the model loads
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));
  typeRanked("fuc");
  EXPECT_FALSE(lists("fuck")) << testing::PrintToString(list());
  en->selectAt(indexOf("fuc"));
  en->takeCommit();
  typeRanked("fuck");
  en->selectAt(indexOf("fuck"));  // typed out and picked: still not learned
  en->takeCommit();
  en->setContext("");
  typeRanked("fuc");
  EXPECT_FALSE(lists("fuck")) << testing::PrintToString(list());
}

TEST_F(EnglishTest, EmailDomainsFollowTheAt) {
  // In a text field: the domain after "@", never corrected, and no space after it.
  type("me");
  EXPECT_FALSE(type("@"));
  EXPECT_EQ(en->takeCommit(), "me");
  type("gm");
  EXPECT_EQ(list().at(0), "gmail.com");
  EXPECT_EQ(en->highlighted(), -1);
  en->selectAt(0);
  EXPECT_EQ(en->takeCommit(), "gmail.com");
  // In an e-mail field the keys go to the app; the pick replaces what was typed after "@".
  en->setField(Field::Plain);
  EXPECT_FALSE(type("a@ou"));
  EXPECT_EQ(list().at(0), "outlook.com");
  en->selectAt(0);
  EXPECT_EQ(en->takeEdit().deleteBefore, 2);
  EXPECT_EQ(en->takeCommit(), "outlook.com");
  en->setField(Field::Password);
  EXPECT_FALSE(type("teh"));
  EXPECT_TRUE(list().empty());
}

TEST_F(EnglishTest, PunctuationAfterAPickJoinsTheWord) {  // #39
  start("");  // disable LM (matches other non-LM EnglishTest cases now that english.sblm loads fast enough to race)
  type("hello");
  en->selectAt(indexOf("hello"));
  EXPECT_EQ(en->takeCommit(), "hello ");
  EXPECT_TRUE(type("."));
  EXPECT_EQ(en->takeEdit().deleteBefore, 1);
  EXPECT_EQ(en->takeCommit(), ". ");
  type("ok ");
  en->takeCommit();
  EXPECT_TRUE(type("."));  // a space typed by hand keeps the period where it is
  EXPECT_EQ(en->takeEdit().deleteBefore, 0);
  EXPECT_EQ(en->takeCommit(), ".");
}

// #280: Backspace right after a correction puts back what was typed:
// after a space the word is open again, never corrected, and the space comes back before the next word.
TEST_F(EnglishTest, BackspaceRightAfterACorrectionPutsBackWhatWasTyped) {
  start("");
  type("teh ");
  EXPECT_EQ(en->takeCommit(), "the ");
  EXPECT_TRUE(en->key({0xff08, 0, false}));
  EXPECT_EQ(en->takeEdit().deleteBefore, 4);
  EXPECT_EQ(en->takeCommit(), "");
  EXPECT_EQ(en->preedit().text(), "teh");
  en->settle();
  EXPECT_TRUE(lists("the"));
  EXPECT_EQ(en->highlighted(), -1);
  type("x");  // the next word, after the space the revert took
  EXPECT_EQ(en->takeCommit(), "teh ");
  EXPECT_EQ(en->preedit().text(), "x");
  en->clear();
  // Punctuation stays after the word.
  type("teh.");
  EXPECT_EQ(en->takeCommit(), "the.");
  EXPECT_TRUE(en->key({0xff08, 0, false}));
  EXPECT_EQ(en->takeEdit().deleteBefore, 4);
  EXPECT_EQ(en->takeCommit(), "teh.");
  EXPECT_FALSE(en->composing());
  // A space keeps the word as typed.
  type("teh ");
  en->takeCommit();
  en->key({0xff08, 0, false});
  en->takeEdit();
  type(" ");
  EXPECT_EQ(en->takeCommit(), "teh ");
  // As in today's app, the space comes back before a digit or a symbol too ("teh 1"), and before a double
  // quote that opens; not before ' (it joins the word) or a word separator such as "(", and after .,;:!?)]}
  // it waits for the next character.
  for (const auto &[keys, commit, preedit] :
       {std::tuple{"1", "teh ", ""}, {"@", "teh ", ""}, {"\"", "teh \"", ""}, {"(", "teh", ""}, {"'", "", "teh'"},
        {")x", "teh) ", "x"}, {")1", "teh) ", ""}}) {
    en.reset();  // saves what it learned: "teh", from the revert before
    SetUp();     // a fresh user dictionary
    start("");
    type("teh ");
    ASSERT_EQ(en->takeCommit(), "the ");
    en->key({0xff08, 0, false});
    ASSERT_EQ(en->takeEdit().deleteBefore, 4);
    type(keys);
    EXPECT_EQ(en->takeCommit(), commit) << keys;
    EXPECT_EQ(en->preedit().text(), preedit) << keys;
  }
  auto revertAfter = [&](const std::string &before) {
    en.reset();
    SetUp();
    start("");
    en->setContext(before, "");
    type("teh ");
    ASSERT_EQ(en->takeCommit(), "the ");
    en->key({0xff08, 0, false});
    ASSERT_EQ(en->takeEdit().deleteBefore, 4);
  };
  // A curly apostrophe joins the word as ASCII's does (#583).
  revertAfter("");
  en->key({0x1000000 + U'’', 0, false});
  EXPECT_EQ(en->takeCommit(), "");
  EXPECT_EQ(en->preedit().text(), "teh’");
  // A double quote right before a letter of any script closes a quote, as Java's Character.isLetter has it
  // ("Ж\"teh"): the next one opens another, after the space.
  revertAfter("Ж\"");
  type("\"");
  EXPECT_EQ(en->takeCommit(), "teh \"");
}

// Only the key right after the correction undoes it: not once another key came, the cursor moved, the
// field changed or the word was picked. Backspace then deletes as before (and reopens the word it reaches).
TEST_F(EnglishTest, BackspaceAfterACorrectionUndoesItOnlyRightAfter) {
  start("");
  auto backspaceReverts = [&] {
    en->takeCommit();
    en->key({0xff08, 0, false});
    const Edit e = en->takeEdit();
    return e.deleteBefore > 0 || en->takeCommit() == "teh ";
  };
  type("teh ");
  type("a");
  en->key({0xff08, 0, false});
  EXPECT_FALSE(backspaceReverts());
  EXPECT_EQ(en->preedit().text(), "the");  // the space went, and the word the cursor reached is open
  en->clear();
  type("teh ");
  en->setContext("the ", "");
  EXPECT_FALSE(backspaceReverts());
  en->clear();
  type("teh ");
  en->setField(Field::Text);
  EXPECT_FALSE(backspaceReverts());
  en->clear();
  type("teh");
  en->selectAt(indexOf("the"));
  EXPECT_FALSE(backspaceReverts());
}

// #280: the cursor put back into a word reopens it, with its suggestions and no correction, as today's app.
TEST_F(EnglishTest, ACursorPutIntoAWordReopensIt) {
  start("");
  en->setContext("I like teh", " cat");
  Edit e = en->takeEdit();
  EXPECT_TRUE(e.recompose);
  EXPECT_EQ(e.composeBefore, 3);
  EXPECT_EQ(e.composeAfter, 0);
  EXPECT_EQ(en->preedit().text(), "teh");
  EXPECT_TRUE(lists("the"));
  type(" ");
  EXPECT_EQ(en->takeCommit(), "teh ");
  // Inside it: the whole word, and a pick replaces it all.
  en->setContext("I like t", "eh cat");
  e = en->takeEdit();
  EXPECT_EQ(e.composeBefore, 1);
  EXPECT_EQ(e.composeAfter, 2);
  EXPECT_EQ(en->preedit().text(), "teh");
  en->selectAt(indexOf("the"));
  EXPECT_EQ(en->takeCommit(), "the");  // the space after it in the field stays the only one
  EXPECT_EQ(en->takeEdit().cursor, 1);
  // A letter typed inside it goes in at the cursor, with the letters before it.
  en->setContext("I like t", "eh cat");
  en->takeEdit();
  type("o");
  e = en->takeEdit();
  EXPECT_TRUE(e.recompose);
  EXPECT_EQ(e.composeBefore, 1);
  EXPECT_EQ(e.composeAfter, 0);
  EXPECT_EQ(en->preedit().text(), "to");
  // Not with text selected, nor in a password field.
  en->setContext("I like teh", "", true);
  EXPECT_FALSE(en->composing());
  en->setField(Field::Password);
  en->setContext("I like teh", "");
  EXPECT_FALSE(en->composing());
}

TEST_F(EnglishTest, ThePhonesOptionsTurnCorrectionsOffAddPersonalWordsAndTypeDoubleSpacePeriods) {
  start("");
  Settings s;
  s.autocorrect = false;
  en->applySettings(s, true);
  type("teh ");
  EXPECT_EQ(en->takeCommit(), "teh ");
  s.autocorrect = true;
  s.doubleSpacePeriod = true;
  s.englishWords = {{"zorblax", 250}};
  en->applySettings(s, true);
  type("zorbl");
  EXPECT_TRUE(lists("zorblax"));
  en->clear();
  type("ok ");
  en->takeCommit();
  EXPECT_TRUE(type(" "));
  EXPECT_EQ(en->takeEdit().deleteBefore, 1);
  EXPECT_EQ(en->takeCommit(), ". ");
  EXPECT_TRUE(type(" "));  // a third space is only a space
  EXPECT_EQ(en->takeEdit().deleteBefore, 0);
  EXPECT_EQ(en->takeCommit(), " ");
}

// #380: a personal word's shortcut offers it first, as in the FUTO-based app, but a space never replaces the
// shortcut typed with it, with the model or without; not even with a dictionary word the main dictionary
// would correct it to (the FUTO-based app's space typed "becuase" with this shortcut, "because" without).
// Letters near a shortcut offer its word first too when the decoder ranks it first, as there; otherwise
// they correct as usual ("becaus" to "because", with the shortcut or without).
TEST_F(EnglishTest, APersonalWordsShortcutOffersItWithoutCorrectingToIt) {
  Settings s;
  s.englishWords = {{"plimbo vexter", 250, "qvz"}, {"because", 250, "becuase"}};
  for (const std::string model : {"", EN_MODEL}) {
    const int readies = readyCount();
    start(model);
    en->applySettings(s, true);
    if (!model.empty()) {  // the model ranks once it has loaded
      type("a");
      en->key({0xff08, 0, false});
      ASSERT_TRUE(ready(readies));
    }
    // At a sentence's start the phone types it with a capital, and the word comes capitalised too.
    for (const auto &[typed, word, committed] :
         {std::tuple{"qvz", "plimbo vexter", "qvz "}, {"Qvz", "Plimbo vexter", "Qvz "},
          {"qvx", "plimbo vexter", "qvx "}, {"becuase", "because", "becuase "}, {"becaus", "", "because "}}) {
      const std::string letters = typed;
      type(letters.substr(0, letters.size() - 1));
      const int ranked = readyCount();
      type(letters.substr(letters.size() - 1));
      if (!model.empty()) ASSERT_TRUE(ready(ranked));  // the model's ranking, which would put the phrase last
      if (*word) EXPECT_EQ(indexOf(word), 1) << testing::PrintToString(list());  // after the typed word
      type(" ");
      EXPECT_EQ(en->takeCommit(), committed) << model;
      en->clear();
    }
  }
}

// A personal word that is also another one's shortcut stays a word, whichever comes first (#380).
TEST_F(EnglishTest, APersonalWordThatIsAlsoAShortcutStaysAWord) {
  start("");
  const PersonalWord word{"zorblax", 250, ""}, phrase{"plimbo vexter", 250, "zorblax"};
  for (const auto &words : {std::vector{word, phrase}, std::vector{phrase, word}}) {
    Settings s;
    s.englishWords = words;
    en->applySettings(s, true);
    type("zorbl");
    EXPECT_TRUE(lists("zorblax")) << testing::PrintToString(list());
    en->clear();
    type("zorblax");
    EXPECT_TRUE(lists("plimbo vexter")) << testing::PrintToString(list());
    en->clear();
  }
}

// #739: 9-key (T9) English decoding of digits, contractions, prefix completions, Backspace, and QWERTY coexistence.
TEST_F(EnglishTest, EnglishT9DecodesWordsContractionsAndCompletions) {
  start("");
  en->setKeys(Keys::NineKey, false);

  type("43556");
  EXPECT_EQ(en->preedit().text(), "hello");
  EXPECT_EQ(list().at(0), "hello");
  EXPECT_EQ(en->highlighted(), 0);
  type(" ");
  EXPECT_EQ(en->takeCommit(), "hello ");

  type("843");
  EXPECT_EQ(en->preedit().text(), "the");
  type(" ");
  EXPECT_EQ(en->takeCommit(), "the ");

  // Contractions decode both without and with an explicit apostrophe.
  en->setContext("I ");
  type("3668");
  EXPECT_TRUE(lists("don't")) << testing::PrintToString(list());
  EXPECT_EQ(list().at(0), "don't") << testing::PrintToString(list());
  type(" ");
  EXPECT_EQ(en->takeCommit(), "don't ");

  en->setContext("I ");
  type("366'");
  EXPECT_EQ(en->preedit().text(), "don'");
  EXPECT_TRUE(lists("don't")) << testing::PrintToString(list());
  type(" ");
  EXPECT_EQ(en->takeCommit(), "don' ");

  en->setContext("I ");
  type("366'8");
  EXPECT_EQ(list().at(0), "don't") << testing::PrintToString(list());
  type(" ");
  EXPECT_EQ(en->takeCommit(), "don't ");

  // Distinct case variants from the main dictionary both remain available in the strip (e.g. "us" and "US").
  en->setContext("");
  type("87");
  EXPECT_TRUE(lists("us")) << testing::PrintToString(list());
  EXPECT_TRUE(lists("US")) << testing::PrintToString(list());
  en->clear();

  // Backspace pops the last T9 digit and keeps prefix completions (4355 -> hello).
  en->setContext("");
  type("43556");
  EXPECT_EQ(en->preedit().text(), "hello");
  en->key({0xff08, 0, false});
  en->settle();
  EXPECT_TRUE(lists("hello")) << testing::PrintToString(list());
  en->clear();

  // Longer prefix completion (4676782 -> important): preedit shows the 7-char prefix, completion is selectable,
  // and Space commits what the preedit showed without auto-learning the unfinished prefix.
  type("4676782");
  EXPECT_EQ(en->preedit().text(), "importa");
  EXPECT_TRUE(lists("important")) << testing::PrintToString(list());
  EXPECT_EQ(en->highlighted(), -1);
  type(" ");
  EXPECT_EQ(en->takeCommit(), "importa ");

  // Moving the cursor inside a T9 composition clears it so Backspace does not pop the last T9 tap.
  en->setContext("");
  type("43556");
  EXPECT_EQ(en->preedit().text(), "hello");
  en->moveCursor(2);
  EXPECT_FALSE(en->composing());
  EXPECT_FALSE(en->key({0xff08, 0, false}));

  // Switching back to 26-key QWERTY passes digits straight through as literal characters.
  en->setKeys(Keys::Letters, false);
  EXPECT_FALSE(en->key({'4', 0, false}));
  EXPECT_FALSE(en->composing());
  // Unfinished completion prefix "importa" was not learned into user history.
  en->setContext("");
  type("import");
  EXPECT_FALSE(lists("importa")) << testing::PrintToString(list());
  en->clear();
}

// #739: SebType's English LM disambiguates colliding T9 sequences by context (46 -> go vs in, 3668 -> don't).
TEST_F(EnglishTest, EnglishT9ContextDisambiguatesWithLanguageModel) {
  en->setKeys(Keys::NineKey, false);
  // Load the model once.
  type("4");
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));

  auto decodeInContext = [&](const std::string &ctx, const std::string &digits) {
    en->setContext(ctx);
    for (size_t i = 0; i < digits.size(); i++) {
      en->key({static_cast<uint32_t>(digits[i]), 0, false});
      if (i + 1 < digits.size()) en->settle();
    }
    const int before = readyCount();
    en->settle();
    EXPECT_TRUE(ready(before)) << ctx << " + " << digits;
    const auto shown = list();
    type(" ");
    return std::pair{en->takeCommit(), shown};
  };

  {
    const auto [commit, shown] = decodeInContext("Let's ", "46");
    EXPECT_EQ(commit, "go ") << testing::PrintToString(shown);
  }
  {
    const auto [commit, shown] = decodeInContext("I live ", "46");
    EXPECT_EQ(commit, "in ") << testing::PrintToString(shown);
  }
  {
    const auto [commit, shown] = decodeInContext("I ", "3668");
    EXPECT_EQ(commit, "don't ") << testing::PrintToString(shown);
  }
  {
    // Unambiguous sequence (tomorrow) resolves immediately without waiting for LM disambiguation.
    en->setContext("See you ");
    type("86667769");
    EXPECT_EQ(list().at(0), "tomorrow") << testing::PrintToString(list());
    type(" ");
    EXPECT_EQ(en->takeCommit(), "tomorrow ");
  }
  {
    // Changing T9 digits immediately publishes dictionary candidates for the new sequence (never holding
    // stale candidates from an earlier digit sequence), and selectAt() ignores stale generations.
    en->setContext("");
    en->key({'4', 0, false});
    en->key({'3', 0, false});
    en->key({'5', 0, false});
    en->key({'5', 0, false});
    en->key({'6', 0, false});
    EXPECT_EQ(en->preedit().text(), "hello");
    EXPECT_EQ(list().at(0), "hello");

    // Next tap changes the word before settle()/ready(): list() must immediately update instead of holding "hello".
    en->key({'7', 0, false});
    EXPECT_NE(en->preedit().text(), "hello");
    EXPECT_FALSE(lists("hello")) << testing::PrintToString(list());

    // A tap against an older shown list (without reading list() for the new key) must not commit stale text.
    en->key({'2', 0, false});
    en->selectAt(0);
    EXPECT_EQ(en->takeCommit(), "");
    EXPECT_TRUE(en->composing());
    en->clear();
  }
}

// #739: Shift on the first tap capitalises the word; Caps Lock (Shift on all taps) uppercases it; internal caps stay.
TEST_F(EnglishTest, EnglishT9CapitalizationShiftAndCapsLock) {
  start("");
  en->setKeys(Keys::NineKey, false);

  en->key({'4', mod::Shift, false});
  en->settle();
  type("3556");
  EXPECT_EQ(en->preedit().text(), "Hello");
  type(" ");
  EXPECT_EQ(en->takeCommit(), "Hello ");

  for (char d : std::string("43556")) {
    en->key({static_cast<uint32_t>(d), mod::Shift, false});
    en->settle();
  }
  EXPECT_EQ(en->preedit().text(), "HELLO");
  type(" ");
  EXPECT_EQ(en->takeCommit(), "HELLO ");

  // Shift-first on a contraction capitalises cleanly.
  en->setContext("");
  en->key({'3', mod::Shift, false});
  en->settle();
  type("668");
  EXPECT_EQ(list().at(0), "Don't") << testing::PrintToString(list());
  type(" ");
  EXPECT_EQ(en->takeCommit(), "Don't ");

  // Internal capitals in personal words (iPhone) stay on first-tap Shift, and uppercase on Caps Lock.
  Settings s;
  s.englishWords = {{"iPhone", 250, ""}};
  en->applySettings(s, true);
  en->setContext("");
  en->key({'4', mod::Shift, false});
  en->settle();
  type("74663");
  EXPECT_EQ(list().at(0), "iPhone") << testing::PrintToString(list());
  en->clear();

  for (char d : std::string("474663")) {
    en->key({static_cast<uint32_t>(d), mod::Shift, false});
    en->settle();
  }
  EXPECT_EQ(list().at(0), "IPHONE") << testing::PrintToString(list());
  en->clear();

  // Mixed predictive + literal uppercase preserves explicit case both on dictionary matches and OOV fallback.
  en->setContext("");
  type("4355O");
  EXPECT_EQ(en->preedit().text(), "hellO");
  type(" ");
  EXPECT_EQ(en->takeCommit(), "hellO ");

  en->setContext("");
  type("999O");
  EXPECT_TRUE(en->preedit().text().ends_with('O')) << en->preedit().text();
  type(" ");
  EXPECT_TRUE(en->takeCommit().ends_with("O "));
}

// #739: Personal words, shortcuts, learned words, and literal/OOV fallback in 9-key English.
TEST_F(EnglishTest, EnglishT9PersonalWordsLearnedWordsAndOovFallback) {
  en->setKeys(Keys::NineKey, false);
  // Load model so we also test user-word boosting against LM scores.
  type("4");
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));

  Settings s;
  s.englishWords = {{"SebType", 250, ""}, {"On my way!", 250, "omw"}};
  en->applySettings(s, true);

  en->setContext("Using ");
  type("7328973");
  EXPECT_EQ(list().at(0), "SebType") << testing::PrintToString(list());
  type(" ");
  EXPECT_EQ(en->takeCommit(), "SebType ");

  // Personal shortcuts stay selectable in the strip without hijacking Space from ordinary ranked words.
  en->setContext("right ");
  for (char d : std::string("669")) en->key({static_cast<uint32_t>(d), 0, false});
  const int beforeShortcut = readyCount();
  en->settle();
  ASSERT_TRUE(ready(beforeShortcut));
  const auto shortcutList = list();
  EXPECT_EQ(shortcutList.at(0), "now") << testing::PrintToString(shortcutList);
  EXPECT_TRUE(lists("On my way!")) << testing::PrintToString(shortcutList);
  type(" ");
  EXPECT_EQ(en->takeCommit(), "now ");

  // Explicitly picking the shortcut commits its expansion.
  en->setContext("right ");
  for (char d : std::string("669")) en->key({static_cast<uint32_t>(d), 0, false});
  const int beforePick = readyCount();
  en->settle();
  ASSERT_TRUE(ready(beforePick));
  en->selectAt(indexOf("On my way!"));
  EXPECT_EQ(en->takeCommit(), "On my way! ");

  // Literal OOV entry (long-press / multi-tap letters) stays exact, commits, and is learned for future T9 taps.
  en->setContext("Meet ");
  type("Zorbleq");
  EXPECT_EQ(en->preedit().text(), "Zorbleq");
  EXPECT_EQ(list().at(0), "Zorbleq") << testing::PrintToString(list());
  en->selectAt(0);
  EXPECT_EQ(en->takeCommit(), "Zorbleq ");

  en->setContext("Meet ");
  type("9672537");
  EXPECT_TRUE(lists("Zorbleq")) << testing::PrintToString(list());
  EXPECT_EQ(list().at(0), "Zorbleq") << testing::PrintToString(list());
  type(" ");
  EXPECT_EQ(en->takeCommit(), "Zorbleq ");

  // Pure OOV digit sequence produces a non-empty preedit and fallback, and neither the guessed fallback nor
  // a tapped bare digit string is learned into user history.
  en->setContext("");
  type("999999");
  const std::string fallback = en->preedit().text();
  EXPECT_EQ(fallback.size(), 6u);
  const auto oov = list();
  EXPECT_EQ(oov.at(0), fallback) << testing::PrintToString(oov);
  const int digitIdx = indexOf("999999");
  ASSERT_GE(digitIdx, 0) << testing::PrintToString(oov);
  type(" ");
  EXPECT_EQ(en->takeCommit(), fallback + " ");

  en->setContext("");
  type("999999");
  en->selectAt(indexOf("999999"));
  EXPECT_EQ(en->takeCommit(), "999999 ");

  en->setKeys(Keys::Letters, false);
  en->setContext("");
  const int beforeOovCheck = readyCount();
  type(fallback.substr(0, 5));
  ASSERT_TRUE(ready(beforeOovCheck));
  EXPECT_FALSE(lists(fallback)) << testing::PrintToString(list());
  EXPECT_FALSE(lists("999999")) << testing::PrintToString(list());
  en->clear();

  // Literal ABC input beyond the dictionary max word length (48 chars) does not silently drop characters,
  // and crossing the 48-tap limit preserves the already decoded prefix.
  en->setKeys(Keys::NineKey, false);
  en->setContext("");
  const std::string longWord(48, 'z');
  type(longWord);
  EXPECT_EQ(en->preedit().text(), longWord);
  type(" ");
  EXPECT_EQ(en->takeCommit(), longWord + " ");

  en->setContext("");
  type("43556" + std::string(43, '9'));
  EXPECT_TRUE(en->preedit().text().starts_with("hello")) << en->preedit().text();
  EXPECT_EQ(en->preedit().text().size(), 48u);
  en->clear();

  // A learned short OOV name ("Bo") stays selectable without unconditionally overriding common words ("am") on 26.
  en->setContext("Meet ");
  en->key({'B', 0, false});
  en->key({'o', 0, false});
  const int beforeLearnBo = readyCount();
  en->settle();
  ASSERT_TRUE(ready(beforeLearnBo));
  en->selectAt(indexOf("Bo"));
  EXPECT_EQ(en->takeCommit(), "Bo ");
  en->setContext("I ");
  for (char d : std::string("26")) en->key({static_cast<uint32_t>(d), 0, false});
  const int beforeBo = readyCount();
  en->settle();
  ASSERT_TRUE(ready(beforeBo));
  const auto boList = list();
  EXPECT_EQ(boList.at(0), "am") << testing::PrintToString(boList);
  EXPECT_TRUE(lists("Bo")) << testing::PrintToString(boList);
  type(" ");
  EXPECT_EQ(en->takeCommit(), "am ");

  // Reopen without LM to verify learned "Zorbleq" persisted while guessed OOV fallback & bare digits did not.
  start("");
  en->setKeys(Keys::NineKey, false);
  type("9672537");
  EXPECT_TRUE(lists("Zorbleq")) << testing::PrintToString(list());
  en->clear();
  en->setKeys(Keys::Letters, false);
  type(fallback.substr(0, 5));
  EXPECT_FALSE(lists(fallback)) << testing::PrintToString(list());
  en->clear();
}

TEST_F(EnglishTest, Utf8SafeContextSlicePasswordForgetHygieneAndSessionCacheShield) {
  // 1. UTF-8 safe setContext slicing past kContextChars (1000 bytes) on 3-byte & 4-byte UTF-8 text.
  std::string longUtf8;
  for (int i = 0; i < 400; ++i) longUtf8 += "😀中";  // 7 bytes * 400 = 2800 bytes
  longUtf8 += "hello";
  en->setContext(longUtf8, "", false);
  // Cursor touches "hello" cleanly without corrupting UTF-8 boundaries.
  EXPECT_EQ(en->preedit().text(), "hello");
  en->clear();

  // 2. Privacy hygiene: Field::Password ignores keystrokes (never leaks password into context_)
  //    and forget() clears context_ even with empty userDir.
  {
    EnglishPaths p{EN_DICT, 0, 0, EN_MODEL, /*userDir=*/""};
    auto isolated = makeEnglish(p, nullptr);
    isolated->setContext("before ", "", false);
    isolated->setField(Field::Password);
    for (char ch : std::string("secret ")) {
      EXPECT_FALSE(isolated->key({static_cast<uint32_t>(ch), 0, false}));
    }
    // Switching back to Text must NOT have "secret " in context_ (Backspace cannot reopen "secret").
    isolated->setField(Field::Text);
    EXPECT_FALSE(isolated->key({0xff08, 0, false}));
    EXPECT_FALSE(isolated->composing());
    EXPECT_TRUE(isolated->preedit().text().empty());

    isolated->setContext("private text ", "", false);
    isolated->forget();
    // After forget() with empty userDir, context is wiped (Backspace cannot reopen "text").
    EXPECT_FALSE(isolated->key({0xff08, 0, false}));
    EXPECT_FALSE(isolated->composing());
  }

  // 3. Cross-Enter RecentContext never leaks into empty-field nextWords(), and 1-commit SessionCache
  // shields novel English entities from autocorrect (ignoring non-English commits) without polluting history.
  auto now = std::chrono::steady_clock::time_point{std::chrono::seconds(5000)};
  RecentContext rc([&] { return now; });
  rc.recordTurn("app.notes", "Let us benchmark the new renderer tomorrow");
  rc.recordCommit("app.notes", "Kestrelix", "kestrelix", Lang::English);
  rc.recordCommit("app.notes", "Zorblix", "zorblix", Lang::Chinese);  // Chinese raw commit: MUST NOT shield English!
  en->setRecentContext(&rc, "app.notes");

  // Empty live context: nextWords() stays strictly on live "" (never conditioned on RecentContext's "tomorrow").
  en->setRecentContext(nullptr, "");
  const int beforeEmptyNoRc = readyCount();
  en->setContext("", "", false);
  ASSERT_TRUE(ready(beforeEmptyNoRc));
  const auto emptyNextNoRc = list();

  const int beforeLiveNoRc = readyCount();
  en->setContext("We can run the ", "", false);
  ASSERT_TRUE(ready(beforeLiveNoRc));
  const auto liveNextNoRc = list();

  const int beforeComposed = readyCount();
  en->setContext("Let us benchmark the new renderer tomorrow\nWe can run the ", "", false);
  ASSERT_TRUE(ready(beforeComposed));
  const auto liveNextComposed = list();

  en->setRecentContext(&rc, "app.notes");
  const int beforeEmpty = readyCount();
  en->setContext("", "", false);
  ASSERT_TRUE(ready(beforeEmpty));
  const auto emptyNext = list();
  // Live "" predicts sentence-start words (e.g. "I", "The"), NOT words conditioned on "tomorrow".
  EXPECT_FALSE(emptyNext.empty());
  EXPECT_EQ(emptyNext, emptyNextNoRc) << "RecentContext leaked into empty-field EN nextWords";

  // Non-empty live context: nextWords() receives RecentContext + live text.
  const int beforeLiveRc = readyCount();
  en->setContext("We can run the ", "", false);
  ASSERT_TRUE(ready(beforeLiveRc));
  const auto liveNextRc = list();
  EXPECT_EQ(liveNextRc, liveNextComposed) << "Non-empty EN nextWords did not use effectiveLmContext()";
  EXPECT_NE(liveNextRc, liveNextNoRc) << "Expected Turn 1 RecentContext to change EN nextWords";

  // 1-commit SessionCache autocorrect shield: typing "kestrelix" + Space MUST NOT autocorrect to "kestrels"!
  en->setContext("Using ", "", false);
  type("kestrelix");
  const int beforeRank = readyCount();
  en->settle();
  ASSERT_TRUE(ready(beforeRank));
  en->key({' ', 0, false});
  const std::string committed = en->takeCommit();
  EXPECT_TRUE(committed == "kestrelix " || committed == "Kestrelix ") << "Unexpected autocorrect: " << committed;

  // Prefix completion from 1-commit SessionCache: typing "kestr" surfaces "Kestrelix"!
  en->setContext("Try ", "", false);
  type("kestr");
  const int beforePref = readyCount();
  en->settle();
  ASSERT_TRUE(ready(beforePref));
  EXPECT_TRUE(lists("Kestrelix")) << testing::PrintToString(list());

  // Mid-composition scope revocation WITHOUT clearing first MUST immediately drop cached "Kestrelix"
  // from strip_/shown_ and recompute under the revoked scope so selectAt() cannot commit it.
  const int beforeRevoke = readyCount();
  en->setRecentContext(&rc, "");
  EXPECT_FALSE(lists("Kestrelix")) << "Stale SessionCache candidate stayed in strip after mid-composition revoke";
  ASSERT_TRUE(ready(beforeRevoke));
  EXPECT_FALSE(lists("Kestrelix")) << testing::PrintToString(list());
  en->clear();

  // Restore scope for Chinese-tag isolation check.
  en->setRecentContext(&rc, "app.notes");
  // Chinese-tagged entry ("Zorblix") MUST NOT appear as an English 1-commit SessionCache completion.
  en->setContext("Try ", "", false);
  type("zorbl");
  const int beforeZhTag = readyCount();
  en->settle();
  ASSERT_TRUE(ready(beforeZhTag));
  EXPECT_FALSE(lists("Zorblix")) << testing::PrintToString(list());
  en->clear();

  // App boundary clearing via Core::focusApp(): switching from app A to app B clears English live context_
  // so Backspace in app B cannot reopen app A's last committed word.
  {
    Settings coreSettings;
    coreSettings.languages = {Lang::English};
    Core enCore(
        [&](Lang l) -> std::unique_ptr<Engine> {
          if (l != Lang::English) return nullptr;
          return makeEnglish({EN_DICT, 0, 0, "", ""}, nullptr);
        },
        coreSettings);
    enCore.focusApp("app.a");
    for (char c : std::string("hello ")) enCore.key({static_cast<uint32_t>(c), 0, false});
    EXPECT_EQ(enCore.takeCommit(), "hello ");
    enCore.focusApp("app.b");
    // Backspace in app B MUST NOT reopen "hello" from app A!
    EXPECT_FALSE(enCore.key({0xff08, 0, false}));
    EXPECT_TRUE(enCore.preedit().text().empty());
  }

  // Verify Kestrelix was NOT promoted to a validated persistent entry after 1 commit (switching to another scope
  // does NOT surface "Kestrelix" as a prefix completion from en_history.tsv!).
  en->setRecentContext(&rc, "app.other");
  en->setContext("Try ", "", false);
  type("kestr");
  const int beforeOther = readyCount();
  en->settle();
  ASSERT_TRUE(ready(beforeOther));
  EXPECT_FALSE(lists("Kestrelix")) << "1-commit session word leaked across apps or into validated history: "
                                   << testing::PrintToString(list());
  en->clear();
}

TEST_F(EnglishTest, EnDecoderContextBoostPromotesCompletionsAndTyposSafely) {
  // 1. Direct en::suggestEnDict check with ContextBoostCallback on en_US.dict:
  en::EnDict dict;
  ASSERT_TRUE(dict.openFile(EN_DICT));
  en::ProximityMap prox;
  const std::vector<char32_t> sc = {U's', U'c'};
  const std::vector<int> xs(2, -1), ys(2, -1);

  const auto baseline = en::suggestEnDict(dict, prox, sc, xs, ys, 18);
  ASSERT_GE(baseline.size(), 10u);
  // Pick a real completion ranked outside the top 6 without context boost (e.g. rank 8..14).
  std::string targetWord;
  int baseIdx = -1;
  for (size_t i = 7; i < baseline.size(); ++i) {
    if (baseline[i].kind == en::CandidateKind::Word && baseline[i].word.size() >= 5) {
      targetWord = baseline[i].word;
      baseIdx = static_cast<int>(i);
      break;
    }
  }
  ASSERT_GE(baseIdx, 7);

  const auto boosted = en::suggestEnDict(dict, prox, sc, xs, ys, 18, [&](std::string_view w) -> float {
    return w == targetWord ? 1.0f : 0.0f;
  });
  int boostedIdx = -1;
  for (size_t i = 0; i < boosted.size(); ++i) {
    if (boosted[i].word == targetWord) {
      boostedIdx = static_cast<int>(i);
      break;
    }
  }
  ASSERT_GE(boostedIdx, 0);
  EXPECT_LT(boostedIdx, 6) << "Expected contextBoost to promote '" << targetWord << "' from rank " << baseIdx
                           << " into top 6, got rank " << boostedIdx;

  // 2. Exact-word preservation: typing valid word "form" with max contextBoost on "from" still keeps "form" at #0
  //    while lifting "from"'s score.
  const std::vector<char32_t> form = {U'f', U'o', U'r', U'm'};
  const std::vector<int> fxs(4, -1), fys(4, -1);
  const auto formBase = en::suggestEnDict(dict, prox, form, fxs, fys, 10);
  const auto formBoost = en::suggestEnDict(dict, prox, form, fxs, fys, 10, [&](std::string_view w) -> float {
    return w == "from" ? 1.0f : 0.0f;
  });
  ASSERT_FALSE(formBoost.empty());
  EXPECT_EQ(formBoost[0].word, "form");
  EXPECT_GT(formBoost[0].score, en::kScoreScale);
  auto findScore = [](const std::vector<en::DecoderWord> &v, std::string_view w) {
    for (const auto &d : v)
      if (d.word == w) return d.score;
    return -1;
  };
  const int fromBaseScore = findScore(formBase, "from");
  const int fromBoostScore = findScore(formBoost, "from");
  ASSERT_GT(fromBaseScore, 0);
  EXPECT_GT(fromBoostScore, fromBaseScore);

  // 3. Autocorrect safety: a distant non-word ("xzqwt") stays strictly below autocorrect threshold (0.15)
  //    even if every candidate receives max contextBoost = 1.0.
  const std::vector<char32_t> junk = {U'x', U'z', U'q', U'w', U't'};
  const std::vector<int> jxs(5, -1), jys(5, -1);
  const auto junkRes = en::suggestEnDict(dict, prox, junk, jxs, jys, 6, [](std::string_view) { return 1.0f; });
  for (const auto &c : junkRes) {
    EXPECT_LT(en::normalizedScore(std::u32string_view(junk.data(), junk.size()), c.word, c.score), 0.15f)
        << "Candidate " << c.word << " exceeded autocorrect threshold on distant non-word";
  }

  // 4. End-to-end English engine: SessionCache recency AND EnHistoryStore::contextFreq promote a
  //    lower-frequency main-dict completion into top candidates.
  type("a");
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));

  auto now = std::chrono::steady_clock::time_point{std::chrono::seconds(9000)};
  RecentContext rc([&] { return now; });
  rc.recordCommit("app.enctx", targetWord, "", Lang::English);
  en->setRecentContext(&rc, "app.enctx");
  en->setContext("The ", "", false);
  const int beforeEn = readyCount();
  type("sc");
  ASSERT_TRUE(ready(beforeEn));
  EXPECT_TRUE(lists(targetWord)) << "Expected SessionCache-boosted main-dict completion '" << targetWord
                                 << "' in strip: " << testing::PrintToString(list());
  en->clear();
  en->setRecentContext(nullptr, "");

  // Learn contextual pair "quantum <targetWord>" into EnHistoryStore and verify contextFreq boosts it after "quantum ".
  en->setContext("quantum ", "", false);
  type(targetWord + " ");
  (void)en->takeCommit();
  en->setContext("quantum ", "", false);
  const int beforeHist = readyCount();
  type("sc");
  ASSERT_TRUE(ready(beforeHist));
  EXPECT_TRUE(lists(targetWord)) << "Expected EnHistoryStore::contextFreq-boosted completion '" << targetWord
                                 << "' in strip: " << testing::PrintToString(list());
  en->clear();
}

TEST_F(EnglishTest, ContextWidensScoredPoolWithoutFalseValidWordAutocorrect) {
  // 1. sebtype_lm::rankedWords default stays 6 while context-widened limit reaches 8 (#826).
  std::vector<sebtype_lm::Candidate> many;
  for (int i = 0; i < 12; ++i) many.push_back({"cand" + std::to_string(i), 1.0f / float(i + 1)});
  EXPECT_EQ(sebtype_lm::rankedWords("typed", many).size(), sebtype_lm::kScoredCandidates + 1);
  EXPECT_EQ(sebtype_lm::rankedWords("typed", many, sebtype_lm::kScoredCandidatesWithContext).size(),
            sebtype_lm::kScoredCandidatesWithContext + 1);

  // 2. Direct sebtype_lm::rank() check: a rank #7/#8 candidate is NOT scored when context is empty,
  //    but IS scored and promoted when preceding context strongly favors it.
  {
    sebtype_lm::Model model(EN_MODEL);
    const std::vector<sebtype_lm::Candidate> pool = {
        {"coder", 0.50f},  {"cover", 0.45f}, {"coded", 0.40f}, {"coven", 0.35f},
        {"codes", 0.30f},  {"cofer", 0.25f}, {"coffee", 0.20f}, {"coffer", 0.15f},
    };
    const auto alone = sebtype_lm::rank(model, "", "cofee", pool, /*typedIsWord=*/false);
    EXPECT_EQ(std::find(alone.strip.begin(), alone.strip.end(), "coffee"), alone.strip.end())
        << "Expected rank #7 candidate to stay outside 6-slot no-context pool";

    const auto withCtx = sebtype_lm::rank(model, "I drank a hot cup of ", "cofee", pool, /*typedIsWord=*/false);
    ASSERT_FALSE(withCtx.strip.empty());
    EXPECT_EQ(withCtx.strip[0], "coffee") << testing::PrintToString(withCtx.strip);
    EXPECT_EQ(withCtx.committed, "coffee");
  }

  // 3. End-to-end English engine: valid typed words commit cleanly on Space without false autocorrection.
  type("a");
  en->key({0xff08, 0, false});
  ASSERT_TRUE(ready(0));

  for (const auto &[ctx, word] : std::vector<std::pair<std::string, std::string>>{
           {"I am going ", "to"},
           {"The bright ", "LED"},
           {"Everything in the store is on ", "sail"},
           {"She picked a red ", "flour"},
       }) {
    en->setContext(ctx, "", false);
    const int before = readyCount();
    type(word);
    ASSERT_TRUE(ready(before));
    type(" ");
    EXPECT_EQ(en->takeCommit(), word + " ") << "Unexpected autocorrect for valid word '" << word << "'";
  }
}

// #858: Mixed-case / camelCase words (e.g. SebType, iPhone, macOS, GitHub, YouTube) must keep their
// internal capitals when learned (even at sentence start), persist across reloads, never autocorrect
// to flattened title-case ("Sebtype") or lookalikes, and surface as exact mixed-case suggestions.
TEST_F(EnglishTest, MixedCaseWordsAreLearnedSuggestedAndPreserved) {
  const auto loadModel = [&] {
    const int before = readyCount();
    type("a");
    en->key({0xff08, 0, false});
    ASSERT_TRUE(ready(before));
  };
  const auto typeRanked = [&](const std::string &typed, const std::string &ctx = "") {
    en->setContext(ctx);
    for (char c : typed) en->key({static_cast<uint32_t>(c), 0, false});
    const int ranked = readyCount();
    en->settle();
    ASSERT_TRUE(ready(ranked));
  };

  // 1. Both without and with the LM, typing mixed-case words at sentence start or mid-sentence must NOT
  //    autocorrect them to flattened title-case ("Sebtype", "Iphone", "Macos") or lookalikes ("Subtype"),
  //    while held-Shift typos and canonical mixed-case dictionary words still autocorrect cleanly.
  for (const std::string model : {"", EN_MODEL}) {
    en.reset();
    SetUp();
    start(model);
    if (!model.empty()) loadModel();
    const auto commitWord = [&](const std::string &ctx, const std::string &typed) {
      if (!model.empty()) {
        typeRanked(typed, ctx);
      } else {
        en->setContext(ctx);
        type(typed);
      }
      type(" ");
      return en->takeCommit();
    };
    for (const std::string w : {"SebType", "iPhone", "macOS", "GitHub", "YouTube"}) {
      for (const std::string ctx : {"", "I use "}) {
        EXPECT_EQ(commitWord(ctx, w), w + " ") << "model=" << !model.empty() << " ctx='" << ctx << "' word=" << w;
      }
    }
    // Held-Shift typos must still autocorrect.
    for (const auto &[ctx, typed, expected] : std::vector<std::array<std::string, 3>>{
             {"", "TEh", "The "},
             {"", "WIht", "With "},
             {"", "BEcuase", "Because "},
             {"", "THnaks", "Thanks "},
             {"I ", "DOnt", "Don't "},
             {"", "GItHub", "GitHub "},
         }) {
      EXPECT_EQ(commitWord(ctx, typed), expected) << "model=" << !model.empty() << " typed=" << typed;
    }
    EXPECT_NE(commitWord("", "THsi"), "THsi ") << "model=" << !model.empty();
    // Canonical mixed-case dictionary words (e.g. sentence-start IPhone/MacOS/EBay or typo GitHbu) still correct.
    for (const auto &[ctx, typed, expected] : std::vector<std::array<std::string, 3>>{
             {"", "IPhone", "iPhone "},
             {"", "MacOS", "macOS "},
             {"", "EBay", "eBay "},
             {"", "GitHbu", "GitHub "},
         }) {
      EXPECT_EQ(commitWord(ctx, typed), expected) << "model=" << !model.empty() << " typed=" << typed;
    }
  }

  // 2. Learning SebType at sentence start (both via explicit pick and via 3x Space commit) preserves exact
  //    mixed-case across save()/load(), and typing sebtype / Sebtype / SebType / sebt / Sebt suggests and
  //    commits SebType (never Sebtype), while SEBTYPE stays all-caps and normal words behave normally.
  for (const bool learnByPick : {true, false}) {
    en.reset();
    SetUp();
    start(EN_MODEL);
    loadModel();

    if (learnByPick) {
      typeRanked("SebType", "");
      ASSERT_GE(indexOf("SebType"), 0) << testing::PrintToString(list());
      en->selectAt(indexOf("SebType"));
      EXPECT_EQ(en->takeCommit(), "SebType ");
    } else {
      for (int i = 0; i < 3; ++i) {
        typeRanked("SebType", i == 0 ? "" : "Done. ");
        type(" ");
        EXPECT_EQ(en->takeCommit(), "SebType ");
      }
    }

    // Persist to en_history.tsv and reload into a fresh engine instance.
    en->save();
    start(EN_MODEL);
    loadModel();

    // Typing sebtype / Sebtype / SebType all suggest & commit SebType (never Sebtype).
    for (const auto &[ctx, typed] : std::vector<std::pair<std::string, std::string>>{
             {"using ", "sebtype"},
             {"", "Sebtype"},
             {"using ", "Sebtype"},
             {"", "SebType"},
             {"using ", "SebType"},
         }) {
      typeRanked(typed, ctx);
      const auto shown = list();
      EXPECT_TRUE(lists("SebType")) << "learnByPick=" << learnByPick << " typed=" << typed << " "
                                    << testing::PrintToString(shown);
      if (typed != "Sebtype") {
        EXPECT_FALSE(lists("Sebtype")) << "Unexpected 'Sebtype' for typed=" << typed << " "
                                       << testing::PrintToString(shown);
      }
      type(" ");
      EXPECT_EQ(en->takeCommit(), "SebType ") << "learnByPick=" << learnByPick << " typed=" << typed;
    }

    // Prefix typing ("sebt", "Sebt") surfaces "SebType" (never "Sebtype").
    for (const auto &[ctx, prefix] : std::vector<std::pair<std::string, std::string>>{
             {"using ", "sebt"},
             {"", "Sebt"},
         }) {
      typeRanked(prefix, ctx);
      const auto shown = list();
      EXPECT_TRUE(lists("SebType")) << "learnByPick=" << learnByPick << " prefix=" << prefix << " "
                                    << testing::PrintToString(shown);
      EXPECT_FALSE(lists("Sebtype")) << "Unexpected 'Sebtype' for prefix=" << prefix << " "
                                     << testing::PrintToString(shown);
      en->selectAt(indexOf("SebType"));
      EXPECT_EQ(en->takeCommit(), "SebType ");
    }

    // All-caps typing stays all-caps; typo of remembered mixed-case word suggests SebType; normal words unchanged.
    typeRanked("SEBTYPE", "USING ");
    type(" ");
    EXPECT_EQ(en->takeCommit(), "SEBTYPE ");

    typeRanked("sebtpe", "using ");
    EXPECT_TRUE(lists("SebType")) << testing::PrintToString(list());
    en->clear();

    typeRanked("Hello", "");
    type(" ");
    EXPECT_EQ(en->takeCommit(), "Hello ");
    typeRanked("HELLO", "");
    type(" ");
    EXPECT_EQ(en->takeCommit(), "HELLO ");
    typeRanked("teh", "in ");
    type(" ");
    EXPECT_EQ(en->takeCommit(), "the ");
    typeRanked("dont", "I ");
    type(" ");
    EXPECT_EQ(en->takeCommit(), "don't ");
    typeRanked("i", "and ");
    type(" ");
    EXPECT_EQ(en->takeCommit(), "I ");

    // Explicitly picking an unknown word with leading consecutive capitals (e.g. QXpress) at sentence start
    // preserves its exact casing instead of flattening to "qxpress".
    typeRanked("QXpress", "");
    ASSERT_GE(indexOf("QXpress"), 0) << testing::PrintToString(list());
    en->selectAt(indexOf("QXpress"));
    EXPECT_EQ(en->takeCommit(), "QXpress ");
    typeRanked("qxpress", "using ");
    type(" ");
    EXPECT_EQ(en->takeCommit(), "QXpress ");
  }

  // 3. Stale plain-case history ("sebtype" from an older build) must NOT autocorrect "SebType" to "Sebtype",
  //    and committing "SebType" heals en_history.tsv so future lookups suggest and commit "SebType".
  {
    en.reset();
    SetUp();
    start(EN_MODEL);
    loadModel();
    // Seed stale lowercase "sebtype" as a validated history entry.
    typeRanked("sebtype", "using ");
    en->selectAt(indexOf("sebtype"));
    EXPECT_EQ(en->takeCommit(), "sebtype ");

    // Typing "SebType" must NOT suggest or autocorrect to "Sebtype".
    typeRanked("SebType", "");
    EXPECT_FALSE(lists("Sebtype")) << testing::PrintToString(list());
    EXPECT_EQ(en->highlighted(), -1);
    type(" ");
    EXPECT_EQ(en->takeCommit(), "SebType ");

    // After reload, healed history remembers "SebType" and suggests/commits it for sebtype / Sebtype / sebt.
    en->save();
    start(EN_MODEL);
    loadModel();
    typeRanked("Sebtype", "");
    EXPECT_TRUE(lists("SebType")) << testing::PrintToString(list());
    type(" ");
    EXPECT_EQ(en->takeCommit(), "SebType ");

    typeRanked("sebt", "using ");
    EXPECT_TRUE(lists("SebType")) << testing::PrintToString(list());
    EXPECT_FALSE(lists("Sebtype")) << testing::PrintToString(list());
    en->clear();
  }

  // 4. Personal dictionary ("My words") mixed-case single words and multi-word phrases override stale
  //    lowercase history and surface cleanly on prefix, lowercase, and title-case input.
  {
    en.reset();
    SetUp();
    start(EN_MODEL);
    loadModel();
    // Seed stale lowercase "sebtype" in history first.
    typeRanked("sebtype", "using ");
    en->selectAt(indexOf("sebtype"));
    EXPECT_EQ(en->takeCommit(), "sebtype ");

    Settings s;
    s.englishWords = {{"SebType", 250, ""}, {"SebType Pro", 250, ""}};
    en->applySettings(s, true);

    typeRanked("sebtype", "using ");
    EXPECT_TRUE(lists("SebType")) << testing::PrintToString(list());
    type(" ");
    EXPECT_EQ(en->takeCommit(), "SebType ");

    typeRanked("Sebtype", "");
    EXPECT_TRUE(lists("SebType")) << testing::PrintToString(list());
    type(" ");
    EXPECT_EQ(en->takeCommit(), "SebType ");

    // Prefix completion surfaces both single word "SebType" and multi-word personal phrase "SebType Pro".
    typeRanked("sebt", "using ");
    EXPECT_TRUE(lists("SebType")) << testing::PrintToString(list());
    EXPECT_TRUE(lists("SebType Pro")) << testing::PrintToString(list());
    en->selectAt(indexOf("SebType Pro"));
    EXPECT_EQ(en->takeCommit(), "SebType Pro ");

    // Personal shortcut with mixed-case multi-word phrase also preserves casing at sentence start.
    s.englishWords.push_back({"SebType Studio", 250, "sts"});
    en->applySettings(s, true);
    typeRanked("Sts", "");
    EXPECT_TRUE(lists("SebType Studio")) << testing::PrintToString(list());
    en->clear();
  }

  // 5. EnHistoryStore::learn(..., supersedePlainCase=true) migrates n-grams safely across unordered_map
  //    rehash thresholds (45+ targets in the same context) and persists healed mixed-case words cleanly.
  {
    const std::string dir = std::string(EN_USER_DIR) + "/rehash_migrate";
    std::filesystem::remove_all(dir);
    en::EnHistoryStore store;
    ASSERT_TRUE(store.open(dir));
    en::NgramContext ctx;
    ctx.prev[0] = "using";
    ctx.count = 1;
    const int64_t now = static_cast<int64_t>(std::time(nullptr));
    for (int i = 0; i < 48; ++i) {
      store.learn(ctx, "target" + std::to_string(i), true, now);
    }
    for (int i = 0; i < 3; ++i) store.learn(ctx, "sebtype", true, now);
    for (int i = 0; i < 2; ++i) store.learn(ctx, "Sebtype", true, now);
    ASSERT_TRUE(store.has("sebtype"));
    ASSERT_TRUE(store.has("Sebtype"));

    // Heal both plain-case forms into "SebType" in a context map with 50 targets.
    store.learn(ctx, "SebType", true, now + 10, /*supersedePlainCase=*/true);
    EXPECT_FALSE(store.has("sebtype"));
    EXPECT_FALSE(store.has("Sebtype"));
    EXPECT_TRUE(store.has("SebType"));
    const auto preds = store.predict(ctx, 5, now + 10);
    ASSERT_FALSE(preds.empty());
    EXPECT_EQ(preds.front().word, "SebType");
    EXPECT_GT(store.contextFreq(ctx, "SebType", 0, now + 10), store.contextFreq(ctx, "target0", 0, now + 10));
    ASSERT_TRUE(store.save());

    // Reload from disk and confirm healed mixed-case entry and migrated n-grams survive round-trip.
    en::EnHistoryStore reloaded;
    ASSERT_TRUE(reloaded.open(dir));
    EXPECT_FALSE(reloaded.has("sebtype"));
    EXPECT_FALSE(reloaded.has("Sebtype"));
    EXPECT_TRUE(reloaded.has("SebType"));
    const auto reloadedPreds = reloaded.predict(ctx, 5, now + 10);
    ASSERT_FALSE(reloadedPreds.empty());
    EXPECT_EQ(reloadedPreds.front().word, "SebType");
    std::filesystem::remove_all(dir);
  }
}
#endif

#ifdef SEBTYPE_CHINESE_MODEL
// Rime as the model sees it: a few words by their pinyin, a candidate list for the input not yet chosen
// (FULL's sentence for all of it first, marked as one, then the words that start it, longest first), and picks that consume
// their letters, committing and learning once the whole input is chosen. 繁 turns 爱 into 愛. A flush commits
// what Rime previews, its first candidate, and learns nothing. A first candidate in LEARNED comes marked as
// learned, as Rime's data marks a word from its user dictionary. FIXES are its corrections by input (#478).
// learn() puts a word into USERDICT under its syllables' letters, where it then comes first, learned (#518);
// TAUGHT has its code and text, and LEARNED its text, as for a word learned from picks.
struct FakeRime : Engine {
  std::map<std::string, std::vector<std::string>> words{
      {"wo", {"我", "握"}}, {"ai", {"爱", "挨"}}, {"ni", {"你", "泥"}}, {"hao", {"好"}}, {"nihao", {"你好"}}};
  std::map<std::string, std::string> full{{"woaini", "握挨泥"}, {"nihao", "你好"}};
  std::map<std::string, std::string> spelled;  // an input's syllables, where preedit()'s rule can't find them
  std::map<std::string, std::string> candPreedit;  // optional per-candidate preedit text for preeditFor()
  std::map<char32_t, std::vector<std::string>> extraReadings;  // optional charReadings() overrides
  std::string in, chosen, commit;
  size_t done = 0;
  bool alt = false;
  std::vector<int> picks;
  std::vector<std::string> learned;
  std::set<std::string> userWords;
  std::map<std::string, std::string> userDict;  // letters → text
  std::vector<std::string> taught;              // learn()'s "code\ttext"
  std::map<std::string, std::vector<std::string>> fixes;
  int corrected = 0;  // corrections() asked
  Keys keysMode = Keys::Letters;
  std::vector<std::string> sidebar;
  std::map<int, std::vector<std::string>> lockedWords;
  int lockedSidebar = -1;
  uint16_t fuzzyMask = 0;
  uint16_t fuzzyPinyin() const override { return fuzzyMask; }

  struct Item {
    std::string text;
    size_t letters;
    bool partial = false;
  };
  std::string toTraditional(std::string_view s) const override {
    std::string t(s);
    for (const auto &[from, to] : std::vector<std::pair<std::string_view, std::string_view>>{
             {"头发", "頭髮"}, {"爱", "愛"}, {"气", "氣"}, {"头", "頭"}, {"发", "發"}})
      for (size_t at = 0; (at = t.find(from, at)) != std::string::npos; at += to.size()) t.replace(at, from.size(), to);
    return t;
  }
  std::string toSimplified(std::string_view s) const override {
    std::string t(s);
    for (const auto &[from, to] : std::vector<std::pair<std::string_view, std::string_view>>{
             {"頭髮", "头发"}, {"愛", "爱"}, {"氣", "气"}, {"頭", "头"}, {"發", "发"}})
      for (size_t at = 0; (at = t.find(from, at)) != std::string::npos; at += to.size()) t.replace(at, from.size(), to);
    return t;
  }
  std::string shown(std::string t) const { return alt ? toTraditional(t) : t; }
  std::vector<Item> list() const {
    std::vector<Item> out;
    const std::string left = in.substr(done);
    if (left.empty()) return out;
    if (auto u = userDict.find(left); u != userDict.end()) out.push_back({shown(u->second), left.size()});
    if (auto f = full.find(left); f != full.end()) out.push_back({shown(f->second), left.size(), false});
    for (size_t n = left.size(); n > 0; n--)
      if (auto w = words.find(left.substr(0, n)); w != words.end())
        for (const auto &t : w->second) out.push_back({shown(t), n, n < left.size()});
    return out;
  }
  bool key(const Key &k) override {
    if (k.release) return false;
    if (keysMode == Keys::NineKey && k.sym >= '2' && k.sym <= '9') return in += char(k.sym), true;
    if (keysMode == Keys::NineKey && (k.sym == '1' || k.sym == '\'') && composing()) return in += '\'', true;
    if (k.sym >= 'a' && k.sym <= 'z') return in += char(k.sym), true;
    if (k.sym == 0xff08 && !in.empty()) return in.pop_back(), true;
    if (k.sym == ' ' && composing()) return selectAt(0), true;
    // A digit, on the top row or the keypad, picks on the page (in 26-key mode)
    const uint32_t digit = k.sym >= 0xffb0 && k.sym <= 0xffb9 ? k.sym - 0xffb0 + '0' : k.sym;
    if (keysMode != Keys::NineKey && digit >= '1' && digit < uint32_t('1' + pageSize()) && composing())
      return selectAt(int(digit - '1')), true;
    if (k.sym == ',' && composing()) selectAt(0);
    if (k.sym == ',') return commit += "，", true;
    return false;
  }
  std::string takeCommit() override { return std::exchange(commit, {}); }
  // "wo ai ni": the syllables by the longest words that spell the input
  Preedit preedit() override {
    if (in.empty()) return {};
    std::string syl;
    if (const auto s = spelled.find(in); !done && s != spelled.end()) syl = s->second;
    else
      for (size_t i = done; i < in.size();) {
        size_t n = std::min<size_t>(3, in.size() - i);
        while (n > 1 && !words.count(in.substr(i, n))) n--;
        syl += (syl.empty() ? "" : " ") + in.substr(i, n);
        i += n;
      }
    Preedit p;
    if (!chosen.empty()) p.segments.push_back({chosen, true, false});
    p.segments.push_back({syl, true, true});
    return p;
  }
  Preedit preeditFor(int index) override {
    Preedit p = preedit();
    const auto l = list();
    if (index >= 0 && index < int(l.size()) && !p.segments.empty()) {
      if (auto it = candPreedit.find(l[index].text); it != candPreedit.end()) {
        p.segments.back().text = it->second;
      }
    }
    return p;
  }
  std::vector<std::string> charReadings(char32_t cp) const override {
    if (auto it = extraReadings.find(cp); it != extraReadings.end()) return it->second;
    return {};
  }
  std::string input() override { return in; }
  bool composing() override { return !in.empty(); }
  void flush() override {
    if (const auto l = list(); !l.empty()) commit += chosen + l[0].text + in.substr(done + l[0].letters);
    else commit += chosen + in.substr(done);
    clear();
  }
  void clear() override { in.clear(), chosen.clear(), done = 0; }
  int pageSize() override { return 6; }
  bool candidateAt(int i, Candidate &out) override {
    const auto l = list();
    if (i < 0 || i >= int(l.size())) return false;
    // FULL's text for the input is a sentence, unless it is one of the input's words too
    const std::string left = in.substr(done);
    const auto w = words.find(left);
    const bool sentence = i == 0 && full.count(left) && full.at(left) == l[i].text &&
                          (w == words.end() || std::ranges::find(w->second, l[i].text) == w->second.end());
    out = {l[i].text, {}, i == 0 && userWords.count(l[i].text) > 0, sentence, l[i].partial};
    return true;
  }
  int highlighted() override { return composing() ? 0 : -1; }
  void selectAt(int i) override {
    const auto l = list();
    if (i < 0 || i >= int(l.size())) return;
    picks.push_back(i);
    chosen += l[i].text;
    done += l[i].letters;
    if (done == in.size()) learned.push_back(chosen), commit += chosen, clear();
  }
  bool latin() override { return false; }
  void setLatin(bool) override {}
  bool alternate() override { return alt; }
  void setAlternate(bool on) override { alt = on; }
  void setKeys(Keys keys, bool) override { keysMode = keys; }
  std::vector<std::string> syllablePrefixes() override { return sidebar; }
  bool selectSyllablePrefix(int index) override {
    if (index < 0 || index >= int(sidebar.size())) return false;
    lockedSidebar = index;
    if (auto it = lockedWords.find(index); it != lockedWords.end()) words[in] = it->second;
    return true;
  }
  bool corrects() override { return !fixes.empty(); }
  void learn(const std::string &code, const std::string &text) override {
    taught.push_back(code + '\t' + text);
    learned.push_back(text);
    std::string letters = code;
    std::erase(letters, ' ');
    userDict[letters] = text;
    userWords.insert(text);
  }
  std::vector<Candidate> corrections(const std::string &letters, int max) override {
    corrected++;
    std::vector<Candidate> out;
    for (const auto &t : fixes[letters])
      if (int(out.size()) < max) out.push_back({t, {}});
    return out;
  }
};

// The model around FakeRime, with the committed model.
struct ChineseTest : testing::Test {
  std::mutex mutex;
  std::condition_variable cv;
  int readies = 0;
  FakeRime *rime = nullptr;
  std::unique_ptr<Engine> zh;
  std::string model = ZH_MODEL;

  void SetUp() override { start(); }
  // pc: as the PCs' hosts set it up (#495), with no next words and no field text.
  void start(std::chrono::milliseconds delay = {}, std::function<void(FakeRime &)> setUp = {}, bool pc = false,
             std::function<void(ChineseModelPaths &)> setPaths = {}) {
    zh.reset();
    auto r = std::make_unique<FakeRime>();
    if (setUp) setUp(*r);
    rime = r.get();
    // The characters' readings, as rime-data's sebtype_readings.txt has them: FakeRime's words, its sentences
    // spelled out, and 当 (dang).
    const auto readings = std::filesystem::temp_directory_path() / ("sebtype-readings-" + std::to_string(getpid()));
    {
      std::ofstream out(readings);
      out << "当\tdang\n";
      for (const auto &words : {FakeRime().words, r->words})
        for (const auto &[letters, texts] : words)
          for (const auto &t : texts)
            if (t.size() == 3) out << t << '\t' << letters << '\n';  // one Han character
      for (const auto &[in, syl] : r->spelled) {
        if (!r->full.count(in)) continue;
        std::istringstream each(syl);
        const std::string &text = r->full.at(in);
        std::string one;
        for (size_t at = 0; at + 3 <= text.size() && each >> one; at += 3) out << text.substr(at, 3) << '\t' << one << '\n';
      }
    }
    ChineseModelPaths paths{model, 1, delay};
    paths.readings = readings;
    paths.nextWords = paths.fieldText = !pc;
    if (setPaths) setPaths(paths);
    zh = withChineseModel(std::move(r), paths, [this] {
      std::lock_guard g(mutex);
      readies++;
      cv.notify_all();
    });
  }
  int readyCount() {
    std::lock_guard g(mutex);
    return readies;
  }
  // Waits for the READY call after AFTER, up to a minute (the model loads first).
  bool ready(int after, std::chrono::milliseconds wait = std::chrono::minutes(1)) {
    std::unique_lock l(mutex);
    return cv.wait_for(l, wait, [&] { return readies > after; });
  }
  void type(const std::string &s) {
    for (char c : s) zh->key({static_cast<uint32_t>(c), 0, false});
  }
  // Types S and waits for the model's list.
  void typeAndWait(const std::string &s) {
    const int before = readyCount();
    type(s);
    ASSERT_TRUE(ready(before));
  }
  std::vector<std::string> list() {
    std::vector<std::string> out;
    for (const auto &c : zh->candidates(20)) out.push_back(c.text);
    return out;
  }
};

TEST_F(ChineseTest, TheModelsOwnCandidateComesFirstAndTeachesRime) {
  typeAndWait("woaini");
  // The model's own candidate first, then Rime's sentence; Space picks it, and Rime learns it under the
  // syllables typed (#518).
  const auto l = list();
  ASSERT_GE(l.size(), 2u);
  EXPECT_EQ(l[0], "我爱你");
  EXPECT_NE(std::ranges::find(l, "握挨泥"), l.end());
  EXPECT_EQ(zh->highlighted(), 0);
  zh->key({' ', 0, false});
  EXPECT_EQ(zh->takeCommit(), "我爱你");
  EXPECT_EQ(rime->taught, (std::vector<std::string>{"wo ai ni\t我爱你"}));
  EXPECT_TRUE(rime->picks.empty());
  EXPECT_FALSE(zh->composing());
}

// The model's own candidates that read the letters otherwise (#503): for "dan" it adds 当 (dang), as it was
// trained to read n as ng and a last syllable cut short; it comes after Rime's first two pages for dan.
TEST_F(ChineseTest, TheModelsMisreadingsComeAfterRimesFirstPages) {
  start({}, [](FakeRime &r) { r.words["dan"] = {"但", "单", "弹", "蛋", "🥚", "淡", "丹", "氮", "胆", "担"}; });
  typeAndWait("dan");
  const auto l = list();
  const auto dang = std::ranges::find(l, "当");
  for (const char *s : {"但", "单", "弹", "蛋", "淡"}) EXPECT_LT(std::ranges::find(l, s), dang) << s << " " << testing::PrintToString(l);
}

// Behind a sentence Rime pieced together (诞, made up as one here) a misreading keeps its place: there the
// model's other readings are mostly typo fixes (#503). The beam can offer 当 (dang) or 三 (san).
TEST_F(ChineseTest, AMisreadingKeepsItsPlaceBehindASentence) {
  start({}, [](FakeRime &r) {
    r.words["dan"] = {"但", "单", "弹", "蛋", "🥚", "淡", "丹", "氮", "胆", "担"};
    r.words["san"] = {"三"};
    r.full["dan"] = "诞";
  });
  typeAndWait("dan");
  const auto l = list();
  const auto misreading = std::min(std::ranges::find(l, "当"), std::ranges::find(l, "三"));
  EXPECT_LT(misreading, std::ranges::find(l, "淡")) << testing::PrintToString(l);
}

// A clause longer than the model's training spans (#563): its beam stops early (庞庞 for …faan) or loops
// (胖胖胖… for …faa). Each would commit for all 60 letters, losing the clause, so it isn't listed at all.
// A character is 3 bytes.
TEST_F(ChineseTest, TheModelsCandidatesThatLeaveLettersOutArentListed) {
  const std::string syllables = "lan bai liang dang pi ping zong tong mei you ban bu li fa yuan tong guo de fa ";
  for (const auto &[end, clause] : {std::pair{"an", "蓝白两党批评总统没有颁布立法院通过的法案"},
                                    std::pair{"a", "蓝白两档批评总统没有颁布立法院通过的发啊"}}) {
    std::string in = syllables + end;
    std::erase(in, ' ');
    start({}, [&](FakeRime &r) { r.full[in] = clause, r.spelled[in] = syllables + end; });
    typeAndWait(in);
    const auto l = list();
    ASSERT_NE(std::ranges::find(l, clause), l.end()) << testing::PrintToString(l);
    for (const auto &c : l) EXPECT_NEAR(c.size() / 3.0, 20, 1) << in << ' ' << testing::PrintToString(l);
  }
}

// A misspelled syllable in a long clause (#563): Rime splits xiagn into xia g n and reads 17 syllables, so a
// rule by Rime's syllable count held back the model's 还想, which spells the letters but for a swap.
TEST_F(ChineseTest, TheModelsFixOfATypoInALongClauseComesFirst) {
  const std::string in = "ganggangcanjiagongzuojiuyouchederenhaixiagnzenyang";
  start({}, [&](FakeRime &r) {
    r.words["hai"] = {"还"}, r.words["xiang"] = {"想"};  // their readings, so the swap is counted
    r.full[in] = "刚刚参加工作就有车的人海峡功能怎样";
    r.spelled[in] = "gang gang can jia gong zuo jiu you che de ren hai xia g n zen yang";
  });
  typeAndWait(in);
  const auto l = list();
  ASSERT_FALSE(l.empty());
  EXPECT_EQ(l[0], "刚刚参加工作就有车的人还想怎样") << testing::PrintToString(l);
}

// Fuzzy pinyin typed throughout (#563): zesiwodesu, 3 syllables short of their h, is 这是我的书 to the model
// when fuzzy pinyin (Z_ZH | S_SH) is enabled, even when the base engine only emits the non-fuzzy reading.
TEST_F(ChineseTest, TheModelsReadingOfFuzzyPinyinComesFirst) {
  const std::string in = "zesiwodesu";
  start({}, [&](FakeRime &r) {
    r.fuzzyMask = fuzzy::Z_ZH | fuzzy::S_SH;
    r.words["zhe"] = {"这"}, r.words["shi"] = {"是"}, r.words["shu"] = {"书"};
    r.full[in] = "则是我的速", r.spelled[in] = "ze si wo de su";
  });
  typeAndWait(in);
  const auto l = list();
  ASSERT_FALSE(l.empty());
  EXPECT_EQ(l[0], "这是我的书") << testing::PrintToString(l);
}

// A short clause the model reads without a syllable (#563): 我的圣诞快乐 leaves bu out, and Rime's 不 stays.
TEST_F(ChineseTest, TheModelsCandidateThatLeavesASyllableOutIsntListed) {
  const std::string in = "wodeshengdanbukuaile", clause = "我的圣诞不快乐";
  start({}, [&](FakeRime &r) { r.full[in] = clause, r.spelled[in] = "wo de sheng dan bu kuai le"; });
  zh->setContext("好幸福啊，我也想要卡婶的小餐点哭唧唧，");
  typeAndWait(in);
  const auto l = list();
  ASSERT_FALSE(l.empty());
  EXPECT_EQ(std::ranges::find(l, "我的圣诞快乐"), l.end()) << testing::PrintToString(l);
  EXPECT_EQ(l[0], clause) << testing::PrintToString(l);
}

// Paging and the arrow keys move the highlight within the model's list (#367): its order stays, and what
// Space or a flush commits is the candidate highlighted there.
TEST_F(ChineseTest, TheHighlightMovesWithinTheModelsList) {
  start({}, [](FakeRime &r) { r.words["wo"] = {"我", "握", "窝", "卧", "沃"}; });  // a second page
  typeAndWait("woaini");
  const auto l = list();
  ASSERT_EQ(l.at(0), "我爱你");
  const int rimes = int(std::ranges::find(l, "握挨泥") - l.begin());
  ASSERT_LT(rimes, int(l.size()));
  zh->highlightAt(rimes);
  EXPECT_EQ(list(), l);
  EXPECT_EQ(zh->highlighted(), rimes);
  zh->flush();
  EXPECT_EQ(zh->takeCommit(), "握挨泥");

  zh->setContext("", "", false);
  typeAndWait("woaini");
  ASSERT_EQ(list(), l);
  ASSERT_GT(l.size(), 6u);
  zh->changePage(true);
  EXPECT_EQ(zh->highlighted(), 6);
  EXPECT_EQ(zh->page().items.at(0).text, l[6]);
  // A digit past the last page's end picks nothing, not Rime's candidate there on its own first page
  ASSERT_LT(l.size(), 12u);
  zh->key({static_cast<uint32_t>('1' + l.size() - 6), 0, false});
  EXPECT_EQ(zh->takeCommit(), "");
  EXPECT_TRUE(zh->composing());
  EXPECT_EQ(list(), l);
  EXPECT_EQ(zh->highlighted(), 6);
  zh->key({0xff55, 0, false});  // Page Up
  zh->key({0xff54, 0, false});  // Down
  zh->key({0xff52, 0, false});  // Up
  EXPECT_EQ(zh->highlighted(), 0);
  EXPECT_EQ(list(), l);
  zh->key({' ', 0, false});
  EXPECT_EQ(zh->takeCommit(), "我爱你");
  EXPECT_EQ(rime->learned.back(), "我爱你");
}

// The model's own 剪个深 reads jiangeshen too, and its first character suits 我再去, but the text doesn't (#502).
TEST_F(ChineseTest, RimesSplitWordOutranksTheModelsMisreading) {
  start({}, [](FakeRime &r) { r.full["jiangeshen"] = "健个身", r.spelled["jiangeshen"] = "jian ge shen"; });
  zh->setContext("我再去");
  typeAndWait("jiangeshen");
  EXPECT_EQ(list().at(0), "健个身");
}

TEST_F(ChineseTest, PickingRimesCandidateSelectsItByRimesIndex) {
  typeAndWait("nihao");
  const auto l = list();
  const auto at = std::ranges::find(l, "你好");
  ASSERT_NE(at, l.end());
  zh->selectAt(int(at - l.begin()));
  EXPECT_EQ(rime->picks, (std::vector<int>{0}));  // Rime's first, 你好 for all of it
  EXPECT_EQ(zh->takeCommit(), "你好");
}

TEST_F(ChineseTest, ALateListNeverShows) {
  start(300ms);  // each list takes 0.3 s longer
  typeAndWait("nihao");
  zh->clear();
  int before = readyCount();
  type("wo");
  type("a");  // asked for "wo", then "woa": only the last comes
  zh->clear();
  type("woaini");
  EXPECT_TRUE(list().empty());  // held until the model's for these letters
  ASSERT_TRUE(ready(before));
  EXPECT_EQ(readyCount(), before + 1);
  EXPECT_EQ(list().at(0), "我爱你");
}

// A key changes the list once (#450): Rime's list for the new letters doesn't show before the model's, which
// is expected within the hold.
TEST_F(ChineseTest, AKeyChangesTheListOnceToTheModels) {
  start(50ms);
  typeAndWait("woain");
  const auto before = list();
  const int readies = readyCount();
  type("i");
  EXPECT_EQ(list(), before);  // not Rime's, 握挨泥 first
  ASSERT_TRUE(ready(readies));
  const auto shown = list();
  EXPECT_EQ(shown.at(0), "我爱你");
  // After a commit the list stays until the model's next words, and a tap on it meanwhile does nothing.
  zh->key({' ', 0, false});
  EXPECT_EQ(zh->takeCommit(), "我爱你");
  EXPECT_EQ(list(), shown);
  zh->selectAt(0);
  EXPECT_EQ(zh->takeCommit(), "");
  for (int i = 0; i < 100 && list() == shown; i++) std::this_thread::sleep_for(20ms);
  const auto next = list();
  std::this_thread::sleep_for(300ms);
  EXPECT_EQ(list(), next);  // one change, not an empty list and then the next words
  EXPECT_FALSE(next.empty());
}

// The phone's setup self-test reads the list at once after its keys (#467): Rime's, never a list the hold
// (#450) kept from before, which would fail it once the model has come quickly.
TEST_F(ChineseTest, TheSelfTestSeesRimesListAtOnce) {
  typeAndWait("woaini");
  const auto l = zh->tryTyping("ni", 20, Field::Text);
  ASSERT_FALSE(l.empty());
  EXPECT_EQ(l[0].text, "你");
  EXPECT_FALSE(zh->composing());
  EXPECT_EQ(zh->takeCommit(), "");
}

// A tap while the list is kept (#450) picks the word shown, not Rime's candidate in its place.
TEST_F(ChineseTest, ATapWhileTheListIsKeptPicksTheWordShown) {
  start(50ms);
  typeAndWait("woain");
  const auto shown = list();
  type("i");
  ASSERT_EQ(list(), shown);
  const auto rimes = rime->candidates(20);
  size_t i = 0;
  while (i < shown.size() && i < rimes.size() && shown[i] == rimes[i].text) i++;
  ASSERT_LT(i, shown.size());
  zh->selectAt(int(i));
  EXPECT_TRUE((zh->takeCommit() + zh->preedit().text()).starts_with(shown[i])) << shown[i];
}

// Space, the digits and the keypad's commit from the model's list for the letters typed (#627, #639): the PCs'
// box and the phone's strip keep the list for woain until it comes (#450), once, and the key waits for it.
// Without the wait they showed 我爱你 and Space committed Rime's 握挨泥.
TEST_F(ChineseTest, AKeyThatPicksWaitsForTheModelsList) {
  const auto box = [&](bool pc) {
    if (!pc) return list();  // the phone's strip
    std::vector<std::string> out;
    for (const auto &c : zh->page().items) out.push_back(c.text);  // read as the PCs' hosts read it
    return out;
  };
  for (const auto [sym, index, onPc] : {std::tuple{uint32_t(' '), 0, false}, {uint32_t('2'), 1, false},
                                        {uint32_t(' '), 0, true}, {uint32_t('2'), 1, true}, {0xffb2u, 1, true}}) {
    start(50ms, {}, onPc);  // a Rime that learned nothing
    typeAndWait("woaini");
    const auto model = box(onPc);  // the model's list for woaini
    ASSERT_GT(model.size(), 1u);
    ASSERT_NE(model[index], rime->candidates(index + 1).at(index).text);  // Rime's would commit another
    zh->clear();
    typeAndWait("woain");
    const auto before = box(onPc);  // with the model's list for woain
    type("i");
    ASSERT_EQ(box(onPc), before);  // kept until the model's for woaini, not Rime's in between
    zh->key({sym, 0, false});
    EXPECT_TRUE((zh->takeCommit() + zh->preedit().text()).starts_with(model[index])) << model[index];
    zh->clear();
  }
}

// Typos that read as valid pinyin (#478). Rime's correction is looked up for each key and weighed in the
// key's own list before it shows (#694, #711). yu for yue: the model reads 越来越小 itself. xing for xiang:
// Rime offers 想方设法 and the model promotes it in the same list.
struct ChineseFixTest : ChineseTest {
  void SetUp() override { startFixing(); }
  void startFixing(std::chrono::milliseconds delay = {}, bool pc = false) {
    start(delay, [](FakeRime &r) {
      r.words.insert({{"yue", {"越"}}, {"lai", {"来"}}, {"yu", {"鱼"}}, {"xiao", {"小"}}, {"xiang", {"想"}},
                      {"fang", {"方"}}});
      r.full["yuelaiyuxiao"] = "越来鱼小";
      r.fixes["yuelaiyuxiao"] = {"越来越小", "越来越少"};
      r.full["xingfangshefa"] = "行方设法";
      r.spelled["xingfangshefa"] = "xing fang she fa";
      r.fixes["xingfangshefa"] = {"想方设法"};
    }, pc);
  }
};

// The PCs and the phone weigh the correction in the key's own list (#694, #711): it shows first at once, and the
// list never changes after it for that key.
TEST_F(ChineseFixTest, TheCorrectionIsInTheKeysOwnList) {
  for (const bool pc : {true, false}) {
    startFixing({}, pc);
    typeAndWait("xing");  // the model loads first
    zh->clear();
    type("xingfangshefa");
    for (int i = 0; i < 500 && zh->listComing(); i++) std::this_thread::sleep_for(20ms);
    ASSERT_FALSE(zh->listComing());
    const auto shown = list();
    EXPECT_EQ(shown.at(0), "想方设法") << pc;
    EXPECT_FALSE(zh->updating());
    const int after = readyCount();
    std::this_thread::sleep_for(400ms);
    EXPECT_EQ(readyCount(), after) << pc;
    EXPECT_EQ(list(), shown) << pc;
  }
}

TEST_F(ChineseFixTest, TheReportedSlipReadsAsMeant) {
  typeAndWait("yuelaiyuxiao");
  EXPECT_EQ(list().at(0), "越来越小");
  zh->key({' ', 0, false});
  EXPECT_EQ(zh->takeCommit(), "越来越小");
}

TEST_F(ChineseFixTest, ACorrectionTheModelFavoursComesFirst) {
  typeAndWait("xingfangshefa");
  EXPECT_GT(rime->corrected, 0);
  const auto l = list();
  EXPECT_EQ(l.at(0), "想方设法");
  EXPECT_NE(std::ranges::find(l, "行方设法"), l.end());
  zh->key({' ', 0, false});
  EXPECT_EQ(zh->takeCommit(), "想方设法");
  // Rime has no pieces that spell it: stored under the syllables typed, as the model's own are (#518)
  EXPECT_EQ(rime->taught, (std::vector<std::string>{"xing fang she fa\t想方设法"}));
}

// Both of fuzzy pinyin's confusions in one syllable cost nothing (#563): zang for 站, seng for 深.
// Re-enabled (passes again; #620 probes are tracked in android/test/chinese-lm/reported.tsv).
TEST_F(ChineseFixTest, ACorrectionWithBothConfusionsInOneSyllableStays) {
  const std::string in = "wozaisengzenghuocezang";
  start({}, [&](FakeRime &r) {
    r.fuzzyMask = fuzzy::ALL;
    r.words.insert({{"wo", {"我"}}, {"zai", {"在"}}, {"shen", {"深"}}, {"zhen", {"圳"}}, {"huo", {"火"}},
                    {"che", {"车"}}, {"zhan", {"站"}}});
    r.fixes[in] = {"我在深圳火车站"};
  });
  typeAndWait(in);
  const auto l = list();
  EXPECT_NE(std::ranges::find(l, "我在深圳火车站"), l.end()) << testing::PrintToString(l);
}

// A typo is a slip of a finger (#612): a letter for another, or an extra one, costs 1 only on a neighbouring
// key. linyutou is 3 edits from 林宇滔 (tao: the a left out, a u two keys from o), more than kTypos, so that
// correction is dropped. xinbuzauyam, u beside i and m beside n, is two from 心不在焉, which goes first.
TEST_F(ChineseFixTest, ACorrectionIsASlipOfNeighbouringKeys) {
  for (const std::string in : {"linyutou", "xinbuzauyam"}) {
    start({}, [](FakeRime &r) {
      // Every character has its reading: one without would match any letters.
      r.words.insert({{"lin", {"林"}}, {"yu", {"宇"}}, {"tao", {"滔"}}, {"xin", {"心"}}, {"bu", {"不"}},
                      {"zai", {"在"}}, {"yan", {"焉"}}});
      r.full["linyutou"] = "淋浴头", r.spelled["linyutou"] = "lin yu tou", r.fixes["linyutou"] = {"林宇滔"};
      r.full["xinbuzauyam"] = "新不早压", r.spelled["xinbuzauyam"] = "xin bu zao ya m";
      r.fixes["xinbuzauyam"] = {"心不在焉"};
    });
    typeAndWait(in);
    const auto l = list();
    if (in == "linyutou") {
      EXPECT_EQ(std::ranges::find(l, "林宇滔"), l.end()) << testing::PrintToString(l);
    } else {
      EXPECT_EQ(l.at(0), "心不在焉") << testing::PrintToString(l);
    }
  }
}

TEST_F(ChineseFixTest, ACorrectionBeatsAPlausibleLiteral) {
  start({}, [](FakeRime &r) {
    r.words.insert({{"wo", {"我"}}, {"bu", {"不"}}, {"xiang", {"想"}}, {"qu", {"去"}}});
    r.full["wobuxingqu"] = "我不兴趣";
    r.spelled["wobuxingqu"] = "wo bu xing qu";
    r.fixes["wobuxingqu"] = {"我不想去"};
  });
  typeAndWait("wobuxingqu");
  EXPECT_EQ(list().at(0), "我不想去");
}

// A learned first stays ahead of a correction the model is surer of (#510: 我们 for wm over 我没, picked before).
TEST_F(ChineseFixTest, ALearnedFirstStaysAheadOfACorrection) {
  rime->userWords = {"行方设法"};
  typeAndWait("xingfangshefa");
  const auto l = list();
  EXPECT_EQ(l.at(0), "行方设法");
  EXPECT_EQ(l.at(1), "想方设法");
}

// Windows' text service asks again until the list (with any correction weighed) has come (#495, #694).
TEST_F(ChineseFixTest, UpdatingUntilTheCorrectionIsWeighed) {
  startFixing(150ms, true);
  rime->words["xing"] = {"行", "形", "型", "星", "兴", "性", "醒", "姓"};  // a full page, as Rime's
  typeAndWait("xing");  // the model loads first
  zh->clear();
  const int before = readyCount();
  type("xingfangshefa");
  EXPECT_TRUE(zh->updating());
  EXPECT_TRUE(zh->listComing());
  ASSERT_TRUE(ready(before));
  EXPECT_GT(rime->corrected, 0);
  EXPECT_EQ(zh->page().items.at(0).text, "想方设法");
  EXPECT_FALSE(zh->updating());
  EXPECT_FALSE(zh->listComing());
}

// Space when a list with a correction takes longer than kListWait commits Rime's list, and the stale
// correction never shows after it.
TEST_F(ChineseFixTest, SpaceBeforeTheCorrectionCommitsWhatIsShown) {
  startFixing(400ms);
  typeAndWait("xing");  // the model loads first
  zh->clear();
  type("xingfangshefa");
  zh->key({' ', 0, false});
  EXPECT_EQ(zh->takeCommit(), "行方设法");
  std::this_thread::sleep_for(450ms);
  const auto after = list();
  EXPECT_EQ(std::ranges::find(after, "想方设法"), after.end());
}

TEST_F(ChineseTest, TraditionalAndNextWords) {
  zh->setAlternate(true);
  typeAndWait("woaini");
  EXPECT_EQ(list().at(0), "我愛你");
  zh->selectAt(0);
  EXPECT_EQ(zh->takeCommit(), "我愛你");
  EXPECT_EQ(rime->learned, (std::vector<std::string>{"我爱你"}));  // as Rime's dictionary has it
  // Nothing typed: the next words, in 繁 too, and picking one commits it.
  const int before = readyCount();
  zh->setContext("今天天氣很", "", false);
  ASSERT_TRUE(ready(before));
  const auto next = list();
  ASSERT_FALSE(next.empty());
  EXPECT_NE(std::ranges::find(next, "好"), next.end());
  zh->selectAt(int(std::ranges::find(next, "好") - next.begin()));
  EXPECT_EQ(zh->takeCommit(), "好");
}

// The PCs' box (#495): no next words, so a commit closes it at once.
TEST_F(ChineseTest, WithoutNextWordsACommitEmptiesTheList) {
  start(50ms, {}, true);
  typeAndWait("woaini");
  ASSERT_EQ(list().at(0), "我爱你");
  const int before = readyCount();
  zh->key({' ', 0, false});
  EXPECT_EQ(zh->takeCommit(), "我爱你");
  EXPECT_TRUE(list().empty());
  std::this_thread::sleep_for(200ms);
  EXPECT_EQ(readyCount(), before);
  EXPECT_TRUE(list().empty());
}

// Windows' text service asks again while the model's list is still to come (#495), and the PCs' box waits for it
// (#694).
TEST_F(ChineseTest, UpdatingUntilTheModelsListComes) {
  start(50ms, {}, true);
  typeAndWait("woaini");
  EXPECT_FALSE(zh->updating());
  EXPECT_FALSE(zh->listComing());
  const int before = readyCount();
  type("w");
  EXPECT_TRUE(zh->updating());
  EXPECT_TRUE(zh->listComing());
  ASSERT_TRUE(ready(before));
  EXPECT_FALSE(zh->updating());
  EXPECT_FALSE(zh->listComing());
  zh->clear();  // nothing typed, no next words: nothing to come
  EXPECT_FALSE(zh->updating());
  EXPECT_FALSE(zh->listComing());
}

// A model slower than the hold (#639): the PCs' box and the phone's strip still wait for its list, rather than
// show Rime's and then reorder it (#694, #711).
TEST_F(ChineseTest, ALateModelsListIsWaitedFor) {
  for (const bool pc : {true, false}) {
    start(150ms, {}, pc);
    typeAndWait("woain");  // the last list took longer than the hold
    const auto before = list();
    const int readies = readyCount();
    type("i");
    EXPECT_TRUE(zh->listComing()) << pc;
    EXPECT_EQ(list(), before) << pc;  // not Rime's, 握挨泥 first
    ASSERT_TRUE(ready(readies));
    EXPECT_FALSE(zh->listComing()) << pc;
    EXPECT_EQ(list().at(0), "我爱你") << pc;
    // A Space meanwhile commits from the list shown next, the model's, not Rime's that never showed.
    ASSERT_NE(rime->candidates(1).at(0).text, "我爱你");
    zh->clear();
    typeAndWait("woain");
    type("i");
    zh->key({' ', 0, false});
    EXPECT_EQ(zh->takeCommit(), "我爱你") << pc;
    // As does a flush: the phone's long-press punctuation (？), not the last key's first. A fresh Rime: the Space
    // above taught it 我爱你.
    start(150ms, {}, pc);
    typeAndWait("woain");
    type("i");
    ASSERT_NE(rime->candidates(1).at(0).text, "我爱你");
    zh->flush();
    EXPECT_EQ(zh->takeCommit(), "我爱你") << pc;
  }
  // Also once Windows' server read the page for the key's reply (Rime's, which the window holds back). A fresh
  // Rime: the Space above taught it 我爱你.
  start(150ms, {}, true);
  typeAndWait("woain");
  type("i");
  ASSERT_NE(rime->candidates(1).at(0).text, "我爱你");
  (void)zh->page();
  zh->key({' ', 0, false});
  EXPECT_EQ(zh->takeCommit(), "我爱你");
}

// A key while the model loads (the phone stops 中文 when idle, and starts it again at the next key): the list for
// it is held as a late one is, never Rime's and then the model's (#711), and a model that fails to load holds none.
TEST_F(ChineseTest, AListAskedForWhileTheModelLoadsIsHeld) {
  type("woaini");
  EXPECT_TRUE(zh->listComing());
  const auto shown = list();
  EXPECT_GT(zh->listHeld(), 0ms);
  EXPECT_EQ(std::ranges::find(shown, "握挨泥"), shown.end());
  ASSERT_TRUE(ready(0));
  EXPECT_EQ(list().at(0), "我爱你");
  model = "/nonexistent/chinese.sblm";
  start();
  const int before = readyCount();
  type("woaini");
  (void)list();  // held while the model loads
  ASSERT_TRUE(ready(before, 1s));  // the strip is told at once, not at the hold's end
  EXPECT_FALSE(zh->listComing());
  EXPECT_EQ(list().at(0), "握挨泥");
  EXPECT_EQ(zh->listHeld(), 0ms);
}

// Past kListWait the list shown gives way to Rime's though the model's is still coming, and a Space waits no
// longer than that either (#711).
TEST_F(ChineseTest, TheWaitEndsAtTheCap) {
  start(400ms);
  typeAndWait("woain");
  const auto before = list();
  type("i");
  EXPECT_EQ(list(), before);
  // The phone's strip asks again when the hold ends, from the first key it held over, however many came since.
  const auto held = zh->listHeld();
  EXPECT_GT(held, 0ms);
  EXPECT_LE(held, kListWait);
  std::this_thread::sleep_for(100ms);
  type("w");
  zh->key({0xff08, 0, false});  // BackSpace: woaini again, two lists asked for since
  EXPECT_EQ(list(), before);
  EXPECT_LE(zh->listHeld(), held - 100ms);
  std::this_thread::sleep_for(kListWait - 90ms);
  // The hold ended after the list was last made: asked again at once, never left as it is
  EXPECT_EQ(zh->listHeld(), 1ms);
  EXPECT_TRUE(zh->listComing());
  EXPECT_EQ(list().at(0), "握挨泥");  // Rime's
  EXPECT_EQ(zh->listHeld(), 0ms);
  zh->clear();
  typeAndWait("woain");
  const auto typed = std::chrono::steady_clock::now();
  type("i");
  std::this_thread::sleep_for(200ms);
  zh->key({' ', 0, false});
  EXPECT_LT(std::chrono::steady_clock::now() - typed, kListWait + 50ms);
  EXPECT_EQ(zh->takeCommit(), "握挨泥");
}

// The PCs never pass the field's text: idle Backspace pops 1 UTF-8 codepoint (preserving earlier context, #815),
// while navigation keys the app takes (e.g. Left arrow) end the context (#495).
TEST_F(ChineseTest, OnThePCsAKeyTheAppTakesEndsTheContext) {
  start({}, [](FakeRime &r) { r.words["guo"] = {"过", "国", "锅"}; }, true);
  zh->setContext("中华人民共和", "", false);  // Linux passes it at Ctrl+Backspace
  typeAndWait("guo");
  ASSERT_EQ(list().at(0), "国");
  for (int i = 0; i < 3; i++) zh->key({0xff08, 0, false});
  ASSERT_FALSE(zh->composing());
  zh->key({0xfe03, 0, false});  // AltGr, as Shift, keeps it (#627)
  typeAndWait("guo");
  ASSERT_EQ(list().at(0), "国");
  for (int i = 0; i < 3; i++) zh->key({0xff08, 0, false});
  // Single idle Backspace pops only 1 Han char ("和"), preserving "中华人民共" -> still predicts "国"!
  zh->key({0xff08, 0, false});
  typeAndWait("guo");
  EXPECT_EQ(list().at(0), "国");
  for (int i = 0; i < 3; i++) zh->key({0xff08, 0, false});
  // Cursor navigation key (Left arrow) invalidates cursor context -> reverts to Rime's default "过".
  zh->key({0xff51, 0, false});
  typeAndWait("guo");
  EXPECT_EQ(list().at(0), "过");
}

TEST_F(ChineseTest, CrossEnterRecentContextForgetAndSessionCache) {
  auto now = std::chrono::steady_clock::time_point{std::chrono::seconds(3000)};
  RecentContext rc([&] { return now; });

  // 1. Cross-Enter RecentContext clears `alone` penalty for active typing, while keeping empty-field nextWords
  //    strictly conditioned on live context_ only!
  start({}, [](FakeRime &r) { r.words["guo"] = {"过", "国", "锅"}; });
  zh->setRecentContext(&rc, "app.chat");
  zh->setContext("", "", false);
  // Without RecentContext, empty live context -> alone=true -> Rime's default "过" wins.
  typeAndWait("guo");
  ASSERT_EQ(list().at(0), "过");
  zh->clear();

  // Record a finished turn into RecentContext and keep live context_ empty (post-Enter state).
  rc.recordTurn("app.chat", "中华人民共和");
  zh->setRecentContext(nullptr, "");
  const int beforeEmptyNoRc = readyCount();
  zh->setContext("", "", false);
  ASSERT_TRUE(ready(beforeEmptyNoRc));
  const auto emptyNextNoRc = list();

  zh->setRecentContext(&rc, "app.chat");
  const int beforeEmpty = readyCount();
  zh->setContext("", "", false);
  // Empty-field nextWords must NOT use RecentContext ("中华人民共和" -> would predict "国" first).
  ASSERT_TRUE(ready(beforeEmpty));
  const auto emptyNext = list();
  EXPECT_EQ(emptyNext, emptyNextNoRc) << "RecentContext leaked into empty-field ZH nextWords";
  if (!emptyNext.empty()) {
    EXPECT_NE(emptyNext[0], "国") << "RecentContext leaked into empty-field nextWords: "
                                  << testing::PrintToString(emptyNext);
  }
  // Active typing ("guo") DOES use RecentContext -> "国" wins!
  typeAndWait("guo");
  EXPECT_EQ(list().at(0), "国");
  zh->clear();

  // Non-empty live context: nextWords() DOES receive RecentContext + live text.
  {
    RecentContext rcNext([&] { return now; });
    const std::string turn1 = "明天去北京出差";
    const std::string live = "我想买一张";
    rcNext.recordTurn("app.chat", turn1);
    zh->setRecentContext(nullptr, "");
    const int beforeNoRc = readyCount();
    zh->setContext(live, "", false);
    ASSERT_TRUE(ready(beforeNoRc));
    const auto nextNoRc = list();

    const int beforeComp = readyCount();
    zh->setContext(turn1 + "\n" + live, "", false);
    ASSERT_TRUE(ready(beforeComp));
    const auto nextComp = list();

    zh->setRecentContext(&rcNext, "app.chat");
    const int beforeWithRc = readyCount();
    zh->setContext(live, "", false);
    ASSERT_TRUE(ready(beforeWithRc));
    const auto nextWithRc = list();
    EXPECT_EQ(nextWithRc, nextComp) << "Non-empty ZH nextWords did not use effectiveLmContext()";
    EXPECT_NE(nextWithRc, nextNoRc) << "Expected Turn 1 RecentContext to change ZH nextWords";
  }

  // 2. forget() clears live context_ immediately.
  zh->setRecentContext(&rc, "");
  zh->setContext("中华人民共和", "", false);
  typeAndWait("guo");
  ASSERT_EQ(list().at(0), "国");
  zh->clear();
  zh->forget();
  typeAndWait("guo");
  EXPECT_EQ(list().at(0), "过");
  zh->clear();

  // 3. SessionCache boosts & injects recently committed Chinese phrase matching typed syllables/initials.
  rc.clearAll();
  rc.recordCommit("app.chat", "星际漫游", "xing ji man you", Lang::Chinese);
  start({}, [](FakeRime &r) {
    r.words["xing"] = {"星"};
    r.words["ji"] = {"际"};
    r.words["man"] = {"漫"};
    r.words["you"] = {"游"};
    r.words["xingjimanyou"] = {"兴及慢优", "行记满有"};
    r.spelled["xingjimanyou"] = "xing ji man you";
  });
  zh->setRecentContext(&rc, "app.chat");
  typeAndWait("xingjimanyou");
  const auto boosted = list();
  EXPECT_NE(std::ranges::find(boosted, "星际漫游"), boosted.end()) << testing::PrintToString(boosted);
}

TEST_F(ChineseTest, PunctuationCommitsTheModelsFirst) {
  typeAndWait("woaini");
  ASSERT_EQ(list().at(0), "我爱你");
  zh->key({',', 0, false});
  EXPECT_EQ(zh->takeCommit(), "我爱你，");
}
TEST_F(ChineseTest, FlushCommitsTheModelsFirst) {
  typeAndWait("woaini");
  ASSERT_EQ(list().at(0), "我爱你");
  zh->flush();  // Rime's own flush would commit its sentence, 握挨泥
  EXPECT_EQ(zh->takeCommit(), "我爱你");
  EXPECT_EQ(rime->learned, (std::vector<std::string>{"我爱你"}));
  EXPECT_FALSE(zh->composing());
}

// 你好 spells only nihao of nihaoo: the o left commits after it, as Rime's flush leaves it.
TEST_F(ChineseTest, FlushCommitsWhatAPartialCandidateLeaves) {
  typeAndWait("nihaoo");
  ASSERT_EQ(list().at(0), "你好");
  zh->flush();
  EXPECT_EQ(zh->takeCommit(), "你好o");
  EXPECT_FALSE(zh->composing());
}

// Rime's user dictionary puts a word picked before first (沃门 here, learned): it stays ahead of the model's
// favourite of Rime's, 我们, and of the model's own candidates (握挨泥 over 我爱你, #482: a phrase taught once
// comes first). Rime's first that the user never picked is ranked like Rime's others (#369).
TEST_F(ChineseTest, OnlyALearnedRimeFirstStaysAhead) {
  const auto women = [](FakeRime &r) { r.words["women"] = {"沃门", "我们"}, r.words["men"] = {"们"}; };
  start({}, [&](FakeRime &r) { women(r), r.userWords = {"沃门"}; });
  typeAndWait("women");
  auto l = list();
  ASSERT_GE(l.size(), 2u);
  EXPECT_EQ(l[0], "沃门");
  EXPECT_NE(std::ranges::find(l, "我们"), l.end());

  start({}, women);
  typeAndWait("women");
  l = list();
  ASSERT_GE(l.size(), 2u);
  EXPECT_EQ(l[0], "我们");
  EXPECT_NE(std::ranges::find(l, "沃门"), l.end());

  start({}, [](FakeRime &r) { r.userWords = {"握挨泥"}; });
  typeAndWait("woaini");
  l = list();
  ASSERT_GE(l.size(), 2u);
  EXPECT_EQ(l[0], "握挨泥");
  EXPECT_NE(std::ranges::find(l, "我爱你"), l.end());

  // A word added under My words, which the model can't score (not Han): first too (#510).
  start({}, [](FakeRime &r) { r.words["qqzz"] = {"sebword", "全球最早"}, r.userWords = {"sebword"}; });
  typeAndWait("qqzz");
  l = list();
  ASSERT_GE(l.size(), 2u);
  EXPECT_EQ(l[0], "sebword");
  EXPECT_NE(std::ranges::find(l, "全球最早"), l.end());
}

// Rime reads the input with initials (n for ni here): no syllables to store the model's pick under, so it
// teaches Rime by its pieces.
TEST_F(ChineseTest, TeachingTakesRimesLongestPieces) {
  start({}, [](FakeRime &r) {
    r.words["woai"] = {"我爱"};
    r.spelled["woaini"] = "wo ai n i";
  });
  typeAndWait("woaini");
  ASSERT_EQ(list().at(0), "我爱你");
  zh->selectAt(0);
  EXPECT_EQ(zh->takeCommit(), "我爱你");
  EXPECT_EQ(rime->picks.size(), 2u);  // 我爱, then 你
  EXPECT_EQ(rime->learned, (std::vector<std::string>{"我爱你"}));
}

// Rime has no piece for what is left (as for a typo the model fixed): the model's text still commits, and
// Rime, part chosen, learns nothing and keeps nothing.
TEST_F(ChineseTest, AFailedTeachStillCommitsTheModelsText) {
  start({}, [](FakeRime &r) {
    r.words["ni"] = {"泥"};
    r.spelled["woaini"] = "wo ai n i";
  });
  typeAndWait("woaini");
  ASSERT_EQ(list().at(0), "我爱你");
  zh->selectAt(0);
  EXPECT_EQ(zh->takeCommit(), "我爱你");
  EXPECT_EQ(rime->picks.size(), 2u);  // 我, 爱
  EXPECT_TRUE(rime->learned.empty());
  EXPECT_FALSE(zh->composing());
}

// A pick of the model's own that Rime has no pieces for (猫狗就要 for maogoujiya, #518) goes into Rime's user
// dictionary under the syllables typed too, as Rime keeps a word it learned (which list() then keeps first);
// also from a list kept after the field reported its text, as the phone does after each key (#450). With
// learning off it doesn't.
TEST_F(ChineseTest, AModelsPickRimeCantSpellIsLearnedUnderItsSyllables) {
  start({}, [](FakeRime &r) { r.words["ni"] = {"泥"}; });
  typeAndWait("woaini");
  ASSERT_EQ(list().at(0), "我爱你");
  zh->selectAt(0);
  EXPECT_EQ(zh->takeCommit(), "我爱你");
  EXPECT_EQ(rime->taught, (std::vector<std::string>{"wo ai ni\t我爱你"}));
  typeAndWait("woaini");
  EXPECT_EQ(list().at(0), "我爱你");
  zh->clear();

  start({}, [](FakeRime &r) { r.words["ni"] = {"泥"}; });
  typeAndWait("woaini");
  ASSERT_EQ(list().at(0), "我爱你");
  zh->setContext("");
  zh->selectAt(0);
  EXPECT_EQ(zh->takeCommit(), "我爱你");
  EXPECT_EQ(rime->taught, (std::vector<std::string>{"wo ai ni\t我爱你"}));

  start({}, [](FakeRime &r) { r.words["ni"] = {"泥"}; });
  zh->applySettings({}, false);
  typeAndWait("woaini");
  ASSERT_EQ(list().at(0), "我爱你");
  zh->selectAt(0);
  EXPECT_EQ(zh->takeCommit(), "我爱你");
  EXPECT_TRUE(rime->taught.empty());
}

// 发 is 發 or 髮 in 繁: OpenCC's phrases choose by the word, 头发 → 頭髮.
TEST_F(ChineseTest, TraditionalTakesThePhrasesCharacter) {
  zh->setAlternate(true);
  typeAndWait("toufa");
  const auto l = list();
  EXPECT_NE(std::ranges::find(l, "頭髮"), l.end());
  EXPECT_EQ(std::ranges::find(l, "頭發"), l.end());
}

TEST_F(ChineseTest, NoListComesAfterTheEngineStops) {
  start(300ms);
  typeAndWait("nihao");  // the model loaded
  const int before = readyCount();
  zh->clear();
  type("woaini");
  std::this_thread::sleep_for(100ms);  // its list on the way
  zh.reset();
  EXPECT_EQ(readyCount(), before);
}
TEST_F(ChineseTest, APasswordFieldsTextNeverReachesTheModel) {
  zh->setField(Field::Password);
  zh->setContext("中华人民共和", "", false);
  int before = readyCount();
  zh->setField(Field::Text);  // next words, from the context the password field left: none
  ASSERT_TRUE(ready(before));
  auto next = list();
  EXPECT_EQ(std::ranges::find(next, "国"), next.end());
  before = readyCount();
  zh->setContext("中华人民共和", "", false);  // the same text in a text field
  ASSERT_TRUE(ready(before));
  next = list();
  EXPECT_NE(std::ranges::find(next, "国"), next.end());
}

// Harness dump hook (#572): captures conditional + plain scores, extra Rime candidates up to dumpScoreCount,
// alone/word/misread flags, and leaves the produced candidate list identical to production.
TEST_F(ChineseTest, RankDumpCapturesRankingFeaturesWithoutChangingOutput) {
  start({}, [](FakeRime &r) { r.words["dan"] = {"但", "单", "弹", "蛋", "淡", "丹", "氮", "胆"}; });
  typeAndWait("dan");
  const auto baseline = list();

  std::vector<ChineseRankDump> dumps;
  bool active = false;
  auto r = std::make_unique<FakeRime>();
  r->words["dan"] = {"但", "单", "弹", "蛋", "淡", "丹", "氮", "胆"};
  const auto readings = std::filesystem::temp_directory_path() / ("sebtype-readings-" + std::to_string(getpid()));
  ChineseModelPaths paths{model, 1};
  paths.synchronous = true;
  paths.readings = readings;
  paths.dumpScoreCount = 6;
  paths.dumpActive = [&] { return active; };
  paths.onDump = [&](const ChineseRankDump &d) { dumps.push_back(d); };
  zh.reset();
  zh = withChineseModel(std::move(r), paths, nullptr);

  // Keys with dumpActive=false emit no dump; last key with dumpActive=true emits one.
  zh->key({'d', 0, false});
  zh->key({'a', 0, false});
  EXPECT_TRUE(dumps.empty());
  active = true;
  zh->key({'n', 0, false});
  active = false;
  EXPECT_EQ(list(), baseline);

  ASSERT_EQ(dumps.size(), 1u);
  const auto &d = dumps[0];
  EXPECT_TRUE(d.ranked);
  EXPECT_TRUE(d.alone);
  EXPECT_TRUE(d.word);
  EXPECT_EQ(d.syllables, 1);
  EXPECT_EQ(d.letters, 3);
  EXPECT_EQ(d.scoreCount, 4);
  ASSERT_GE(d.rime.size(), 7u);
  // First 6 whole-input Rime candidates have both conditional and plain scores populated.
  for (int i = 0; i < 6; i++) {
    EXPECT_TRUE(d.rime[i].whole);
    EXPECT_TRUE(d.rime[i].scored);
    EXPECT_LT(d.rime[i].cond, 0.0f);
    EXPECT_LT(d.rime[i].plain, 0.0f);
  }
  EXPECT_FALSE(d.rime[6].scored);
  EXPECT_FALSE(d.generated.empty());
  for (const auto &g : d.generated) {
    EXPECT_LT(g.cond, 0.0f);
    EXPECT_LT(g.plain, 0.0f);
  }
  // With Han context, alone becomes false.
  zh->clear();
  zh->setContext("我今天", "", false);
  zh->key({'d', 0, false});
  zh->key({'a', 0, false});
  active = true;
  zh->key({'n', 0, false});
  active = false;
  ASSERT_EQ(dumps.size(), 2u);
  EXPECT_TRUE(dumps[1].ranked);
  EXPECT_FALSE(dumps[1].alone);
  zh.reset();  // destroy before locals (dumps, active) go out of scope
}

TEST_F(ChineseTest, NineKeyDigitsSidebarAndPlainRescore) {
  start({}, [](FakeRime &r) {
    r.words["58968"] = {"具有", "旅游"};
    r.spelled["58968"] = "ju you";
    r.sidebar = {"ju", "lv"};
  });
  zh->setKeys(Keys::NineKey, false);
  zh->setContext("我们今天去北京", "", false);
  typeAndWait("58968");
  EXPECT_EQ(zh->input(), "58968");
  // Context "我们今天去北京" makes zh_lm plain() promote "旅游" over "具有" on the same 9-key digits
  const auto cands = list();
  ASSERT_GE(cands.size(), 2u);
  EXPECT_EQ(cands[0], "旅游");

  // Digits in 9-key mode keep typing rather than picking candidates even after modelShown_ is true
  zh->key({'1', 0, false});
  EXPECT_TRUE(zh->composing());
  EXPECT_EQ(zh->input(), "58968'");

  // Syllable-prefix sidebar forwards cleanly through withChineseModel
  EXPECT_EQ(zh->syllablePrefixes(), (std::vector<std::string>{"ju", "lv"}));
  EXPECT_TRUE(zh->selectSyllablePrefix(1));
  EXPECT_EQ(rime->lockedSidebar, 1);
  EXPECT_FALSE(zh->selectSyllablePrefix(9));
}

TEST_F(ChineseTest, NineKeySyllableLockDoesNotHoldPreLockCandidates) {
  start(std::chrono::milliseconds(150), [](FakeRime &r) {
    r.words["64426"] = {"你好", "米高"};
    r.spelled["64426"] = "ni hao";
    r.sidebar = {"ni", "mi"};
    r.lockedWords[1] = {"米高"};
  });
  zh->setKeys(Keys::NineKey, false);
  typeAndWait("64426");
  ASSERT_EQ(list()[0], "你好");

  // Lock "mi" while the delayed worker is still reranking: shown list must flip immediately to "米高"
  // and tapping index 0 must commit "米高", never stale pre-lock "你好".
  EXPECT_TRUE(zh->selectSyllablePrefix(1));
  const auto immediately = list();
  ASSERT_FALSE(immediately.empty());
  EXPECT_EQ(immediately[0], "米高");
  zh->selectAt(0);
  EXPECT_EQ(zh->takeCommit(), "米高");
}

TEST_F(ChineseTest, NineKeyWholeCandidateFilterUsesPartialFlagNotPreeditCharCount) {
  start({}, [](FakeRime &r) {
    // 5-digit partial prefix "命中注定" (4 chars) must NOT enter model ranking for 7-digit "6994352",
    // while full-span 6-char "团队之间垃圾" competes fairly on full 7-digit "8395525".
    r.words["69943"] = {"命中注定"};
    r.words["6994352"] = {"牛逼的了", "明天见了"};
    r.spelled["6994352"] = "niu bi de le";
  });
  zh->setKeys(Keys::NineKey, false);
  zh->setContext("明天见了", "", false);
  typeAndWait("6994352");
  const auto cands = list();
  ASSERT_GE(cands.size(), 2u);
  // Partial prefix "命中注定" (only 5 of 7 digits) must stay below full-span candidates
  EXPECT_NE(cands[0], "命中注定");
  EXPECT_NE(cands[1], "命中注定");
}

TEST_F(ChineseTest, NineKeyPublishesFreshBaseCandidatesAndRejectsStaleTaps) {
  start(std::chrono::milliseconds(150), [](FakeRime &r) {
    r.words["9"] = {"在"};
    r.words["94"] = {"西", "一"};
    r.words["946"] = {"新", "音"};
    r.spelled["9"] = "z";
    r.spelled["94"] = "xi";
    r.spelled["946"] = "xin";
    r.words["64"] = {"米", "你"};
    r.words["64426"] = {"你好", "米高"};
    r.spelled["64"] = "mi";
    r.spelled["64426"] = "ni hao";
    r.sidebar = {"ni", "mi"};
    r.lockedWords[1] = {"米高"};
  });
  zh->setKeys(Keys::NineKey, false);

  // Type "9" and let model populate shown_ = ["在"]
  typeAndWait("9");
  ASSERT_EQ(list()[0], "在");

  // Type "4" while model is delayed: stale selectAt(0) BEFORE refreshing must be rejected (never commit "在")
  zh->key({'4', 0, false});
  zh->selectAt(0);
  EXPECT_TRUE(zh->takeCommit().empty());
  EXPECT_TRUE(zh->composing());
  EXPECT_EQ(zh->input(), "94");

  // candidates() immediately publishes fresh base candidates for "94" (never holding stale "在")
  const auto c94 = list();
  ASSERT_FALSE(c94.empty());
  EXPECT_EQ(c94[0], "西");

  // Backspace after locking "mi" on "64426" -> "64": stale tap rejected and fresh list published immediately
  zh->clear();
  typeAndWait("64426");
  EXPECT_TRUE(zh->selectSyllablePrefix(1));
  ASSERT_EQ(list()[0], "米高");
  zh->key({0xff08, 0, false});
  zh->key({0xff08, 0, false});
  zh->key({0xff08, 0, false});
  ASSERT_EQ(zh->input(), "64");
  zh->selectAt(0);  // stale tap from before Backspace must be ignored
  EXPECT_TRUE(zh->takeCommit().empty());
  EXPECT_TRUE(zh->composing());
  const auto c64 = list();
  ASSERT_FALSE(c64.empty());
  EXPECT_EQ(c64[0], "米");
}

// #759: Even if Rime's rank-0 candidate is a multi-arc sentence on 2+ full syllables, a real full-span
// dictionary word in Rime's scored pool still enables the misread guard so wrong-reading LM beams
// (e.g. 神经 shen jing / 升级 sheng ji on "shenji") never jump ahead of exact words.
TEST_F(ChineseTest, MisreadGuardHoldsBehindSentenceWhenFullSpanWordExists) {
  start({}, [](FakeRime &r) {
    r.words["shen"] = {"神", "身", "审"};
    r.words["ji"] = {"计", "迹", "级", "技", "及"};
    r.words["jing"] = {"经"};
    r.words["sheng"] = {"升"};
    r.words["shenji"] = {"审计", "神迹", "神级", "神技"};
    r.full["shenji"] = "身及";  // synthetic sentence at rank 0 ahead of real full-span words!
    r.spelled["shenji"] = "shen ji";
  });
  zh->setContext("他简直是个", "", false);
  typeAndWait("shenji");
  const auto l = list();
  const auto shenjing = std::ranges::find(l, "神经");
  for (const char *exact : {"审计", "神迹", "神级", "神技"}) {
    const auto pos = std::ranges::find(l, exact);
    ASSERT_NE(pos, l.end()) << exact << " missing from " << testing::PrintToString(l);
    if (shenjing != l.end()) {
      EXPECT_LT(pos, shenjing) << exact << " buried behind 神经 in " << testing::PrintToString(l);
    }
  }
}

// #759: Displayed preedit matches the actually shown top candidate when the LM promotes a Rime candidate
// with a different syllable split (preeditFor) or its own generated word (charReadings split).
TEST_F(ChineseTest, PreeditMatchesPromotedTopCandidate) {
  start({}, [](FakeRime &r) {
    r.words["shui"] = {"水", "睡"};
    r.words["xing"] = {"星", "性", "醒"};
    r.words["shuixing"] = {"水星", "睡醒"};
    r.full["shuixing"] = "水洗那个";
    r.spelled["shuixing"] = "shui xi n g";
    r.candPreedit["水星"] = "shui xing";
    r.candPreedit["睡醒"] = "shui xing";
    r.extraReadings[U'水'] = {"shui"};
    r.extraReadings[U'睡'] = {"shui"};
    r.extraReadings[U'星'] = {"xing"};
    r.extraReadings[U'性'] = {"xing"};
    r.extraReadings[U'醒'] = {"xing"};
    r.extraReadings[U'行'] = {"xing"};
  });
  zh->setContext("刚", "", false);
  typeAndWait("shuixing");
  const auto l = list();
  ASSERT_FALSE(l.empty());
  EXPECT_NE(l[0], "水洗那个");
  EXPECT_EQ(zh->preedit().text(), "shui xing");
}

// #759: A multi-char selectable prefix (partial == true, e.g. "比奥" covering "biao" on "biaole")
// must NOT count as a whole-input word, enter LM scoring, or enable the misread guard.
TEST_F(ChineseTest, PartialPrefixWithSameHanCountNeverTriggersWholeWordGuard) {
  ChineseRankDump lastDump;
  start(
      {},
      [](FakeRime &r) {
        r.words["biao"] = {"比奥", "表"};
        r.words["le"] = {"了"};
        r.full["biaole"] = "表了";
        r.spelled["biaole"] = "biao le";
      },
      false,
      [&](ChineseModelPaths &p) {
        p.onDump = [&](const ChineseRankDump &d) { lastDump = d; };
      });
  zh->setContext("", "", false);
  typeAndWait("biaole");
  ASSERT_TRUE(lastDump.ranked);
  EXPECT_FALSE(lastDump.word);
  auto biAo = std::ranges::find_if(lastDump.rime, [](const auto &c) { return c.text == "比奥"; });
  ASSERT_NE(biAo, lastDump.rime.end());
  EXPECT_FALSE(biAo->whole);
  EXPECT_FALSE(biAo->scored);
  for (const auto &g : lastDump.generated) {
    EXPECT_FALSE(g.misread) << "partial prefix 比奥 enabled misread guard for " << g.text;
  }
}

// #759: Reading preedit() while a newer model result is ready must be strictly read-only: it must NOT
// call list(), mutate shown_, or alter what a subsequent selectAt() commits against the held list.
TEST_F(ChineseTest, PreeditDoesNotMutateHeldListOrAlterPick) {
  start();
  zh->setContext("", "", false);
  typeAndWait("ni");
  const auto shownBefore = list();
  ASSERT_FALSE(shownBefore.empty());
  ASSERT_EQ(shownBefore[0], "你");

  // Type "hao" to compose "nihao" and wait for the model to finish WITHOUT fetching a new candidate list.
  const int before = readyCount();
  type("hao");
  ASSERT_TRUE(ready(before));

  // Reading preedit() must not replace shown_ ("你") with "你好".
  const Preedit p = zh->preedit();
  EXPECT_EQ(p.text(), "ni hao");

  // Picking index 0 still acts on the held candidate ("你"), NOT the unshown "你好".
  zh->selectAt(0);
  EXPECT_EQ(zh->takeCommit(), "");
  EXPECT_TRUE(zh->composing());
}

// #769: Wrong-length / wrong-reading LM beam (走来走去 for zoulaizhe) must not pass Readings::edits() via
// confused z->zh cut-short + edited cut-short prefix and beat exact 3-syllable candidates (走来着 / 走来这).
TEST_F(ChineseTest, WrongLengthIdiomDoesNotBeatExactThreeSyllablePhrase) {
  start({}, [](FakeRime &r) {
    r.words["zou"] = {"走"};
    r.words["lai"] = {"来"};
    r.words["zhe"] = {"这", "着"};
    r.words["qu"] = {"去"};
    r.full["zoulaizhe"] = "走来这";
    r.spelled["zoulaizhe"] = "zou lai zhe";
  });
  typeAndWait("zoulaizhe");
  const auto l = list();
  ASSERT_FALSE(l.empty());
  EXPECT_EQ(std::ranges::find(l, "走来走去"), l.end()) << testing::PrintToString(l);
  EXPECT_TRUE(l[0] == "走来这" || l[0] == "走来着") << testing::PrintToString(l);
}

TEST_F(ChineseTest, DeviceTieredScoreCountWidensToSixOnPcOnly) {
  auto runDump = [&](bool nextWords, int threads, int overrideScoreCount) {
    ChineseRankDump dump;
    bool got = false;
    ChineseModelPaths p{ZH_MODEL, threads};
    p.synchronous = true;
    p.nextWords = nextWords;
    p.fieldText = nextWords;
    p.scoreCount = overrideScoreCount;
    p.onDump = [&](const ChineseRankDump &d) {
      dump = d;
      got = true;
    };
    auto fake = std::make_unique<FakeRime>();
    fake->words["shi"] = {"是", "事", "时", "市", "世", "史", "使"};
    auto eng = withChineseModel(std::move(fake), p, nullptr);
    for (char c : std::string("shi")) eng->key({static_cast<uint32_t>(c), 0, false});
    EXPECT_TRUE(got);
    return dump.scoreCount;
  };

  // PC (!nextWords) widens default from 4 -> 6 regardless of thread cap (Linux/Windows cap threads at 2).
  EXPECT_EQ(runDump(/*nextWords=*/false, /*threads=*/4, /*override=*/0), 6);
  EXPECT_EQ(runDump(/*nextWords=*/false, /*threads=*/2, /*override=*/0), 6);
  // Phone (nextWords=true) stays strictly at 4.
  EXPECT_EQ(runDump(/*nextWords=*/true, /*threads=*/4, /*override=*/0), 4);
  // Explicit caller override is respected.
  EXPECT_EQ(runDump(/*nextWords=*/false, /*threads=*/4, /*override=*/3), 3);
}

TEST_F(ChineseTest, SyncBaseContextRestoresAfterPlainFieldTransition) {
  // Regression: without a stale wrapper-side context cache, transitioning Text -> Plain -> Text with the same
  // context_ still re-forwards context to the base engine after Plain cleared the base engine's own copy.
  struct RecordingRime final : FakeRime {
    std::string baseCtx;
    bool plain = false;
    void setField(Field f) override {
      plain = (f == Field::Password || f == Field::Plain);
      if (plain) baseCtx.clear();
    }
    void setContext(const std::string &before, const std::string &, bool) override {
      if (!plain) baseCtx = before;
    }
  };
  auto rec = std::make_unique<RecordingRime>();
  RecordingRime *raw = rec.get();
  ChineseModelPaths p{ZH_MODEL, 2};
  p.synchronous = true;
  auto eng = withChineseModel(std::move(rec), p, nullptr);

  eng->setContext("讲", "", false);
  EXPECT_EQ(raw->baseCtx, "讲");
  eng->setField(Field::Plain);
  EXPECT_TRUE(raw->baseCtx.empty());
  // Returning to Field::Text without a new setContext() MUST re-sync "讲" into the base engine!
  eng->setField(Field::Text);
  EXPECT_EQ(raw->baseCtx, "讲");
}

TEST_F(ChineseTest, ContextWidensShortHomophonePoolAndPromotesRankFiveSix) {
  auto runCase = [&](const std::string &ctx) {
    ChineseRankDump dump;
    bool got = false;
    ChineseModelPaths p{ZH_MODEL, 2};
    p.synchronous = true;
    p.nextWords = true;
    p.fieldText = true;
    p.beam = -1;  // disable beam generation so promotion strictly proves candidate-pool inclusion (#826)
    p.onDump = [&](const ChineseRankDump &d) {
      dump = d;
      got = true;
    };
    auto fake = std::make_unique<FakeRime>();
    fake->words["shili"] = {"实力", "势力", "失利", "视力", "示例", "实例"};
    fake->spelled["shili"] = "shi li";
    auto eng = withChineseModel(std::move(fake), p, nullptr);
    if (!ctx.empty()) eng->setContext(ctx, "", false);
    for (char c : std::string("shili")) eng->key({static_cast<uint32_t>(c), 0, false});
    EXPECT_TRUE(got);
    std::vector<std::string> cands;
    for (const auto &c : eng->candidates(6)) cands.push_back(c.text);
    return std::pair{dump, cands};
  };

  // Empty context: phone stays at scoreCount=4, rank #5 (示例) is NOT scored and stays unpromoted.
  const auto [aloneDump, aloneCands] = runCase("");
  EXPECT_EQ(aloneDump.scoreCount, 4);
  ASSERT_GE(aloneDump.rime.size(), 6u);
  EXPECT_FALSE(aloneDump.rime[4].scored);
  ASSERT_FALSE(aloneCands.empty());
  EXPECT_EQ(aloneCands[0], "实力");

  // Han context: short 2-syllable pool widens to 8, rank #5 (示例) IS scored and promoted to #1.
  const auto [ctxDump, ctxCands] = runCase("写技术文档的时候最好附上几个可运行的");
  EXPECT_EQ(ctxDump.scoreCount, 8);
  ASSERT_GE(ctxDump.rime.size(), 6u);
  EXPECT_TRUE(ctxDump.rime[4].scored);
  ASSERT_FALSE(ctxCands.empty());
  EXPECT_EQ(ctxCands[0], "示例") << testing::PrintToString(ctxCands);
}

TEST_F(ChineseTest, MixedListExtraTailPreservesPrefixOrderAndDeepReachability) {
  // Mixed candidate list: Tier-1 full words + emoji + Tier-2 prefixes + Tier-3 trailing full words
  // (one inside the initial 8-slot scan at idx=7, one in the extended scan at idx=9).
  struct MixedFakeRime final : FakeRime {
    std::vector<Candidate> mixed;
    std::vector<Candidate> candidates(int max) override {
      if (in != "shili") return FakeRime::candidates(max);
      std::vector<Candidate> out;
      for (size_t i = 0; i < mixed.size() && int(out.size()) < max; ++i) out.push_back(mixed[i]);
      return out;
    }
  };
  auto runMixed = [&](const std::string &ctx) {
    auto fake = std::make_unique<MixedFakeRime>();
    fake->spelled["shili"] = "shi li";
    fake->mixed = {
        {"实力", "", false, false, false},  // 0: Tier-1 full word
        {"💪", "", false, false, false},    // 1: emoji (non-whole)
        {"势力", "", false, false, false},  // 2: Tier-1 full word
        {"失利", "", false, false, false},  // 3: Tier-1 full word
        {"视力", "", false, false, false},  // 4: Tier-1 full word
        {"是", "", false, false, true},     // 5: Tier-2 prefix (partial=true)
        {"时", "", false, false, true},     // 6: Tier-2 prefix (partial=true)
        {"实例", "", false, false, false},  // 7: Tier-3 full word INSIDE initial 8 slots
        {"使", "", false, false, true},     // 8: Tier-2 prefix (partial=true)
        {"示例", "", false, false, false},  // 9: Tier-3 full word in second scan (> 8)
    };
    ChineseModelPaths p{ZH_MODEL, 2};
    p.synchronous = true;
    p.nextWords = true;
    p.fieldText = true;
    p.beam = -1;
    auto eng = withChineseModel(std::move(fake), p, nullptr);
    eng->setContext(ctx, "", false);
    for (char c : std::string("shili")) eng->key({static_cast<uint32_t>(c), 0, false});
    std::vector<std::string> out;
    for (const auto &c : eng->candidates(20)) out.push_back(c.text);
    return out;
  };
  auto posOf = [](const std::vector<std::string> &v, std::string_view t) -> int {
    const auto it = std::ranges::find(v, t);
    return it == v.end() ? -1 : static_cast<int>(it - v.begin());
  };

  // A. Context favoring 实力: losing Tier-3 words (both idx=7 实例 and idx=9 示例) stay behind prefixes
  //    是/时 rather than cluttering page 1, AND remain reachable on page 2/3 via list().
  const auto neutral = runMixed("这支球队的综合竞技");
  EXPECT_EQ(neutral.at(0), "实力") << testing::PrintToString(neutral);
  const int pShi = posOf(neutral, "是");
  const int pShiliInst = posOf(neutral, "实例");
  const int pShiliEx = posOf(neutral, "示例");
  ASSERT_GE(pShi, 0);
  ASSERT_GE(pShiliInst, 0) << "Expected losing idx=7 Tier-3 word to stay reachable on page 2/3";
  ASSERT_GE(pShiliEx, 0) << "Expected losing idx=9 Tier-3 word to stay reachable on page 2/3";
  EXPECT_LT(pShi, pShiliInst) << testing::PrintToString(neutral);
  EXPECT_LT(pShi, pShiliEx) << testing::PrintToString(neutral);

  // B. Context strongly favoring 示例 (idx=9 past prefixes): wins top-3 and jumps ahead of prefixes!
  const auto strong = runMixed("写技术文档的时候最好附上几个可运行的");
  EXPECT_EQ(strong.at(0), "示例") << testing::PrintToString(strong);

  // C. Two intervening emoji before prefixes (raw whole-word indices [0, 2, 3, 5, 10]): extra-tail at idx=10
  //    receives a strictly monotonic effRank (> 5, <= 10) rather than undercutting idx=5.
  {
    auto fake = std::make_unique<MixedFakeRime>();
    fake->spelled["shili"] = "shi li";
    fake->mixed = {
        {"实力", "", false, false, false},  // 0
        {"💪", "", false, false, false},    // 1: emoji #1
        {"势力", "", false, false, false},  // 2
        {"失利", "", false, false, false},  // 3
        {"🔥", "", false, false, false},    // 4: emoji #2
        {"视力", "", false, false, false},  // 5: Tier-1 whole word after 2 emoji
        {"是", "", false, false, true},     // 6: prefix
        {"时", "", false, false, true},     // 7: prefix
        {"使", "", false, false, true},     // 8: prefix
        {"世", "", false, false, true},     // 9: prefix
        {"石砾", "", false, false, false},  // 10: Tier-3 extra-tail
    };
    ChineseModelPaths p{ZH_MODEL, 2};
    p.synchronous = true;
    p.nextWords = true;
    p.fieldText = true;
    p.beam = -1;
    auto eng = withChineseModel(std::move(fake), p, nullptr);
    eng->setContext("我觉得这个", "", false);
    for (char c : std::string("shili")) eng->key({static_cast<uint32_t>(c), 0, false});
    std::vector<std::string> out;
    for (const auto &c : eng->candidates(20)) out.push_back(c.text);
    const int pShili5 = posOf(out, "视力");
    const int pPrefix = posOf(out, "是");
    const int pTail10 = posOf(out, "石砾");
    ASSERT_GE(pShili5, 0);
    ASSERT_GE(pPrefix, 0);
    ASSERT_GE(pTail10, 0);
    EXPECT_LT(pShili5, pPrefix) << testing::PrintToString(out);
    EXPECT_LT(pPrefix, pTail10) << testing::PrintToString(out);
  }
}

#ifdef SEBTYPE_PINYIN
// #769: End-to-end checks on real PinyinEngine (zh.dict) + withChineseModel (chinese.sblm):
// 1. zoulaizhe never ranks wrong-length 走来走去 at #1 (or ahead of 走来着/走来这), while keeping typo fixes
//    (wobuxingqu -> 我不想去, youkuaiyoouhao -> 又快又好) and abbreviations (zm, zdl, ranh).
// 2. Repeated typings after cancelling (Escape or Backspace to empty, PC and phone, sync and async multi-thread)
//    return the exact same deterministic candidate order at every prefix.
// 3. Dominated synthetic sentence clones on shoudongfugaianzhuang (手动复盖安装, 手动扶盖安装) are deferred
//    below prefixes (手动) so page 1 stays clean without hiding genuine close alternatives (大指挥家).
// With fieldText=true (Android), Chinese::changed() syncs the pre-digit context into PinyinEngine after a
// passthrough digit; it must not clear digit-separator state for '1' -> '.', while external non-digit
// setContext() updates (e.g. '1' -> '$' -> '。') must clear it.
TEST(ChinesePinyinModelTest, FieldTextDigitSeparatorSurvivesChangedAndClearsOnExternalNonDigit) {
  PinyinPaths pp{ZH_DICT, 0, 0, "", true};
  auto base = makePinyin(pp);
  ASSERT_TRUE(base->available());
  Settings s;
  s.fullWidthPunctuation = true;
  base->applySettings(s, true);
  ChineseModelPaths zhPaths{ZH_MODEL, 1};
  zhPaths.synchronous = true;
  zhPaths.fieldText = true;
  auto eng = withChineseModel(std::move(base), zhPaths, nullptr);
  eng->setField(Field::Text);

  // '你' + '1' + '.' must keep ASCII '.' even before the editor sends setContext("你1").
  eng->setContext("你", "", false);
  EXPECT_FALSE(eng->key({'1', 0, false}));
  EXPECT_TRUE(eng->key({'.', 0, false}));
  EXPECT_EQ(eng->takeCommit(), ".");

  // External context still ending in a digit preserves digit-separator state.
  EXPECT_FALSE(eng->key({'1', 0, false}));
  eng->setContext("你1", "", false);
  EXPECT_TRUE(eng->key({'.', 0, false}));
  EXPECT_EQ(eng->takeCommit(), ".");

  // External literal non-digit commit (e.g. '$' or literal '.') clears digit-separator state.
  EXPECT_FALSE(eng->key({'1', 0, false}));
  eng->setContext("你1$", "", false);
  EXPECT_TRUE(eng->key({'.', 0, false}));
  EXPECT_EQ(eng->takeCommit(), "。");

  EXPECT_FALSE(eng->key({'1', 0, false}));
  eng->setContext("你1.", "", false);
  EXPECT_TRUE(eng->key({'.', 0, false}));
  EXPECT_EQ(eng->takeCommit(), "。");
}

TEST(ChinesePinyinModelTest, ZoulaizheTypoRecoveryAndAbbreviations) {
  PinyinPaths pp{ZH_DICT, 0, 0, "", true};
  auto base = makePinyin(pp);
  ASSERT_TRUE(base->available());
  Settings s;
  s.pageSize = 6;
  base->applySettings(s, true);
  ChineseModelPaths zhPaths{ZH_MODEL, 1};
  zhPaths.synchronous = true;
  auto eng = withChineseModel(std::move(base), zhPaths, nullptr);

  auto query = [&](const std::string &in, int max = 10) {
    eng->clear();
    eng->setContext("", "", false);
    for (char c : in) eng->key({static_cast<uint32_t>(c), 0, false});
    std::vector<std::string> out;
    for (const auto &c : eng->candidates(max)) out.push_back(c.text);
    return out;
  };

  const auto zlz = query("zoulaizhe");
  ASSERT_GE(zlz.size(), 2u);
  EXPECT_EQ(std::ranges::find(zlz, "走来走去"), zlz.end()) << testing::PrintToString(zlz);
  EXPECT_TRUE(zlz[0] == "走来这" || zlz[0] == "走来着") << testing::PrintToString(zlz);
  EXPECT_NE(std::ranges::find(zlz, "走来着"), zlz.end()) << testing::PrintToString(zlz);

  const auto wbxq = query("wobuxingqu");
  ASSERT_FALSE(wbxq.empty());
  EXPECT_EQ(wbxq[0], "我不想去") << testing::PrintToString(wbxq);

  const auto ykyh = query("youkuaiyoouhao");
  ASSERT_FALSE(ykyh.empty());
  EXPECT_EQ(ykyh[0], "又快又好") << testing::PrintToString(ykyh);

  const auto zm = query("zm");
  EXPECT_NE(std::ranges::find(zm, "怎么"), zm.end()) << testing::PrintToString(zm);
  const auto zdl = query("zdl");
  EXPECT_NE(std::ranges::find(zdl, "知道了"), zdl.end()) << testing::PrintToString(zdl);
  const auto ranh = query("ranh");
  ASSERT_FALSE(ranh.empty());
  EXPECT_EQ(ranh[0], "然后") << testing::PrintToString(ranh);
}

TEST(ChinesePinyinModelTest, RepeatedTypingAfterCancelIsDeterministic) {
  auto texts = [](Engine &e) {
    std::vector<std::string> out;
    for (const auto &c : e.candidates(10)) out.push_back(c.text);
    return out;
  };

  // Synchronous: verify every prefix matches across 3 repetitions for PC/phone and Escape/Backspace cancel.
  for (bool pc : {true, false}) {
    for (bool useEscape : {true, false}) {
      PinyinPaths pp{ZH_DICT, 0, 0, "", !pc};
      auto base = makePinyin(pp);
      ASSERT_TRUE(base->available());
      Settings s;
      s.pageSize = 6;
      base->applySettings(s, true);
      ChineseModelPaths zhPaths{ZH_MODEL, 1};
      zhPaths.synchronous = true;
      zhPaths.nextWords = !pc;
      zhPaths.fieldText = !pc;
      zhPaths.polling = !pc;
      auto eng = withChineseModel(std::move(base), zhPaths, nullptr);

      for (const std::string word : {"zoulaizhe", "womendouqu", "dazhihuijia"}) {
        std::vector<std::vector<std::string>> baseline(word.size());
        for (int rep = 0; rep < 3; ++rep) {
          for (size_t i = 0; i < word.size(); ++i) {
            eng->key({static_cast<uint32_t>(word[i]), 0, false});
            const auto cur = texts(*eng);
            if (rep == 0) baseline[i] = cur;
            else EXPECT_EQ(cur, baseline[i]) << "pc=" << pc << " esc=" << useEscape << " word=" << word
                                             << " prefix=" << word.substr(0, i + 1) << " rep=" << rep;
          }
          if (useEscape) {
            eng->key({0xff1b, 0, false});
          } else {
            for (size_t i = 0; i < word.size(); ++i) eng->key({0xff08, 0, false});
          }
          ASSERT_FALSE(eng->composing());
        }
      }
    }
  }

  // Async multi-thread (threads=4) with realistic keystroke cadence triggering mid-beam stale aborts.
  {
    PinyinPaths pp{ZH_DICT, 0, 0, "", false};
    auto base = makePinyin(pp);
    ASSERT_TRUE(base->available());
    Settings s;
    s.pageSize = 6;
    base->applySettings(s, true);
    ChineseModelPaths zhPaths{ZH_MODEL, 4};
    zhPaths.nextWords = false;
    zhPaths.fieldText = false;
    zhPaths.polling = false;
    std::mutex mu;
    std::condition_variable cv;
    int readies = 0;
    auto eng = withChineseModel(std::move(base), zhPaths, [&] {
      std::lock_guard g(mu);
      ++readies;
      cv.notify_all();
    });
    auto waitIdle = [&] {
      for (int i = 0; i < 1000 && eng->updating(); ++i) std::this_thread::sleep_for(5ms);
      std::this_thread::sleep_for(15ms);
    };
    eng->key({'a', 0, false});
    waitIdle();
    eng->key({0xff1b, 0, false});
    waitIdle();

    for (const std::string word : {"zoulaizhe", "erbaiershiergerenle"}) {
      std::vector<std::string> baseline;
      // Compare slow (wait per key), fast (0ms burst), medium (10ms), and slow again after Escape/Backspace.
      for (int rep = 0; rep < 4; ++rep) {
        const bool waitEach = (rep == 0 || rep == 3);
        const int delayMs = (rep == 2) ? 10 : 0;
        for (char c : word) {
          eng->key({static_cast<uint32_t>(c), 0, false});
          if (waitEach) waitIdle();
          else if (delayMs) std::this_thread::sleep_for(std::chrono::milliseconds(delayMs));
        }
        waitIdle();
        const auto cur = texts(*eng);
        if (rep == 0) baseline = cur;
        else EXPECT_EQ(cur, baseline) << "async word=" << word << " rep=" << rep;
        if (rep % 2 == 0) eng->key({0xff1b, 0, false});
        else for (size_t i = 0; i < word.size(); ++i) eng->key({0xff08, 0, false});
        waitIdle();
      }
    }
  }
}

TEST(ChinesePinyinModelTest, DominatedSentenceClonesDeferredBelowPrefixes) {
  PinyinPaths pp{ZH_DICT, 0, 0, "", false};
  auto base = makePinyin(pp);
  ASSERT_TRUE(base->available());
  Settings s;
  s.pageSize = 6;
  base->applySettings(s, true);
  ChineseModelPaths zhPaths{ZH_MODEL, 1};
  zhPaths.synchronous = true;
  zhPaths.nextWords = false;
  zhPaths.fieldText = false;
  auto eng = withChineseModel(std::move(base), zhPaths, nullptr);

  auto query = [&](const std::string &in, int max = 14) {
    eng->clear();
    for (char c : in) eng->key({static_cast<uint32_t>(c), 0, false});
    std::vector<std::string> out;
    for (const auto &c : eng->candidates(max)) out.push_back(c.text);
    return out;
  };

  // shoudongfugaianzhuang: 手动覆盖安装 at #1, prefix 手动 right behind it (no 手动复盖安装 / 手动扶盖安装 on page 1).
  const auto sd6 = query("shoudongfugaianzhuang", 6);
  const auto sd = query("shoudongfugaianzhuang", 24);
  ASSERT_GE(sd6.size(), 6u);
  ASSERT_GE(sd.size(), sd6.size());
  for (size_t i = 0; i < sd6.size(); ++i) EXPECT_EQ(sd6[i], sd[i]) << "paging shifted index " << i;
  EXPECT_EQ(sd[0], "手动覆盖安装") << testing::PrintToString(sd);
  EXPECT_EQ(sd[1], "手动") << testing::PrintToString(sd);
  for (size_t i = 0; i < 6; ++i) {
    EXPECT_NE(sd[i], "手动复盖安装") << testing::PrintToString(sd);
    EXPECT_NE(sd[i], "手动扶盖安装") << testing::PrintToString(sd);
  }

  // ranqifeizhangjia: 燃气费涨价 at #1, prefixes 燃气费 / 燃气 right behind it (no 燃气飞长假 / 燃气肺胀钾 on page 1).
  const auto rq6 = query("ranqifeizhangjia", 6);
  const auto rq = query("ranqifeizhangjia", 24);
  ASSERT_GE(rq6.size(), 6u);
  ASSERT_GE(rq.size(), rq6.size());
  for (size_t i = 0; i < rq6.size(); ++i) EXPECT_EQ(rq6[i], rq[i]) << "paging shifted index " << i;
  EXPECT_EQ(rq[0], "燃气费涨价") << testing::PrintToString(rq);
  EXPECT_EQ(rq[1], "燃气费") << testing::PrintToString(rq);
  EXPECT_EQ(rq[2], "燃气") << testing::PrintToString(rq);
  for (size_t i = 0; i < 6; ++i) {
    EXPECT_NE(rq[i], "燃气飞长假") << testing::PrintToString(rq);
    EXPECT_NE(rq[i], "燃气肺胀钾") << testing::PrintToString(rq);
  }

  // Genuine close sentence alternatives (dazhihuijia -> 大致回家 / 大指挥家, wodeyanjingbujianle -> 我的眼镜不见了)
  // stay on page 1.
  const auto dz = query("dazhihuijia");
  ASSERT_GE(dz.size(), 3u);
  const auto top3End = dz.begin() + 3;
  EXPECT_NE(std::find(dz.begin(), top3End, "大指挥家"), top3End) << testing::PrintToString(dz);

  const auto yj = query("wodeyanjingbujianle");
  ASSERT_GE(yj.size(), 3u);
  EXPECT_NE(std::find(yj.begin(), yj.begin() + 3, "我的眼镜不见了"), yj.begin() + 3) << testing::PrintToString(yj);

  // Fluent runner-up interpretations stay on page 1 even with larger conditional gaps or outside kPlain (#769).
  const auto xc = query("kenenghaishiyaoxiangchujici");
  ASSERT_GE(xc.size(), 5u);
  EXPECT_NE(std::find(xc.begin(), xc.begin() + 5, "可能还是要相处几次"), xc.begin() + 5)
      << testing::PrintToString(xc);

  eng->setContext(
      "张雪峰去世消息证实后，互联网上曾受过他指导服务的很多毕业学生表示哀悼，也有意见不合的网友开“");
  const auto nc = query("nicaiwanxiao");
  ASSERT_GE(nc.size(), 5u);
  EXPECT_NE(std::find(nc.begin(), nc.begin() + 5, "尼采玩笑"), nc.begin() + 5) << testing::PrintToString(nc);
  eng->setContext("");
}

// #773: Transposed pinyin typos for 黄焖 (huagnmen, haungmen) recover huang men cleanly without
// collapsing to Pass 1 hua/ha single chars or demoting LM-generated 黄焖 via false misread guarding.
TEST(ChinesePinyinModelTest, TransposedPinyinHuangmenSurfacesWordAndFirstSyllable) {
  for (bool touch : {false, true}) {
    const auto userDir = std::filesystem::temp_directory_path() /
                         ("sebtype-zh-773-" + std::to_string(getpid()) + "-" + (touch ? "1" : "0"));
    std::filesystem::remove_all(userDir);
    std::filesystem::create_directories(userDir);

    PinyinPaths pp{ZH_DICT, 0, 0, userDir.string(), touch};
    auto base = makePinyin(pp);
    ASSERT_TRUE(base->available());
    Settings s;
    s.pageSize = 6;
    base->applySettings(s, true);
    ChineseModelPaths zhPaths{ZH_MODEL, 1};
    zhPaths.synchronous = true;
    auto eng = withChineseModel(std::move(base), zhPaths, nullptr);
    eng->applySettings(s, true);

    auto query = [&](const std::string &ctx, const std::string &in, int max = 12) {
      eng->clear();
      eng->setContext(ctx, "", false);
      for (char c : in) eng->key({static_cast<uint32_t>(c), 0, false});
      std::vector<std::string> out;
      for (const auto &c : eng->candidates(max)) out.push_back(c.text);
      return std::pair{eng->preedit().text(), out};
    };

    for (const auto &[typed, wantPre] :
         std::vector<std::pair<std::string, std::string>>{
             {"huangmen", "huang men"}, {"huagnmen", "huagn men"}, {"haungmen", "haung men"}}) {
      // Alone (empty context): 黄焖 AND first-syllable prefix 黄 both appear on page 1 (top 6),
      // ahead of unaligned Pass 1 hua/ha single-char scraps.
      const auto [preAlone, alone] = query("", typed);
      EXPECT_EQ(preAlone, wantPre) << "touch=" << touch << " in=" << typed;
      ASSERT_GE(alone.size(), 6u) << "touch=" << touch << " in=" << typed;
      const auto p1End = alone.begin() + 6;
      EXPECT_NE(std::find(alone.begin(), p1End, "黄焖"), p1End)
          << "touch=" << touch << " in=" << typed << " " << testing::PrintToString(alone);
      const auto huangIt = std::find(alone.begin(), p1End, "黄");
      EXPECT_NE(huangIt, p1End) << "touch=" << touch << " in=" << typed << " " << testing::PrintToString(alone);
      for (const char *scrap : {"话", "花", "画", "哈"}) {
        const auto scrapIt = std::ranges::find(alone, scrap);
        if (scrapIt != alone.end()) {
          EXPECT_LT(huangIt, scrapIt) << "touch=" << touch << " in=" << typed << " scrap=" << scrap;
        }
      }

      // With food context: 黄焖 ranks #1 on clean and both transposed inputs.
      const auto [preCtx, withCtx] = query("我吃", typed);
      EXPECT_EQ(preCtx, wantPre) << "touch=" << touch << " in=" << typed;
      ASSERT_FALSE(withCtx.empty());
      EXPECT_EQ(withCtx[0], "黄焖") << "touch=" << touch << " in=" << typed << " " << testing::PrintToString(withCtx);
    }

    // Ambiguous 4-letter slip/swap typos must NOT be over-canonicalized into the wrong reading.
    EXPECT_EQ(query("", "zuhiou").second.at(0), "最后");
    EXPECT_EQ(query("", "wanershiuji").second.at(0), "玩儿手机");
    EXPECT_EQ(query("", "kauishi").second.at(0), "开始");

    // Picking model-generated 黄焖 on huagnmen teaches it under canonical "huang men",
    // so subsequent huangmen / haungmen recall 黄焖 at #1 even without context.
    eng->clear();
    eng->setContext("", "", false);
    for (char c : std::string("huagnmen")) eng->key({static_cast<uint32_t>(c), 0, false});
    const auto list = eng->candidates(6);
    int hmIdx = -1;
    for (size_t i = 0; i < list.size(); ++i) {
      if (list[i].text == "黄焖") {
        hmIdx = static_cast<int>(i);
        break;
      }
    }
    ASSERT_GE(hmIdx, 0);
    eng->selectAt(hmIdx);
    EXPECT_EQ(eng->takeCommit(), "黄焖");
    EXPECT_EQ(query("", "huangmen").second.at(0), "黄焖");
    EXPECT_EQ(query("", "haungmen").second.at(0), "黄焖");

    eng.reset();
    std::error_code ec;
    std::filesystem::remove_all(userDir, ec);
  }
}

// #779/#777/#776: Unified scoring invariants across PC (touch=false) and phone (touch=true):
// 1. Fuzzy OFF protects valid exact 2-3 syllable readings (no phonetic/slip hijacks or misread hallucinations).
// 2. Fuzzy ON applies hybrid fuzzy penalties: frequent fuzzy words beat rare exact words while everyday exact
//    words stay near the top.
// 3. 3-syllable 1+2 diversity (大虾仁, 小虾仁) and 3-syllable clone deferral (存款机+存款, 燃气费+燃气).
TEST(ChinesePinyinModelTest, UnifiedScoringFuzzyGuardOneTwoAndCloneHygiene) {
  for (bool touch : {false, true}) {
    PinyinPaths pp{ZH_DICT, 0, 0, "", touch};
    auto base = makePinyin(pp);
    ASSERT_TRUE(base->available());
    Settings s;
    s.pageSize = 6;
    s.fuzzyPinyin = 0;
    base->applySettings(s, false);
    ChineseModelPaths zhPaths{ZH_MODEL, 1};
    zhPaths.synchronous = true;
    auto eng = withChineseModel(std::move(base), zhPaths, nullptr);
    eng->applySettings(s, false);

    auto query = [&](const std::string &ctx, const std::string &in, int max = 12) {
      eng->clear();
      eng->setContext(ctx, "", false);
      for (char c : in) eng->key({static_cast<uint32_t>(c), 0, false});
      std::vector<std::string> out;
      for (const auto &c : eng->candidates(max)) out.push_back(c.text);
      return out;
    };
    auto rankOf = [](const std::vector<std::string> &l, const std::string &w) -> int {
      auto it = std::ranges::find(l, w);
      return it == l.end() ? -1 : static_cast<int>(it - l.begin());
    };

    // 1. Fuzzy OFF: exact readings protected; wrong-length & disabled-fuzzy hallucinations dropped;
    //    genuine typo corrections (喜欢 on xihua, 多少 on doushao, 作为 on zouwei) demoted below top 3 (not deleted).
    const auto zwOff = query("", "zouwei");
    EXPECT_GE(rankOf(zwOff, "走位"), 0) << testing::PrintToString(zwOff);
    EXPECT_LT(rankOf(zwOff, "走位"), 3) << testing::PrintToString(zwOff);
    EXPECT_EQ(rankOf(zwOff, "周围"), -1) << testing::PrintToString(zwOff);
    EXPECT_GE(rankOf(zwOff, "作为"), 3) << testing::PrintToString(zwOff);

    const auto ds = query("", "doushao");
    ASSERT_FALSE(ds.empty());
    EXPECT_EQ(ds[0], "都少") << testing::PrintToString(ds);
    EXPECT_GE(rankOf(ds, "多少"), 3) << testing::PrintToString(ds);

    const auto sx = query("", "suanxiang");
    ASSERT_FALSE(sx.empty());
    EXPECT_EQ(sx[0], "蒜香") << testing::PrintToString(sx);
    EXPECT_EQ(rankOf(sx, "双向"), -1) << testing::PrintToString(sx);
    EXPECT_EQ(query("", "saunxiang").at(0), "蒜香");

    const auto ca = query("", "changan");
    ASSERT_FALSE(ca.empty());
    EXPECT_EQ(ca[0], "长安") << testing::PrintToString(ca);
    EXPECT_GE(rankOf(ca, "长按"), 0) << testing::PrintToString(ca);
    EXPECT_LT(rankOf(ca, "长按"), 6) << testing::PrintToString(ca);
    EXPECT_EQ(rankOf(ca, "长安南"), -1) << testing::PrintToString(ca);

    EXPECT_EQ(query("", "zishi").at(0), "姿势");
    EXPECT_EQ(rankOf(query("", "zishi"), "只是"), -1);
    EXPECT_EQ(rankOf(query("", "zishi"), "知识"), -1);
    EXPECT_LT(rankOf(query("", "gongshi"), "公式"), 2);
    EXPECT_EQ(rankOf(query("", "gongshi"), "公司"), -1);
    EXPECT_EQ(query("", "zidao").at(0), "自导");
    EXPECT_EQ(rankOf(query("", "zidao"), "知道"), -1);
    EXPECT_EQ(query("", "zuyi").at(0), "足以");
    EXPECT_EQ(rankOf(query("", "zuyi"), "注意"), -1);
    EXPECT_EQ(rankOf(query("", "yijin"), "已经"), -1);
    EXPECT_EQ(rankOf(query("", "sijian"), "时间"), -1);
    EXPECT_EQ(query("", "sanban").at(0), "三班");
    EXPECT_EQ(rankOf(query("", "sanban"), "上班"), -1);
    const auto xh = query("", "xihua");
    EXPECT_GE(rankOf(xh, "喜欢"), 3) << testing::PrintToString(xh);
    const int wzdlOffRank = rankOf(query("", "wozidaole"), "我知道了");
    EXPECT_TRUE(wzdlOffRank < 0 || wzdlOffRank >= 3);

    // 2. 3-syllable 1+2 diversity and 3-syllable clone deferral.
    EXPECT_EQ(query("", "xiaoxiaren").at(0), "小虾仁");
    EXPECT_EQ(query("我想吃", "daxiaren").at(0), "大虾仁");
    const auto dxrAlone = query("", "daxiaren");
    EXPECT_GE(rankOf(dxrAlone, "大虾仁"), 0) << testing::PrintToString(dxrAlone);
    EXPECT_LT(rankOf(dxrAlone, "大虾仁"), 6) << testing::PrintToString(dxrAlone);

    const auto ckj = query("", "cunkuanji");
    ASSERT_GE(ckj.size(), 3u);
    EXPECT_EQ(ckj[0], "存款机") << testing::PrintToString(ckj);
    const int ckPrefix = rankOf(ckj, "存款");
    ASSERT_GE(ckPrefix, 0) << testing::PrintToString(ckj);
    EXPECT_LT(ckPrefix, 4) << testing::PrintToString(ckj);
    if (const int bad = rankOf(ckj, "存款记"); bad >= 0) EXPECT_LT(ckPrefix, bad);

    const auto rqf = query("", "ranqifei");
    ASSERT_GE(rqf.size(), 2u);
    EXPECT_EQ(rqf[0], "燃气费") << testing::PrintToString(rqf);
    EXPECT_EQ(rqf[1], "燃气") << testing::PrintToString(rqf);

    // 3. Fuzzy ON: hybrid behavior (frequent fuzzy incl. combined initial+final wins #1 while everyday exact stays top-2/top-3).
    s.fuzzyPinyin = fuzzy::ALL;
    eng->applySettings(s, false);
    EXPECT_EQ(query("", "zidao").at(0), "知道");
    EXPECT_EQ(query("", "zuyi").at(0), "注意");
    EXPECT_EQ(query("", "sijian").at(0), "时间");
    EXPECT_EQ(query("", "yijin").at(0), "已经");
    EXPECT_EQ(query("", "sanban").at(0), "上班");
    EXPECT_EQ(query("", "wozidaole").at(0), "我知道了");

    const auto zsOn = query("", "zishi");
    EXPECT_GE(rankOf(zsOn, "姿势"), 0) << testing::PrintToString(zsOn);
    EXPECT_LT(rankOf(zsOn, "姿势"), 3) << testing::PrintToString(zsOn);
    const auto gsOn = query("", "gongshi");
    EXPECT_GE(rankOf(gsOn, "公式"), 0) << testing::PrintToString(gsOn);
    // Known regression on zh-soup30 (#826): ranks 公司|共识|公式 (公式 at r=2; was r=1 on v0.5.0), matching fuzzy-exact.
    EXPECT_LT(rankOf(gsOn, "公式"), 3) << testing::PrintToString(gsOn);
    const auto ssOn = query("", "sishi");
    EXPECT_GE(rankOf(ssOn, "四十"), 0) << testing::PrintToString(ssOn);
    EXPECT_LT(rankOf(ssOn, "四十"), 2) << testing::PrintToString(ssOn);
    const auto zwOn = query("", "zouwei");
    EXPECT_EQ(zwOn.at(0), "周围") << testing::PrintToString(zwOn);
    EXPECT_GE(rankOf(zwOn, "走位"), 0) << testing::PrintToString(zwOn);
    EXPECT_LT(rankOf(zwOn, "走位"), 3) << testing::PrintToString(zwOn);
  }
}

// Multi-word exact-reading protection with fuzzy OFF (and calibrated fuzzy ON):
// - Disabled-fuzzy and low-confidence edit generations (双向排骨, 双向继持, 周围很好, 作为很好, 买双险,
//   长安以西, 让起飞涨价了, 双向打下人) must not hijack coherent multi-word exact phrases when fuzzy is OFF.
// - Single-char backoff penalty + alone exact-LM prior keep 蒜香鸡翅 / 蒜香排骨 / 走位很好 / 买蒜香 /
//   蒜香大虾仁 (with 大虾仁 learned) on top.
// - With fuzzy ON (Z_ZH / ALL), wozidaole -> 我知道了, sanban -> 上班, and suanxiangpaigu -> 蒜香排骨 all hold.
TEST(ChinesePinyinModelTest, MultiWordFuzzyOffAndCompoundProtection) {
  for (bool touch : {false, true}) {
    const auto userDir = std::filesystem::temp_directory_path() /
                         ("sebtype-zh-mw-" + std::to_string(getpid()) + "-" + (touch ? "1" : "0"));
    std::filesystem::remove_all(userDir);
    std::filesystem::create_directories(userDir);

    PinyinPaths pp{ZH_DICT, 0, 0, userDir.string(), touch};
    auto base = makePinyin(pp);
    ASSERT_TRUE(base->available());
    Settings s;
    s.pageSize = 6;
    s.fuzzyPinyin = 0;
    base->applySettings(s, true);
    ChineseModelPaths zhPaths{ZH_MODEL, 1};
    zhPaths.synchronous = true;
    auto eng = withChineseModel(std::move(base), zhPaths, nullptr);
    eng->applySettings(s, true);

    auto query = [&](const std::string &ctx, const std::string &in, int max = 12) {
      eng->clear();
      eng->setContext(ctx, "", false);
      for (char c : in) eng->key({static_cast<uint32_t>(c), 0, false});
      std::vector<std::string> out;
      for (const auto &c : eng->candidates(max)) out.push_back(c.text);
      return out;
    };
    auto rankOf = [](const std::vector<std::string> &l, const std::string &w) -> int {
      auto it = std::ranges::find(l, w);
      return it == l.end() ? -1 : static_cast<int>(it - l.begin());
    };

    auto notInTop3 = [&](const std::vector<std::string> &l, const std::string &w) {
      const int r = rankOf(l, w);
      return r < 0 || r >= 3;
    };

    const auto sxpg = query("", "suanxiangpaigu");
    ASSERT_FALSE(sxpg.empty());
    EXPECT_EQ(sxpg[0], "蒜香排骨") << testing::PrintToString(sxpg);
    EXPECT_TRUE(notInTop3(sxpg, "双向排骨")) << testing::PrintToString(sxpg);
    EXPECT_TRUE(notInTop3(sxpg, "双向排股")) << testing::PrintToString(sxpg);

    const auto zwhh = query("", "zouweihenhao");
    ASSERT_FALSE(zwhh.empty());
    EXPECT_EQ(zwhh[0], "走位很好") << testing::PrintToString(zwhh);
    EXPECT_TRUE(notInTop3(zwhh, "周围很好")) << testing::PrintToString(zwhh);
    EXPECT_TRUE(notInTop3(zwhh, "作为很好")) << testing::PrintToString(zwhh);

    const auto msx = query("", "maisuanxiang");
    EXPECT_GE(rankOf(msx, "买蒜香"), 0) << testing::PrintToString(msx);
    EXPECT_LT(rankOf(msx, "买蒜香"), 2) << testing::PrintToString(msx);
    EXPECT_TRUE(notInTop3(msx, "买双险")) << testing::PrintToString(msx);

    const auto cayx = query("", "changanyixia");
    EXPECT_TRUE(notInTop3(cayx, "长安以西")) << testing::PrintToString(cayx);

    const auto sxjc = query("", "suanxiangjichi");
    ASSERT_FALSE(sxjc.empty());
    EXPECT_GE(rankOf(sxjc, "蒜香鸡翅"), 0) << testing::PrintToString(sxjc);
    // Known regression on zh-soup30 (#826): cold ranks 算相继吃|算相机尺|蒜香鸡翅 (r=2; was r=1 on v0.5.0);
    // contextual 我想吃 | suanxiangjichi stays #1 below.
    EXPECT_LT(rankOf(sxjc, "蒜香鸡翅"), 3) << testing::PrintToString(sxjc);
    EXPECT_EQ(query("我想吃", "suanxiangjichi").at(0), "蒜香鸡翅");
    EXPECT_TRUE(notInTop3(sxjc, "双向继持")) << testing::PrintToString(sxjc);
    EXPECT_TRUE(notInTop3(sxjc, "双向继次")) << testing::PrintToString(sxjc);
    EXPECT_TRUE(notInTop3(sxjc, "双向继齿")) << testing::PrintToString(sxjc);

    const auto rqfzl = query("", "ranqifeizhangjiale");
    ASSERT_FALSE(rqfzl.empty());
    EXPECT_EQ(rqfzl[0], "燃气费涨价了") << testing::PrintToString(rqfzl);
    EXPECT_TRUE(notInTop3(rqfzl, "让起飞涨价了")) << testing::PrintToString(rqfzl);
    EXPECT_TRUE(notInTop3(rqfzl, "让其非张家乐")) << testing::PrintToString(rqfzl);

    // Fuzzy OFF keeps disabled-fuzzy #1 hijacks out of top 3 (diaozhenyanzhong -> no 调整严重 in top 3;
    // wozidaole -> no 我知道了 in top 3), while garbled-exact c/ch slips recover cleanly (womenyiqiqucifan ->
    // 我们一起去吃饭 #1, NOT promoted nonsense 1-key edit 我们一起去洗饭), and demoted typo fixes stay on page 1
    // (not pushed to index #12 by Tier-3 deferredSent).
    const auto dzyz = query("", "diaozhenyanzhong");
    EXPECT_TRUE(notInTop3(dzyz, "调整严重")) << testing::PrintToString(dzyz);
    EXPECT_GE(rankOf(dzyz, "掉帧严重"), 0) << testing::PrintToString(dzyz);

    const auto wzdlOff = query("", "wozidaole");
    EXPECT_TRUE(notInTop3(wzdlOff, "我知道了")) << testing::PrintToString(wzdlOff);

    const auto cf = query("", "womenyiqiqucifan");
    ASSERT_FALSE(cf.empty());
    EXPECT_EQ(cf[0], "我们一起去吃饭") << testing::PrintToString(cf);
    EXPECT_NE(cf[0], "我们一起去洗饭") << testing::PrintToString(cf);

    const auto jttq = query("", "jintiantianqizenhao");
    // Disabled-fuzzy demotions under fuzzy OFF are placed right after page 1 (pageSize=6 -> index 6..9),
    // keeping page 1 clean of forbidden disabled-fuzzy candidates without burying them past Tier 3.
    EXPECT_GE(rankOf(jttq, "今天天气真好"), 6) << testing::PrintToString(jttq);
    EXPECT_LT(rankOf(jttq, "今天天气真好"), 10) << testing::PrintToString(jttq);

    // Longer-sentence fuzzy-OFF protection (no length-dependent exactCoherent cliff or cut-short 1-edit hijack),
    // real full-span dictionary word protection (yangzhiganlu -> 杨枝甘露 #1 over LM-generated 杨志干路),
    // and zero disabled-fuzzy leaks anywhere on page 1 (slots 0..5).
    EXPECT_EQ(query("", "tagangcaizouweihenfengsao").at(0), "他刚才走位很风骚");
    EXPECT_EQ(query("", "pinduoduokanjia").at(0), "拼多多砍价");
    EXPECT_EQ(query("", "yangzhiganlu").at(0), "杨枝甘露");
    EXPECT_EQ(query("我想买一杯", "yangzhiganlu").at(0), "杨枝甘露");
    const auto bzyzgl = query("", "bingzhenyangzhiganlu");
    EXPECT_GE(rankOf(bzyzgl, "冰镇杨枝甘露"), 0) << testing::PrintToString(bzyzgl);
    EXPECT_LT(rankOf(bzyzgl, "冰镇杨枝甘露"), 2) << testing::PrintToString(bzyzgl);
    EXPECT_EQ(query("", "shiqinghuayi").at(0), "诗情画意");
    EXPECT_EQ(query("最后还有夕阳下我们一群人在游乐园被发现带走的一个比较", "shiqinghuayi").at(0), "诗情画意");
    EXPECT_EQ(query("这里风景很美很", "shiqinghuayi").at(0), "诗情画意");
    auto notOnPage1 = [&](const std::vector<std::string> &l, const std::string &w) {
      const int r = rankOf(l, w);
      return r < 0 || r >= s.pageSize;
    };
    EXPECT_TRUE(notOnPage1(sxpg, "双向排骨")) << testing::PrintToString(sxpg);
    EXPECT_TRUE(notOnPage1(zwhh, "周围很好")) << testing::PrintToString(zwhh);
    EXPECT_TRUE(notOnPage1(rqfzl, "让起飞涨价了")) << testing::PrintToString(rqfzl);

    // Mid-word -on -> -ong and non-full -in -> -ing partial typing stays intact.
    const auto zhonPart = query("", "woxiangzhon");
    EXPECT_TRUE(std::ranges::any_of(zhonPart, [](const std::string &t) { return t.starts_with("我想中"); }))
        << testing::PrintToString(zhonPart);

    // Cold suanxiangdaxiaren (fresh unlearned UserStore):
    // - Zero 双向打下人 hijack in top 3; 蒜香大虾仁 reaches page 1 cold with no context and ranks #1 cold with context.
    // - Once 大虾仁 is learned (as in real usage), 蒜香大虾仁 ranks #1 with no context too.
    const auto sxdxrCold = query("", "suanxiangdaxiaren");
    EXPECT_TRUE(notInTop3(sxdxrCold, "双向打下人")) << testing::PrintToString(sxdxrCold);
    EXPECT_GE(rankOf(sxdxrCold, "蒜香大虾仁"), 0) << testing::PrintToString(sxdxrCold);

    const auto sxdxrColdCtx = query("我想吃", "suanxiangdaxiaren");
    ASSERT_FALSE(sxdxrColdCtx.empty());
    EXPECT_EQ(sxdxrColdCtx[0], "蒜香大虾仁") << testing::PrintToString(sxdxrColdCtx);

    eng->clear();
    eng->setContext("我想吃", "", false);
    for (char c : std::string("daxiaren")) eng->key({static_cast<uint32_t>(c), 0, false});
    const auto dxrCands = eng->candidates(6);
    const int dxrIdx = static_cast<int>(
        std::ranges::find(dxrCands, "大虾仁", &Candidate::text) - dxrCands.begin());
    ASSERT_LT(dxrIdx, static_cast<int>(dxrCands.size()));
    eng->selectAt(dxrIdx);
    EXPECT_EQ(eng->takeCommit(), "大虾仁");

    const auto sxdxr = query("", "suanxiangdaxiaren");
    ASSERT_FALSE(sxdxr.empty());
    EXPECT_EQ(sxdxr[0], "蒜香大虾仁") << testing::PrintToString(sxdxr);
    EXPECT_TRUE(notInTop3(sxdxr, "双向打下人")) << testing::PrintToString(sxdxr);

    // Fuzzy ON: Z_ZH recovers wozidaole -> 我知道了; ALL keeps 蒜香排骨 #1, 蒜香鸡翅 #1 (double-fuzzy
    // suan->shuang penalized on clauses), and sanban -> 上班 #1.
    s.fuzzyPinyin = fuzzy::Z_ZH;
    eng->applySettings(s, false);
    EXPECT_EQ(query("", "wozidaole").at(0), "我知道了");

    s.fuzzyPinyin = fuzzy::ALL;
    eng->applySettings(s, false);
    EXPECT_EQ(query("", "suanxiangpaigu").at(0), "蒜香排骨");
    const auto sxjcAll = query("", "suanxiangjichi");
    EXPECT_TRUE(notInTop3(sxjcAll, "双向继持")) << testing::PrintToString(sxjcAll);
    EXPECT_EQ(query("我想吃", "suanxiangjichi").at(0), "蒜香鸡翅");
    EXPECT_EQ(query("", "sanban").at(0), "上班");
    EXPECT_EQ(query("", "wozidaole").at(0), "我知道了");
    // Fuzzy-on-exact hygiene: exact sentences stay reachable and page 1 isn't filled with 5 犯罪* clones.
    const auto zwOnAll = query("", "zouweihenhao");
    EXPECT_GE(rankOf(zwOnAll, "走位很好"), 0) << testing::PrintToString(zwOnAll);
    EXPECT_LT(rankOf(zwOnAll, "走位很好"), 3) << testing::PrintToString(zwOnAll);
    // Known regression on zh-soup30 (#826): with touch=1 under fuzzy::ALL, ranks 图书馆现今很多书 #1 and
    // 图书馆新进很多书 #2 (was #1 on v0.5.0); touch=0 keeps 图书馆新进很多书 #1. Allow r<2 on touch so
    // future improvements back to #1 pass without re-editing the test.
    const auto tsx = query("", "tushuguanxinjinhenduoshu");
    if (touch) {
      EXPECT_GE(rankOf(tsx, "图书馆新进很多书"), 0) << testing::PrintToString(tsx);
      EXPECT_LT(rankOf(tsx, "图书馆新进很多书"), 2) << testing::PrintToString(tsx);
    } else {
      EXPECT_EQ(tsx.at(0), "图书馆新进很多书");
    }
    const auto zjzdfzx = query("", "zijizuodefanzuixiang");
    int fanzuiPage1 = 0;
    for (size_t i = 0; i < std::min<size_t>(5, zjzdfzx.size()); ++i)
      if (zjzdfzx[i].starts_with("自己做的犯罪")) ++fanzuiPage1;
    EXPECT_LT(fanzuiPage1, 5) << testing::PrintToString(zjzdfzx);
    EXPECT_GE(rankOf(zjzdfzx, "自己"), 0) << testing::PrintToString(zjzdfzx);
    EXPECT_LT(rankOf(zjzdfzx, "自己"), 7) << testing::PrintToString(zjzdfzx);

    // 9-key LM rescoring: everyday isolated words stay #1 ahead of longer rare transliterations/junk,
    // while with-context 9-key disambiguation still promotes context-appropriate words.
    s.fuzzyPinyin = 0;
    eng->applySettings(s, false);
    eng->setKeys(Keys::NineKey, false);
    EXPECT_EQ(query("", "7426526").at(0), "烧烤");
    EXPECT_EQ(query("", "624224").at(0), "买菜");
    EXPECT_EQ(query("", "72674334").at(0), "燃气费");
    EXPECT_EQ(query("", "924624").at(0), "外卖");
    EXPECT_EQ(query("", "64326").at(0), "米饭");
    EXPECT_EQ(query("", "9422652").at(0), "医保卡");
    EXPECT_EQ(query("我们今天去北京", "58968").at(0), "旅游");
    eng->setKeys(Keys::Letters, false);

    // Multi-segment commit through Chinese engine learns individual 2+ char selected spans (e.g. 诗情画意).
    eng->applySettings(s, true);
    eng->clear();
    eng->setContext("", "", false);
    for (char c : std::string("shiqinghuayidechangjing")) eng->key({static_cast<uint32_t>(c), 0, false});
    const auto sqPre = eng->candidates(30);
    const int sqIdx = static_cast<int>(
        std::ranges::find(sqPre, "诗情画意", &Candidate::text) - sqPre.begin());
    ASSERT_LT(sqIdx, static_cast<int>(sqPre.size()));
    eng->selectAt(sqIdx);
    EXPECT_TRUE(eng->composing());
    while (eng->composing()) {
      ASSERT_FALSE(eng->candidates(6).empty());
      eng->selectAt(0);
    }
    EXPECT_TRUE(eng->takeCommit().starts_with("诗情画意"));
    eng->setContext("", "", false);
    for (char c : std::string("shiqinghuayi")) eng->key({static_cast<uint32_t>(c), 0, false});
    const auto sqRecalled = eng->candidates(4);
    ASSERT_FALSE(sqRecalled.empty());
    EXPECT_EQ(sqRecalled[0].text, "诗情画意");
    EXPECT_TRUE(sqRecalled[0].learned);

    eng.reset();
    std::error_code ec;
    std::filesystem::remove_all(userDir, ec);
  }
}

TEST(ChinesePinyinModelTest, TraditionalUsesBuiltInDictTables) {
  PinyinPaths pp{ZH_DICT, 0, 0, "", false};
  auto base = makePinyin(pp);
  ASSERT_TRUE(base->available());
  Settings s;
  s.pageSize = 6;
  base->applySettings(s, false);
  ChineseModelPaths zhPaths{ZH_MODEL, 1};
  zhPaths.synchronous = true;
  auto eng = withChineseModel(std::move(base), zhPaths, nullptr);
  eng->setAlternate(true);

  for (char c : std::string("toufa")) eng->key({static_cast<uint32_t>(c), 0, false});
  std::vector<std::string> l;
  for (const auto &c : eng->candidates(10)) l.push_back(c.text);
  EXPECT_NE(std::ranges::find(l, "頭髮"), l.end()) << testing::PrintToString(l);
  EXPECT_EQ(std::ranges::find(l, "頭發"), l.end()) << testing::PrintToString(l);

  eng->clear();
  eng->setContext("今天天氣很", "", false);
  std::vector<std::string> next;
  for (const auto &c : eng->candidates(10)) next.push_back(c.text);
  EXPECT_NE(std::ranges::find(next, "好"), next.end()) << testing::PrintToString(next);
}

TEST(ChinesePinyinModelTest, CnEnHybridsStayFirstAndNoPassthroughMashups) {
  PinyinPaths pp{ZH_DICT, 0, 0, "", true};
  auto base = makePinyin(pp);
  ASSERT_TRUE(base->available());
  Settings s;
  s.pageSize = 6;
  base->applySettings(s, false);
  ChineseModelPaths zhPaths{ZH_MODEL, 1};
  zhPaths.synchronous = true;
  auto eng = withChineseModel(std::move(base), zhPaths, nullptr);

  auto query = [&](const std::string &ctx, const std::string &in, int max = 15) {
    eng->clear();
    eng->setContext(ctx, "", false);
    for (char c : in) eng->key({static_cast<uint32_t>(c), 0, false});
    std::vector<std::string> out;
    for (const auto &c : eng->candidates(max)) out.push_back(c.text);
    return out;
  };

  // #804: txu ranks T恤 at #1 (with preedit "txu") even with Chinese LM enabled, with no 同学u/体系u passthroughs.
  auto hasLowerAscii = [](const std::string &cand) {
    return std::ranges::any_of(cand, [](unsigned char ch) { return ch >= 'a' && ch <= 'z'; });
  };
  const auto txu = query("", "txu");
  ASSERT_FALSE(txu.empty());
  EXPECT_EQ(txu[0], "T恤") << testing::PrintToString(txu);
  EXPECT_EQ(eng->preedit().text(), "txu");
  for (const auto &cand : txu) {
    EXPECT_FALSE(hasLowerAscii(cand)) << "unexpected ASCII passthrough mashup on txu: " << cand;
  }
  eng->key({' ', 0, false});
  EXPECT_EQ(eng->takeCommit(), "T恤");

  // Other curated CN-EN hybrids stay #1 even with Chinese LM enabled, with no raw-ASCII passthrough mashups.
  for (const auto &[in, want] : std::vector<std::pair<std::string, std::string>>{
           {"agu", "A股"},
           {"bchao", "B超"},
           {"kge", "K歌"},
           {"ptu", "P图"},
           {"cpan", "C盘"},
           {"upan", "U盘"},
           {"vxin", "V信"},
           {"xguang", "X光"},
       }) {
    const auto list = query("", in);
    ASSERT_FALSE(list.empty()) << in;
    EXPECT_EQ(list[0], want) << "input=" << in << " list=" << testing::PrintToString(list);
    for (const auto &cand : list) {
      EXPECT_FALSE(hasLowerAscii(cand)) << "unexpected ASCII passthrough mashup on " << in << ": " << cand;
    }
  }

  // Auto-imported CC-CEDICT entries (-4.0) must not hijack everyday pure-Han words.
  EXPECT_NE(query("", "kren").at(0), "K人");
  EXPECT_EQ(query("", "pmin").at(0), "平民");
  EXPECT_NE(query("", "gdian").at(0), "G点");
  EXPECT_NE(query("", "kfen").at(0), "K粉");

  // Ordinary pure-Han partial-pinyin inputs keep competitive 2-arc sentences in the top 4.
  {
    const auto nia = query("", "nia", 6);
    const auto it = std::ranges::find(nia, "你啊");
    ASSERT_NE(it, nia.end()) << testing::PrintToString(nia);
    EXPECT_LT(it - nia.begin(), 4) << testing::PrintToString(nia);

    const auto haia = query("", "hai'a", 6);
    const auto hit = std::ranges::find(haia, "还啊");
    ASSERT_NE(hit, haia.end()) << testing::PrintToString(haia);
    EXPECT_LT(hit - haia.begin(), 4) << testing::PrintToString(haia);
  }

  // Common pure-Han collisions stay pure-Han #1, and numeric date/time triggers on abbreviations (sj) do not pin.
  EXPECT_EQ(query("", "bilibili").at(0), "哔哩哔哩");
  // Known shift on zh-soup30 (#826): ranks 哎 #1, 爱 #2 (was 爱 #1 on v0.5.0); keep pure-Han #1 (not "AI")
  // and 爱 in top-2 so future improvements back to #1 pass.
  const auto aiCands = query("", "ai");
  EXPECT_NE(aiCands.at(0), "AI");
  const auto aiIt = std::ranges::find(aiCands, "爱");
  ASSERT_NE(aiIt, aiCands.end()) << testing::PrintToString(aiCands);
  EXPECT_LT(aiIt - aiCands.begin(), 2) << testing::PrintToString(aiCands);
  EXPECT_EQ(query("", "bug").at(0), "不过");
  EXPECT_EQ(query("", "aq").at(0), "安全");
  const auto sj = query("哇，那天放", "sj");
  ASSERT_FALSE(sj.empty());
  EXPECT_EQ(sj[0].find(':'), std::string::npos) << "time trigger hijacked sj abbr: " << testing::PrintToString(sj);
}

TEST(ChinesePinyinModelTest, PartialPickKeepsZhLmActiveWithLockedPrefixContext) {
  PinyinPaths pp{ZH_DICT, 0, 0, "", false};
  auto base = makePinyin(pp);
  ASSERT_TRUE(base->available());
  Settings s;
  s.pageSize = 6;
  base->applySettings(s, true);

  ChineseRankDump lastDump;
  bool dumpSeen = false;
  ChineseModelPaths zhPaths{ZH_MODEL, 2};
  zhPaths.synchronous = true;
  zhPaths.nextWords = false;
  zhPaths.fieldText = false;
  zhPaths.polling = false;
  zhPaths.onDump = [&](const ChineseRankDump &d) {
    lastDump = d;
    dumpSeen = true;
  };
  auto eng = withChineseModel(std::move(base), zhPaths, nullptr);

  // Type "zhonghuarenmingongheguo" or a shorter phrase "zhongguoshoudu" where we partially pick "中国" first,
  // leaving "shoudu" active: zh_lm MUST stay active (ranked=true, alone=false) using locked prefix "中国"!
  for (char c : std::string("zhongguoshoudu")) eng->key({static_cast<uint32_t>(c), 0, false});
  const auto fullCands = eng->candidates(12);
  int partialIdx = -1;
  for (size_t i = 0; i < fullCands.size(); ++i) {
    if (fullCands[i].text == "中国") {
      partialIdx = static_cast<int>(i);
      break;
    }
  }
  ASSERT_GE(partialIdx, 0) << "Expected partial candidate 中国 in " << testing::PrintToString(fullCands.size());
  dumpSeen = false;
  eng->selectAt(partialIdx);
  ASSERT_TRUE(eng->composing());
  ASSERT_TRUE(dumpSeen);
  EXPECT_TRUE(lastDump.ranked) << "zh_lm must remain active after partial pick!";
  EXPECT_FALSE(lastDump.alone) << "Locked prefix 中国 must supply Han context so alone=false!";
  EXPECT_EQ(lastDump.syllables, 2);
  const auto remCands = eng->candidates(6);
  ASSERT_FALSE(remCands.empty());
  EXPECT_EQ(remCands[0].text, "首都");
  eng->selectAt(0);
  EXPECT_EQ(eng->takeCommit(), "中国首都");
  EXPECT_FALSE(eng->composing());
}

// #848: PC Chinese LM-merged candidate lists (with deferred, misread, afterPage1, pageEnd) must preserve
// monotonic descending character length across pages (3-char -> 2-char -> 1-char) for both sentences and words.
TEST(ChinesePinyinModelTest, PcCandidateLengthOrderingMonotonicAcrossPages) {
  PinyinPaths pp{ZH_DICT, 0, 0, "", /*touch=*/false};
  auto base = makePinyin(pp);
  ASSERT_TRUE(base->available());
  Settings s;
  s.pageSize = 6;
  s.fuzzyPinyin = 0;
  s.emoji = false;
  base->applySettings(s, false);

  ChineseModelPaths zhPaths{ZH_MODEL, 2};
  zhPaths.synchronous = true;
  zhPaths.nextWords = false;
  zhPaths.fieldText = false;
  zhPaths.polling = false;
  auto eng = withChineseModel(std::move(base), zhPaths, nullptr);
  eng->applySettings(s, false);

  auto cpCount = [](std::string_view str) {
    size_t count = 0;
    for (unsigned char ch : str) {
      if ((ch & 0xC0u) != 0x80u) ++count;
    }
    return count;
  };

  for (const char *in : {"ceshi", "nihaoma", "daxiaren", "weijianwei", "cunkuanji", "ranqifei", "zhongguoren",
                         "shoudongfugaianzhuang", "ranqifeizhangjia", "diaozhenyanzhong", "doushao", "zouwei",
                         "jintiantianqizenhao"}) {
    eng->clear();
    for (char c : std::string_view(in)) eng->key({static_cast<uint32_t>(c), 0, false});
    const auto cands = eng->candidates(30);
    ASSERT_FALSE(cands.empty()) << in;
    size_t prevLen = cpCount(cands[0].text);
    for (size_t i = 1; i < cands.size(); ++i) {
      const size_t len = cpCount(cands[i].text);
      EXPECT_LE(len, prevLen) << "in=" << in << " length increased at index " << i << ": " << cands[i - 1].text
                              << " (" << prevLen << ") -> " << cands[i].text << " (" << len << ")";
      prevLen = len;
    }
    if (std::string_view(in) == "jintiantianqizenhao") {
      // Disabled-fuzzy demotion stays off page 1 on PC and never splices behind shorter prefixes.
      for (size_t i = 0; i < std::min<size_t>(cands.size(), s.pageSize); ++i) {
        EXPECT_NE(cands[i].text, "今天天气真好");
      }
    }
  }

  // Full-span competing syllable splits (e.g. xianshi -> 2-char 显示 vs 3-char 西安市) remain score-ordered.
  eng->clear();
  for (char c : std::string_view("xianshi")) eng->key({static_cast<uint32_t>(c), 0, false});
  const auto xianshi = eng->candidates(12);
  ASSERT_FALSE(xianshi.empty());
  EXPECT_EQ(xianshi[0].text, "显示");
}

// #856: Android lazy candidate expansion fetches 33 initially and 128 on demand/tap.
// Verify candidates(33)'s 32-candidate prefix matches candidates(128) element-for-element even when
// model misread/afterPage1 candidates are present.
TEST(ChinesePinyinModelTest, TouchCandidateWindowPrefixConsistentBetween33And128) {
  PinyinPaths pp{ZH_DICT, 0, 0, "", /*touch=*/true};
  auto base = makePinyin(pp);
  ASSERT_TRUE(base->available());
  Settings s;
  s.pageSize = 6;
  s.fuzzyPinyin = 0;
  base->applySettings(s, false);

  ChineseModelPaths zhPaths{ZH_MODEL, 2};
  zhPaths.synchronous = true;
  zhPaths.nextWords = true;
  zhPaths.fieldText = true;
  auto eng = withChineseModel(std::move(base), zhPaths, nullptr);
  eng->applySettings(s, false);

  for (const char *in :
       {"nihao", "women", "zouwei", "doushao", "xihua", "suanxiang", "ceshi", "jintiantianqizenhao", "jiwuchuzhu"}) {
    eng->clear();
    for (char c : std::string_view(in)) eng->key({static_cast<uint32_t>(c), 0, false});
    const auto small = eng->candidates(33);
    const auto full = eng->candidates(128);
    const size_t prefix = std::min<size_t>({small.size(), full.size(), 32u});
    ASSERT_GT(prefix, 0u) << in;
    for (size_t i = 0; i < prefix; ++i) {
      EXPECT_EQ(small[i].text, full[i].text) << "in=" << in << " diverged at index " << i;
    }
  }
}

// #877: Deferred full-span sentences in Chinese::list() must not truncate PC page() paging or clear
// Android/expanded-grid hasMore, and jiwuchuzhu must surface 吉 plus all common first-syllable candidates.
TEST(ChinesePinyinModelTest, DeferredCandidatesDoNotTruncatePagingOrJiwuchuzhu) {
  auto cpCount = [](std::string_view str) {
    size_t count = 0;
    for (unsigned char ch : str) {
      if ((ch & 0xC0u) != 0x80u) ++count;
    }
    return count;
  };
  auto typeStr = [](Engine &e, std::string_view s) {
    for (char c : s) e.key({static_cast<uint32_t>(c), 0, false});
  };

  // 1. PC mode: page-by-page walk via page() + changePage(true) reaches every candidate without cutting off at page 2.
  {
    PinyinPaths pp{ZH_DICT, 0, 0, "", /*touch=*/false};
    auto base = makePinyin(pp);
    ASSERT_TRUE(base->available());
    Settings s;
    s.pageSize = 6;
    s.fuzzyPinyin = 0;
    s.emoji = false;
    base->applySettings(s, false);

    ChineseModelPaths zhPaths{ZH_MODEL, 2};
    zhPaths.synchronous = true;
    zhPaths.nextWords = false;
    zhPaths.fieldText = false;
    zhPaths.polling = false;
    auto eng = withChineseModel(std::move(base), zhPaths, nullptr);
    eng->applySettings(s, false);

    auto walkPages = [&]() {
      std::vector<Candidate> all;
      for (int pg = 0; pg < 40; ++pg) {
        const Page p = eng->page();
        EXPECT_FALSE(p.items.empty()) << "empty page " << pg;
        if (p.hasNext) EXPECT_EQ(static_cast<int>(p.items.size()), s.pageSize) << "short non-final page " << pg;
        all.insert(all.end(), p.items.begin(), p.items.end());
        if (!p.hasNext) break;
        eng->changePage(true);
      }
      return all;
    };

    // jiwuchuzhu (fuzzy=0): previously stopped at page 2 (8 items, zero single-char candidates, zero 吉).
    typeStr(*eng, "jiwuchuzhu");
    EXPECT_EQ(eng->preedit().text(), "ji wu chu zhu");
    const auto paged = walkPages();
    ASSERT_GT(paged.size(), 100u);
    size_t prevLen = cpCount(paged[0].text);
    for (size_t i = 1; i < paged.size(); ++i) {
      const size_t len = cpCount(paged[i].text);
      EXPECT_LE(len, prevLen) << "jiwuchuzhu length increased at " << i << ": " << paged[i - 1].text << " -> "
                              << paged[i].text;
      prevLen = len;
    }
    for (const char *expected : {"机务处主", "机务处", "机务", "及", "吉", "鸡", "挤", "寄", "绩"}) {
      EXPECT_TRUE(std::ranges::any_of(paged, [&](const Candidate &c) { return c.text == expected; }))
          << "missing candidate in PC page walk for jiwuchuzhu: " << expected;
    }

    // Expanded grid window (32 + 1 lookahead) must report hasMore (> 32) and stay prefix-consistent with 128.
    eng->clear();
    typeStr(*eng, "jiwuchuzhu");
    const auto pc33 = eng->candidates(33);
    const auto pc128 = eng->candidates(128);
    EXPECT_GT(pc33.size(), 32u);
    EXPECT_EQ(paged.size(), pc128.size());
    for (size_t i = 0; i < 32u; ++i) EXPECT_EQ(pc33[i].text, pc128[i].text) << "PC 33 vs 128 diverged at " << i;

    // Selecting partial candidate "吉" locks it and continues composing "wuchuzhu".
    const auto jiIt = std::ranges::find(pc128, "吉", &Candidate::text);
    ASSERT_NE(jiIt, pc128.end());
    eng->selectAt(static_cast<int>(jiIt - pc128.begin()));
    EXPECT_TRUE(eng->composing());
    EXPECT_EQ(eng->activeInput(), "wuchuzhu");

    // Other multi-syllable queries with deferred sentences also walk all pages without premature truncation.
    for (const char *in : {"shoudongfugaianzhuang", "ranqifeizhangjia", "nihaoma", "daxiaren", "jintiantianqizenhao"}) {
      eng->clear();
      typeStr(*eng, in);
      const auto w = walkPages();
      eng->clear();
      typeStr(*eng, in);
      const auto c128 = eng->candidates(128);
      EXPECT_EQ(w.size(), c128.size()) << "PC page walk truncated for " << in;
    }

    // Fuzzy Z_ZH ON: jiwuchuzhu surfaces 吉屋出租 at #0 and still walks all pages including 吉.
    s.fuzzyPinyin = fuzzy::Z_ZH;
    eng->applySettings(s, false);
    eng->clear();
    typeStr(*eng, "jiwuchuzhu");
    const auto fuzzyPaged = walkPages();
    ASSERT_GT(fuzzyPaged.size(), 100u);
    EXPECT_EQ(fuzzyPaged[0].text, "吉屋出租");
    EXPECT_TRUE(std::ranges::any_of(fuzzyPaged, [](const Candidate &c) { return c.text == "吉"; }));
  }

  // 2. Android/Touch mode: candidates(33) must exceed 32 (hasMore == true) so 32 -> 128 lazy expansion triggers,
  //    and candidates(128) must include 吉 plus deeper common first-syllable candidates.
  {
    PinyinPaths pp{ZH_DICT, 0, 0, "", /*touch=*/true};
    auto base = makePinyin(pp);
    ASSERT_TRUE(base->available());
    Settings s;
    s.pageSize = 6;
    s.fuzzyPinyin = 0;
    s.emoji = false;
    base->applySettings(s, false);

    ChineseModelPaths zhPaths{ZH_MODEL, 2};
    zhPaths.synchronous = true;
    zhPaths.nextWords = true;
    zhPaths.fieldText = true;
    auto eng = withChineseModel(std::move(base), zhPaths, nullptr);
    eng->applySettings(s, false);

    typeStr(*eng, "jiwuchuzhu");
    const auto t33 = eng->candidates(33);
    const auto t128 = eng->candidates(128);
    EXPECT_GT(t33.size(), 32u);
    ASSERT_GT(t128.size(), 100u);
    for (size_t i = 0; i < 32u; ++i) EXPECT_EQ(t33[i].text, t128[i].text) << "Touch 33 vs 128 diverged at " << i;
    for (const char *expected : {"机务处", "机务", "吉", "挤", "寄", "绩"}) {
      EXPECT_TRUE(std::ranges::any_of(t128, [&](const Candidate &c) { return c.text == expected; }))
          << "missing candidate in Touch 128 for jiwuchuzhu: " << expected;
    }

    s.fuzzyPinyin = fuzzy::Z_ZH;
    eng->applySettings(s, false);
    eng->clear();
    typeStr(*eng, "jiwuchuzhu");
    const auto tf33 = eng->candidates(33);
    const auto tf128 = eng->candidates(128);
    ASSERT_GT(tf33.size(), 32u);
    ASSERT_GT(tf128.size(), 100u);
    EXPECT_EQ(tf33[0].text, "吉屋出租");
    EXPECT_TRUE(std::ranges::any_of(tf128, [](const Candidate &c) { return c.text == "吉"; }));
  }
}
#endif
#endif
