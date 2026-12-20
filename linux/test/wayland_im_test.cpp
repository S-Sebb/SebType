// Unit tests for SebType's Apache-2.0 Wayland IM protocol helpers and session state machine.
// Apache-2.0, SebType.
#include "wayland_im.h"
#include "ui/popup_controller.h"

#include <gtest/gtest.h>
#include <sys/socket.h>
#include <unistd.h>
#include <xkbcommon/xkbcommon-keysyms.h>

#include <filesystem>
#include <poll.h>
#include <string>
#include <thread>
#include <vector>

namespace sebtype::daemon {
namespace {

namespace fs = std::filesystem;

struct ForwardedKeyEvent {
  uint32_t serial = 0;
  uint32_t time = 0;
  uint32_t key = 0;
  uint32_t state = 0;
  bool operator==(const ForwardedKeyEvent &) const = default;
};

struct PreeditEvent {
  uint32_t serial = 0;
  std::string text;
  std::string commitText;
  int32_t cursor = 0;
  std::vector<wayland::PreeditStyleSpan> styles;
};

struct DeleteSurroundingEvent {
  int32_t index = 0;
  uint32_t length = 0;
  bool operator==(const DeleteSurroundingEvent &) const = default;
};

class MockWaylandSink final : public WaylandContextSink {
 public:
  void sendCommitString(uint32_t serial, const std::string &text) override {
    commits.push_back({serial, text});
  }
  void sendPreeditStyling(uint32_t index, uint32_t length, uint32_t style) override {
    pendingStyles.push_back({index, length, style});
  }
  void sendPreeditCursor(int32_t index) override { pendingCursor = index; }
  void sendPreeditString(uint32_t serial, const std::string &text, const std::string &commitText) override {
    preedits.push_back({serial, text, commitText, pendingCursor, pendingStyles});
    pendingStyles.clear();
    pendingCursor = 0;
  }
  void sendDeleteSurroundingText(int32_t index, uint32_t length) override {
    deletes.push_back({index, length});
  }
  void sendForwardKey(uint32_t serial, uint32_t time, uint32_t key, uint32_t state) override {
    forwardedKeys.push_back({serial, time, key, state});
  }
  void sendForwardModifiers(uint32_t serial, uint32_t depressed, uint32_t latched, uint32_t locked,
                            uint32_t group) override {
    ++modForwardCount;
    lastModSerial = serial;
    lastModLocked = locked;
    (void)depressed;
    (void)latched;
    (void)group;
  }
  void armRepeatTimer(uint32_t delayMs) override {
    repeatArmed = true;
    lastRepeatDelayMs = delayMs;
    ++repeatArmCount;
  }
  void disarmRepeatTimer() override {
    repeatArmed = false;
    ++repeatDisarmCount;
  }
  void onPopupUpdate(const PanelUpdate &update) override {
    popupUpdates.push_back(update);
  }
  void onPopupHide(bool immediate) override {
    ++popupHideCount;
    (void)immediate;
  }
  void onPopupHideNotice() override { ++popupHideNoticeCount; }

  std::vector<std::pair<uint32_t, std::string>> commits;
  std::vector<PreeditEvent> preedits;
  std::vector<wayland::PreeditStyleSpan> pendingStyles;
  int32_t pendingCursor = 0;
  std::vector<DeleteSurroundingEvent> deletes;
  std::vector<ForwardedKeyEvent> forwardedKeys;
  std::vector<PanelUpdate> popupUpdates;
  int modForwardCount = 0;
  uint32_t lastModSerial = 0;
  uint32_t lastModLocked = 0;
  bool repeatArmed = false;
  uint32_t lastRepeatDelayMs = 0;
  int repeatArmCount = 0;
  int repeatDisarmCount = 0;
  int popupHideCount = 0;
  int popupHideNoticeCount = 0;
};

class ScopedTempDir {
 public:
  ScopedTempDir() {
    path_ = fs::temp_directory_path() / ("sebtype-wl-test-" + std::to_string(::getpid()));
    std::error_code ec;
    fs::remove_all(path_, ec);
    fs::create_directories(path_, ec);
  }
  ~ScopedTempDir() {
    std::error_code ec;
    fs::remove_all(path_, ec);
  }
  const fs::path &path() const { return path_; }

 private:
  fs::path path_;
};

// Minimal fake engine inside Core via SebTypeApp is tricky since SebTypeApp uses real dicts,
// so we point SebTypeApp at an empty temp dir (or real dicts if available). For engine-level
// typing tests, we also test using Core's real hotkeys + a Chinese engine stub via temp config.
AppOptions testAppOpts(const fs::path &dir) {
  std::error_code ec;
  const fs::path dataDir = dir / "data";
  fs::create_directories(dataDir, ec);
  fs::create_symlink(SEBTYPE_ZH_DICT, dataDir / "zh.dict", ec);
  fs::create_symlink(SEBTYPE_JA_DICT, dataDir / "ja.dict", ec);
  AppOptions opts;
  opts.headless = true;
  opts.configDir = (dir / "cfg").string();
  opts.dataDir = dataDir.string();
  opts.allowLegacyMigration = false;
  return opts;
}

TEST(WaylandImTest, ContentPolicyClassification) {
  EXPECT_EQ(wayland::contentPolicyFromTextInput(0, 0), (wayland::ContentPolicy{false, Field::Text, true}));
  EXPECT_EQ(wayland::contentPolicyFromTextInput(0, wayland::kContentPurposePassword),
            (wayland::ContentPolicy{true, Field::Password, false}));
  EXPECT_EQ(wayland::contentPolicyFromTextInput(0, wayland::kContentPurposePin),
            (wayland::ContentPolicy{true, Field::Password, false}));
  EXPECT_EQ(wayland::contentPolicyFromTextInput(wayland::kContentHintHiddenText, 0),
            (wayland::ContentPolicy{true, Field::Password, false}));
  EXPECT_EQ(wayland::contentPolicyFromTextInput(wayland::kContentHintSensitiveData, 0),
            (wayland::ContentPolicy{false, Field::Text, false}));
  // Password overrides sensitive_data.
  EXPECT_EQ(wayland::contentPolicyFromTextInput(wayland::kContentHintSensitiveData, wayland::kContentPurposePassword),
            (wayland::ContentPolicy{true, Field::Password, false}));
}

TEST(WaylandImTest, Utf8DeleteBytesBeforeHandlesMultiByteAndEmoji) {
  // "a日本語😀b": a(1) 日(3) 本(3) 語(3) 😀(4) b(1) = 15 bytes
  const std::string text = "a日本語😀b";
  EXPECT_EQ(wayland::utf8DeleteBytesBefore(text, 15, 1), 1u);   // "b"
  EXPECT_EQ(wayland::utf8DeleteBytesBefore(text, 14, 1), 4u);   // "😀"
  EXPECT_EQ(wayland::utf8DeleteBytesBefore(text, 10, 3), 9u);   // "日本語"
  EXPECT_EQ(wayland::utf8DeleteBytesBefore(text, 10, 2), 6u);   // "本語"
  EXPECT_EQ(wayland::utf8DeleteBytesBefore(text, 10, 99), 10u); // clamps to start
  EXPECT_EQ(wayland::utf8DeleteBytesBefore(text, 0, 2), 0u);
  EXPECT_EQ(wayland::utf8DeleteBytesBefore("", 0, 2), 0u);
}

TEST(WaylandImTest, PreeditPayloadUsesByteOffsetsAndTextInputV1Styles) {
  Preedit p;
  p.segments.push_back({"日本", /*underline=*/true, /*highlight=*/true});
  p.segments.push_back({"ご", /*underline=*/true, /*highlight=*/false});
  p.cursor = 6;  // byte offset after "日本"

  const auto payload = wayland::buildPreeditPayload(p, "にほんご");
  EXPECT_EQ(payload.text, "日本ご");
  EXPECT_EQ(payload.commitText, "にほんご");
  EXPECT_EQ(payload.cursorBytes, 6);
  ASSERT_EQ(payload.styles.size(), 3u);
  EXPECT_EQ(payload.styles[0], (wayland::PreeditStyleSpan{0, 6, wayland::kPreeditStyleUnderline}));
  EXPECT_EQ(payload.styles[1], (wayland::PreeditStyleSpan{0, 6, wayland::kPreeditStyleHighlight}));
  EXPECT_EQ(payload.styles[2], (wayland::PreeditStyleSpan{6, 3, wayland::kPreeditStyleUnderline}));
}

TEST(WaylandImTest, NormalizeAppId) {
  EXPECT_EQ(wayland::normalizeAppId("org.mozilla.firefox.desktop"), "org.mozilla.firefox");
  EXPECT_EQ(wayland::normalizeAppId("org.kde.konsole"), "org.kde.konsole");
  EXPECT_EQ(wayland::normalizeAppId("", "steam"), "steam");
  EXPECT_EQ(wayland::normalizeAppId("", ""), "wayland-unknown");

  // Rotated Wayland outputs swap width/height before dividing by scale.
  EXPECT_FLOAT_EQ(wayland::outputLogicalWidth(2560, 1440, WL_OUTPUT_TRANSFORM_NORMAL, 2), 1280.0f);
  EXPECT_FLOAT_EQ(wayland::outputLogicalWidth(2560, 1440, WL_OUTPUT_TRANSFORM_180, 2), 1280.0f);
  EXPECT_FLOAT_EQ(wayland::outputLogicalWidth(2560, 1440, WL_OUTPUT_TRANSFORM_90, 2), 720.0f);
  EXPECT_FLOAT_EQ(wayland::outputLogicalWidth(2560, 1440, WL_OUTPUT_TRANSFORM_270, 2), 720.0f);
  EXPECT_FLOAT_EQ(wayland::outputLogicalWidth(2560, 1440, WL_OUTPUT_TRANSFORM_FLIPPED_90, 1), 1440.0f);
  EXPECT_FLOAT_EQ(wayland::outputLogicalWidth(2560, 1440, WL_OUTPUT_TRANSFORM_FLIPPED_270, 1), 1440.0f);
}

TEST(WaylandImTest, BareShiftTapForwardsBothPressAndReleaseNeverStuckShift) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.onActivate();
  session.onCommitState(7);

  // Switch to Chinese via Super+Space: Space press & release MUST be swallowed.
  constexpr uint32_t kKeySpace = 57;
  session.onKey(100, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStatePressed, true);
  session.onKey(110, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStateReleased, true);
  EXPECT_EQ(app.core().language(), Lang::Chinese);
  EXPECT_TRUE(sink.forwardedKeys.empty());

  // Bare Shift_L tap in Chinese: toggles Latin mode, and BOTH press AND release MUST be forwarded!
  constexpr uint32_t kKeyLeftShift = 42;
  EXPECT_FALSE(app.core().latin());
  session.onKey(200, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  session.onKey(240, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);

  EXPECT_TRUE(app.core().latin());
  ASSERT_EQ(sink.forwardedKeys.size(), 2u);
  EXPECT_EQ(sink.forwardedKeys[0], (ForwardedKeyEvent{7, 200, kKeyLeftShift, wayland::kKeyStatePressed}));
  EXPECT_EQ(sink.forwardedKeys[1], (ForwardedKeyEvent{7, 240, kKeyLeftShift, wayland::kKeyStateReleased}));
}

TEST(WaylandImTest, HotkeysSwallowBothPressAndRelease) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.onActivate();
  session.onCommitState(3);

  // Switch to Chinese, then Ctrl+Shift+F (简⇄繁) -> both press and release swallowed.
  app.selectLanguage(Lang::Chinese);
  constexpr uint32_t kKeyF = 33;
  const bool altBefore = app.core().alternate();
  session.onKey(10, kKeyF, XKB_KEY_F, mod::Ctrl | mod::Shift, wayland::kKeyStatePressed, true);
  session.onKey(20, kKeyF, XKB_KEY_F, mod::Ctrl | mod::Shift, wayland::kKeyStateReleased, true);
  EXPECT_NE(app.core().alternate(), altBefore);
  EXPECT_TRUE(sink.forwardedKeys.empty());

  // Switch to Japanese, then Alt+` (あ⇄ア) -> both press and release swallowed.
  app.selectLanguage(Lang::Japanese);
  constexpr uint32_t kKeyGrave = 41;
  const bool jaAltBefore = app.core().alternate();
  session.onKey(30, kKeyGrave, XKB_KEY_grave, mod::Alt, wayland::kKeyStatePressed, true);
  session.onKey(40, kKeyGrave, XKB_KEY_grave, mod::Alt, wayland::kKeyStateReleased, true);
  EXPECT_NE(app.core().alternate(), jaAltBefore);
  EXPECT_TRUE(sink.forwardedKeys.empty());
}

TEST(WaylandImTest, RepeatTimerArmsOnlyForSwallowedKeysAndCancelsOnReleaseOrDeactivate) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.setRepeatInfo(/*rate=*/20, /*delay=*/500);
  session.onActivate();
  session.onCommitState(1);

  // Forwarded key in English must NEVER arm repeat timer.
  constexpr uint32_t kKeyA = 30;
  session.onKey(10, kKeyA, XKB_KEY_a, 0, wayland::kKeyStatePressed, true);
  EXPECT_FALSE(sink.repeatArmed);
  EXPECT_EQ(sink.repeatArmCount, 0);
  session.onKey(20, kKeyA, XKB_KEY_a, 0, wayland::kKeyStateReleased, true);
  EXPECT_EQ(sink.forwardedKeys.size(), 2u);

  // Swallowed key in Japanese romaji composition arms repeat timer with delay=500 ms.
  app.selectLanguage(Lang::Japanese);
  session.onKey(30, kKeyA, XKB_KEY_a, 0, wayland::kKeyStatePressed, true);
  EXPECT_TRUE(sink.repeatArmed);
  EXPECT_EQ(sink.lastRepeatDelayMs, 500u);
  EXPECT_TRUE(session.repeatActive());

  // Repeat tick re-dispatches 'a' and rearms at 1000/20 = 50 ms.
  session.onRepeatTimerTick();
  EXPECT_TRUE(sink.repeatArmed);
  EXPECT_EQ(sink.lastRepeatDelayMs, 50u);

  // Release disarms repeat timer.
  session.onKey(40, kKeyA, XKB_KEY_a, 0, wayland::kKeyStateReleased, true);
  EXPECT_FALSE(sink.repeatArmed);
  EXPECT_FALSE(session.repeatActive());

  // Swallowed BackSpace while composing arms repeat, and deactivate cancels it.
  constexpr uint32_t kKeyBs = 14;
  session.onKey(50, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStatePressed, true);
  EXPECT_TRUE(sink.repeatArmed);
  session.onDeactivate();
  EXPECT_FALSE(sink.repeatArmed);
  EXPECT_FALSE(session.repeatActive());
  EXPECT_GT(sink.popupHideCount, 0);
}

TEST(WaylandImTest, PasswordBypassesImeAndSensitiveDisablesLearningOnly) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.onActivate();
  app.selectLanguage(Lang::Japanese);

  // Password field: bypasses IME completely and sets Field::Password + learning=false.
  session.onContentType(0, wayland::kContentPurposePassword);
  session.onCommitState(10);
  EXPECT_TRUE(session.contentPolicy().bypassIme);
  EXPECT_EQ(app.core().field(), Field::Password);
  EXPECT_FALSE(app.core().fieldLearning());

  constexpr uint32_t kKeyA = 30;
  session.onKey(100, kKeyA, XKB_KEY_a, 0, wayland::kKeyStatePressed, true);
  session.onKey(110, kKeyA, XKB_KEY_a, 0, wayland::kKeyStateReleased, true);
  ASSERT_EQ(sink.forwardedKeys.size(), 2u);
  EXPECT_TRUE(app.core().preedit().empty());

  // Sensitive/Incognito field: IME stays active, learning=false.
  sink.forwardedKeys.clear();
  session.onContentType(wayland::kContentHintSensitiveData, 0);
  session.onCommitState(11);
  EXPECT_FALSE(session.contentPolicy().bypassIme);
  EXPECT_EQ(app.core().field(), Field::Text);
  EXPECT_FALSE(app.core().fieldLearning());

  session.onKey(200, kKeyA, XKB_KEY_a, 0, wayland::kKeyStatePressed, true);
  session.onKey(210, kKeyA, XKB_KEY_a, 0, wayland::kKeyStateReleased, true);
  EXPECT_TRUE(sink.forwardedKeys.empty());  // swallowed by Japanese engine
  EXPECT_FALSE(app.core().preedit().empty());
}

TEST(WaylandImTest, PreeditRoutingAndSurroundingDeleteUtf8Conversion) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.onActivate();
  session.onCommitState(42);

  // Wayland always uses inline preedit so zwp_text_input_v3 clients flush updated cursor rects (#834).
  EXPECT_FALSE(session.wantsPreeditInPanel(Lang::Chinese, true));
  EXPECT_FALSE(session.wantsPreeditInPanel(Lang::Chinese, false));
  EXPECT_FALSE(session.wantsPreeditInPanel(Lang::Japanese, true));
  EXPECT_FALSE(session.wantsPreeditInPanel(Lang::English, true));

  // Verify inline preedit_string emits styling, cursor, and commit_text.
  PanelUpdate inlineUpd;
  inlineUpd.preeditInPanel = false;
  inlineUpd.preedit.segments.push_back({"にほん", true, true});
  inlineUpd.preedit.cursor = 9;
  inlineUpd.unfinished = "にほん";
  session.applyUpdate(inlineUpd);
  ASSERT_EQ(sink.preedits.size(), 1u);
  EXPECT_EQ(sink.preedits[0].serial, 42u);
  EXPECT_EQ(sink.preedits[0].text, "にほん");
  EXPECT_EQ(sink.preedits[0].commitText, "にほん");
  EXPECT_EQ(sink.preedits[0].cursor, 9);
  ASSERT_EQ(sink.preedits[0].styles.size(), 2u);

  // Verify delete_surrounding_text converts 2 Japanese code points ("日本") into 6 UTF-8 bytes.
  session.onSurroundingText("hello日本", 11, 11);  // "hello"(5) + "日"(3) + "本"(3) = 11
  PanelUpdate delUpd;
  delUpd.deleteBefore = 2;
  delUpd.commit = "にほん";
  session.applyUpdate(delUpd);
  ASSERT_EQ(sink.deletes.size(), 1u);
  EXPECT_EQ(sink.deletes[0], (DeleteSurroundingEvent{-6, 6u}));
  ASSERT_EQ(sink.commits.size(), 1u);
  EXPECT_EQ(sink.commits[0].second, "にほん");
}

TEST(WaylandImTest, PerAppLanguageMemoryViaActiveAppId) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.setActiveAppId("org.mozilla.firefox.desktop");
  session.onActivate();
  app.selectLanguage(Lang::Chinese);
  EXPECT_EQ(app.core().language(), Lang::Chinese);

  // Switching to Konsole starts in home language (English).
  session.setActiveAppId("org.kde.konsole.desktop");
  EXPECT_EQ(app.core().language(), Lang::English);

  // Switching back to Firefox restores Chinese.
  session.setActiveAppId("org.mozilla.firefox");
  EXPECT_EQ(app.core().language(), Lang::Chinese);
}

TEST(WaylandImTest, PreeditEmitsWhenCursorOrStylingChangesWithIdenticalText) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.onActivate();
  session.onCommitState(5);

  PanelUpdate u1;
  u1.preeditInPanel = false;
  u1.preedit.segments = {{"日本", true, true}, {"ご", true, false}};
  u1.preedit.cursor = 6;
  u1.unfinished = "日本ご";
  session.applyUpdate(u1);
  ASSERT_EQ(sink.preedits.size(), 1u);

  // Exact duplicate must be suppressed.
  session.applyUpdate(u1);
  EXPECT_EQ(sink.preedits.size(), 1u);

  // Moving only the cursor with identical text MUST emit a new preedit update.
  PanelUpdate u2 = u1;
  u2.preedit.cursor = 9;
  session.applyUpdate(u2);
  ASSERT_EQ(sink.preedits.size(), 2u);
  EXPECT_EQ(sink.preedits[1].cursor, 9);

  // Shifting highlight from segment 0 to segment 1 with identical text & cursor MUST emit a new preedit update.
  PanelUpdate u3 = u2;
  u3.preedit.segments = {{"日本", true, false}, {"ご", true, true}};
  session.applyUpdate(u3);
  ASSERT_EQ(sink.preedits.size(), 3u);
  ASSERT_EQ(sink.preedits[2].styles.size(), 3u);
  EXPECT_EQ(sink.preedits[2].styles[2], (wayland::PreeditStyleSpan{6, 3, wayland::kPreeditStyleHighlight}));
}

TEST(WaylandImTest, ChineseInlinePreeditLifecycleWithPinyinRowEnabled) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  ASSERT_TRUE(app.core().settings().pinyinRow);
  EXPECT_FALSE(session.wantsPreeditInPanel(Lang::Chinese, true));

  session.onActivate();
  session.onCommitState(9);
  app.selectLanguage(Lang::Chinese);

  constexpr uint32_t kKeyN = 49;
  constexpr uint32_t kKeyI = 23;
  constexpr uint32_t kKeyH = 35;
  constexpr uint32_t kKeyA = 30;
  constexpr uint32_t kKeyO = 24;
  constexpr uint32_t kKeySpace = 57;
  constexpr uint32_t kKeyBs = 14;
  constexpr uint32_t kKeyEsc = 1;
  constexpr uint32_t kKeyLeftShift = 42;

  auto tap = [&](uint32_t t, uint32_t keycode, uint32_t sym) {
    session.onKey(t, keycode, sym, 0, wayland::kKeyStatePressed, true);
    session.onKey(t + 10, keycode, sym, 0, wayland::kKeyStateReleased, true);
  };

  // 1. Very first Chinese keystroke emits inline preedit_string (#834) while still showing the
  // pinyin row inside the Wayland popup when settings.pinyinRow is enabled.
  sink.preedits.clear();
  sink.popupUpdates.clear();
  sink.commits.clear();
  tap(10, kKeyN, XKB_KEY_n);
  ASSERT_EQ(sink.preedits.size(), 1u);
  EXPECT_EQ(sink.preedits.back().serial, 9u);
  EXPECT_EQ(sink.preedits.back().text, "n");
  EXPECT_EQ(sink.preedits.back().commitText, "n");
  EXPECT_EQ(sink.preedits.back().cursor, 0);
  ASSERT_FALSE(sink.preedits.back().styles.empty());
  EXPECT_EQ(sink.preedits.back().styles[0].style, wayland::kPreeditStyleUnderline);
  ASSERT_FALSE(sink.popupUpdates.empty());
  EXPECT_TRUE(sink.popupUpdates.back().preeditInPanel);

  // Multi-syllable segmentation ("ni hao") preserves spaces in preedit text and strips them in commitText.
  tap(30, kKeyI, XKB_KEY_i);
  tap(50, kKeyH, XKB_KEY_h);
  tap(70, kKeyA, XKB_KEY_a);
  tap(90, kKeyO, XKB_KEY_o);
  EXPECT_EQ(sink.preedits.back().text, "ni hao");
  EXPECT_EQ(sink.preedits.back().commitText, "nihao");
  EXPECT_TRUE(sink.popupUpdates.back().preeditInPanel);

  // 2. Commit via Space clears inline preedit first, then commits candidate text.
  const size_t preeditsBeforeCommit = sink.preedits.size();
  tap(110, kKeySpace, XKB_KEY_space);
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_GT(sink.preedits.size(), preeditsBeforeCommit);
  EXPECT_EQ(sink.preedits.back().text, "");
  ASSERT_EQ(sink.commits.size(), 1u);
  EXPECT_EQ(sink.commits.back().first, 9u);
  EXPECT_FALSE(sink.commits.back().second.empty());

  // 3. Backspace-to-empty clears inline preedit without committing.
  sink.commits.clear();
  tap(130, kKeyN, XKB_KEY_n);
  ASSERT_EQ(sink.preedits.back().text, "n");
  tap(150, kKeyBs, XKB_KEY_BackSpace);
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_EQ(sink.preedits.back().text, "");
  EXPECT_TRUE(sink.commits.empty());

  // 4. Escape cancel clears inline preedit without committing.
  tap(170, kKeyN, XKB_KEY_n);
  tap(190, kKeyI, XKB_KEY_i);
  ASSERT_EQ(sink.preedits.back().text, "ni");
  tap(210, kKeyEsc, XKB_KEY_Escape);
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_EQ(sink.preedits.back().text, "");
  EXPECT_TRUE(sink.commits.empty());

  // 5. Bare Shift tap while composing clears inline preedit, commits raw pinyin, and switches to Latin ("abc").
  tap(230, kKeyN, XKB_KEY_n);
  tap(250, kKeyI, XKB_KEY_i);
  ASSERT_EQ(sink.preedits.back().text, "ni");
  session.onKey(270, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  session.onKey(290, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);
  EXPECT_TRUE(app.core().latin());
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_EQ(sink.preedits.back().text, "");
  ASSERT_EQ(sink.commits.size(), 1u);
  EXPECT_EQ(sink.commits.back().second, "ni");
  EXPECT_EQ(sink.popupUpdates.back().notice, "abc");

  // Toggle back to Chinese.
  session.onKey(310, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  session.onKey(330, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);
  ASSERT_FALSE(app.core().latin());

  // 6. onReset() clears both engine and client preedit cleanly without emitting an unexpected commit.
  sink.commits.clear();
  tap(350, kKeyN, XKB_KEY_n);
  tap(370, kKeyI, XKB_KEY_i);
  ASSERT_EQ(sink.preedits.back().text, "ni");
  const int hidesBeforeReset = sink.popupHideCount;
  session.onReset();
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_EQ(sink.preedits.back().text, "");
  EXPECT_TRUE(sink.commits.empty());
  EXPECT_GT(sink.popupHideCount, hidesBeforeReset);

  // 7. onDeactivate() clears engine state and hides popup without emitting an extra commit_string
  // (the client already has commitText="ni" from preedit_string).
  tap(390, kKeyN, XKB_KEY_n);
  tap(410, kKeyI, XKB_KEY_i);
  ASSERT_EQ(sink.preedits.back().text, "ni");
  ASSERT_EQ(sink.preedits.back().commitText, "ni");
  const int hidesBeforeDeactivate = sink.popupHideCount;
  session.onDeactivate();
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_TRUE(sink.commits.empty());
  EXPECT_GT(sink.popupHideCount, hidesBeforeDeactivate);
}

TEST(WaylandImTest, WindowFocusTrackerPrioritizesNewlyActivatedWindowAndRemovesObserverWindows) {
  constexpr uint32_t kActive = 1u;
  wayland::WindowFocusTracker tracker;

  tracker.addWindow(1, /*fromObserver=*/false);
  tracker.setAppId(1, "org.mozilla.firefox.desktop");
  tracker.addWindow(2, /*fromObserver=*/true);
  tracker.setAppId(2, "org.kde.konsole.desktop");

  EXPECT_FALSE(tracker.hasActiveWindow());
  EXPECT_TRUE(tracker.setState(1, kActive, kActive));
  EXPECT_TRUE(tracker.hasActiveWindow());
  EXPECT_EQ(tracker.activeAppId(), "org.mozilla.firefox");

  // Window 2 becomes ACTIVE *before* window 1 loses ACTIVE -> must switch immediately to konsole!
  EXPECT_TRUE(tracker.setState(2, kActive, kActive));
  EXPECT_TRUE(tracker.hasActiveWindow());
  EXPECT_EQ(tracker.activeAppId(), "org.kde.konsole");

  // Window 1 later drops ACTIVE -> konsole stays active.
  EXPECT_FALSE(tracker.setState(1, 0, kActive));
  EXPECT_TRUE(tracker.hasActiveWindow());
  EXPECT_EQ(tracker.activeAppId(), "org.kde.konsole");

  // When the active window drops ACTIVE before the next window gains ACTIVE, activeAppId_ stays stale
  // while hasActiveWindow() reports false so onImActivate() does not treat the stale app as settled.
  EXPECT_FALSE(tracker.setState(2, 0, kActive));
  EXPECT_FALSE(tracker.hasActiveWindow());
  EXPECT_EQ(tracker.activeAppId(), "org.kde.konsole");

  // Removing observer windows removes window 2 cleanly while keeping window 1.
  tracker.removeObserverWindows();
  EXPECT_EQ(tracker.size(), 1u);
}

TEST(WaylandImTest, DisplaySourceRepeatedPrepareAcrossNonWaylandWakeupsDoesNotDeadlock) {
  int fds[2] = {-1, -1};
  ASSERT_EQ(::socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0, fds), 0);

  wl_display *display = wl_display_connect_to_fd(fds[0]);
  ASSERT_NE(display, nullptr);

  sd_event *event = nullptr;
  ASSERT_GE(sd_event_new(&event), 0);

  struct State {
    sd_event *event = nullptr;
    int peerFd = -1;
    int ticks = 0;
    bool disconnected = false;
    sd_event_source *timer = nullptr;
  } st{event, fds[1], 0, false, nullptr};

  WaylandDisplaySource source;
  ASSERT_TRUE(source.attach(event, display, [&] {
    st.disconnected = true;
    sd_event_exit(event, 0);
  }));

  auto armTimer = [&](uint64_t delayUs) {
    uint64_t now = 0;
    sd_event_now(event, CLOCK_MONOTONIC, &now);
    if (!st.timer) {
      sd_event_add_time(
          event, &st.timer, CLOCK_MONOTONIC, now + delayUs, 1000,
          [](sd_event_source *src, uint64_t, void *userdata) -> int {
            auto *s = static_cast<State *>(userdata);
            ++s->ticks;
            if (s->ticks < 6) {
              uint64_t t = 0;
              sd_event_now(s->event, CLOCK_MONOTONIC, &t);
              sd_event_source_set_time(src, t + 2000);
              sd_event_source_set_enabled(src, SD_EVENT_ONESHOT);
              return 0;
            }
            if (s->ticks == 6) {
              // After 6 interleaved non-Wayland wakeups (each triggering onPrepare), send a valid
              // wl_display::delete_id event (object=1, opcode=1, size=12, id=99) so onIo calls
              // wl_display_read_events(). With the double-prepare bug, this deadlocks forever.
              const uint32_t msg[3] = {1u, (12u << 16) | 1u, 99u};
              const ssize_t w = ::write(s->peerFd, msg, sizeof(msg));
              (void)w;
              uint64_t t = 0;
              sd_event_now(s->event, CLOCK_MONOTONIC, &t);
              sd_event_source_set_time(src, t + 5000);
              sd_event_source_set_enabled(src, SD_EVENT_ONESHOT);
              return 0;
            }
            // Finally close the peer socket and verify disconnect callback fires cleanly.
            ::close(s->peerFd);
            s->peerFd = -1;
            return 0;
          },
          &st);
    }
  };
  armTimer(2000);

  // Safety timeout: if wl_display_read_events were ever to deadlock, fail cleanly instead of hanging.
  sd_event_source *watchdog = nullptr;
  uint64_t now = 0;
  sd_event_now(event, CLOCK_MONOTONIC, &now);
  sd_event_add_time(
      event, &watchdog, CLOCK_MONOTONIC, now + 2000000, 1000,
      [](sd_event_source *, uint64_t, void *userdata) -> int {
        sd_event_exit(static_cast<sd_event *>(userdata), 1);
        return 0;
      },
      event);

  const int rc = sd_event_loop(event);
  EXPECT_EQ(rc, 0);
  EXPECT_GE(st.ticks, 6);
  EXPECT_TRUE(st.disconnected);

  source.detach();
  if (st.timer) sd_event_source_unref(st.timer);
  if (watchdog) sd_event_source_unref(watchdog);
  if (st.peerFd >= 0) ::close(st.peerFd);
  wl_display_disconnect(display);
  sd_event_unref(event);
}

TEST(WaylandImTest, RepeatedStateForwardsOutsideComposition) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  // Simulate KWin wl_keyboard v10 compositor-side repeat (rate=0, delay=250).
  session.setRepeatInfo(/*rate=*/0, /*delay=*/250);
  session.onActivate();
  session.onCommitState(12);

  constexpr uint32_t kKeyBs = 14;
  session.onKey(100, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStatePressed, true);
  session.onKey(350, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateRepeated, true);
  session.onKey(383, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateRepeated, true);
  session.onKey(420, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateReleased, true);

  EXPECT_FALSE(sink.repeatArmed);
  EXPECT_EQ(sink.repeatArmCount, 0);
  ASSERT_EQ(sink.forwardedKeys.size(), 4u);
  EXPECT_EQ(sink.forwardedKeys[0], (ForwardedKeyEvent{12, 100, kKeyBs, wayland::kKeyStatePressed}));
  EXPECT_EQ(sink.forwardedKeys[1], (ForwardedKeyEvent{12, 350, kKeyBs, wayland::kKeyStateRepeated}));
  EXPECT_EQ(sink.forwardedKeys[2], (ForwardedKeyEvent{12, 383, kKeyBs, wayland::kKeyStateRepeated}));
  EXPECT_EQ(sink.forwardedKeys[3], (ForwardedKeyEvent{12, 420, kKeyBs, wayland::kKeyStateReleased}));

  // Also verify empty-preedit BackSpace repeat in Chinese mode forwards directly.
  sink.forwardedKeys.clear();
  app.selectLanguage(Lang::Chinese);
  EXPECT_TRUE(app.core().preedit().empty());
  session.onKey(500, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStatePressed, true);
  session.onKey(750, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateRepeated, true);
  session.onKey(800, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateReleased, true);

  ASSERT_EQ(sink.forwardedKeys.size(), 3u);
  EXPECT_EQ(sink.forwardedKeys[0], (ForwardedKeyEvent{12, 500, kKeyBs, wayland::kKeyStatePressed}));
  EXPECT_EQ(sink.forwardedKeys[1], (ForwardedKeyEvent{12, 750, kKeyBs, wayland::kKeyStateRepeated}));
  EXPECT_EQ(sink.forwardedKeys[2], (ForwardedKeyEvent{12, 800, kKeyBs, wayland::kKeyStateReleased}));
}

TEST(WaylandImTest, RepeatedStateRespectsRepeatRateAndInSessionTransitions) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  // Part 1: v10 client (repeatRate_ == 0) -> compositor-driven REPEATED feeds IME directly,
  // local repeat timer stays disarmed, and swallowed release is swallowed.
  session.setRepeatInfo(/*rate=*/0, /*delay=*/250);
  session.onActivate();
  session.onCommitState(4);
  app.selectLanguage(Lang::Japanese);

  constexpr uint32_t kKeyA = 30;
  constexpr uint32_t kKeyBs = 14;
  session.onKey(100, kKeyA, XKB_KEY_a, 0, wayland::kKeyStatePressed, true);
  EXPECT_FALSE(sink.repeatArmed);
  EXPECT_FALSE(session.repeatActive());
  const std::string preeditAfterPress = app.core().preedit().text();
  EXPECT_FALSE(preeditAfterPress.empty());

  session.onKey(350, kKeyA, XKB_KEY_a, 0, wayland::kKeyStateRepeated, true);
  const std::string preeditAfterRep1 = app.core().preedit().text();
  EXPECT_GT(preeditAfterRep1.size(), preeditAfterPress.size());

  session.onKey(383, kKeyA, XKB_KEY_a, 0, wayland::kKeyStateRepeated, true);
  const std::string preeditAfterRep2 = app.core().preedit().text();
  EXPECT_GT(preeditAfterRep2.size(), preeditAfterRep1.size());

  session.onKey(420, kKeyA, XKB_KEY_a, 0, wayland::kKeyStateReleased, true);
  EXPECT_TRUE(sink.forwardedKeys.empty());

  // Part 2: repeat_info(0) -> repeat_info(25) within the SAME activation restores local timer repeat.
  session.setRepeatInfo(/*rate=*/25, /*delay=*/400);
  session.onKey(500, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStatePressed, true);
  EXPECT_TRUE(sink.repeatArmed);
  EXPECT_TRUE(session.repeatActive());
  const std::string preeditAfterBs1 = app.core().preedit().text();
  EXPECT_LT(preeditAfterBs1.size(), preeditAfterRep2.size());

  // On KWin 6.7+ with a < v10 client (repeatRate_ > 0), compositor REPEATED events arriving
  // on the v10 grab MUST be ignored: no double-fire, timer stays armed, nothing forwarded.
  session.onKey(750, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateRepeated, true);
  EXPECT_EQ(app.core().preedit().text(), preeditAfterBs1);
  EXPECT_TRUE(sink.repeatArmed);
  EXPECT_TRUE(session.repeatActive());
  EXPECT_TRUE(sink.forwardedKeys.empty());

  // Local sd-event timer continues deleting the remaining 2 preedit chars, then emits balanced
  // press+release pulses once preedit empties.
  session.onRepeatTimerTick();
  EXPECT_FALSE(app.core().preedit().empty());
  EXPECT_TRUE(sink.forwardedKeys.empty());
  session.onRepeatTimerTick();
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_TRUE(sink.forwardedKeys.empty());

  // Even after preedit empties, stray compositor REPEATED while repeatRate_ > 0 is still ignored.
  session.onKey(820, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateRepeated, true);
  EXPECT_TRUE(sink.forwardedKeys.empty());
  EXPECT_TRUE(session.repeatActive());

  // Next local timer tick emits a balanced press+release pulse for the < v10 client.
  session.onRepeatTimerTick();
  ASSERT_EQ(sink.forwardedKeys.size(), 2u);
  EXPECT_EQ(sink.forwardedKeys[0].state, wayland::kKeyStatePressed);
  EXPECT_EQ(sink.forwardedKeys[1].state, wayland::kKeyStateReleased);

  session.onKey(900, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateReleased, true);
  EXPECT_FALSE(sink.repeatArmed);
  EXPECT_FALSE(session.repeatActive());
  EXPECT_EQ(sink.forwardedKeys.size(), 2u);
}

TEST(WaylandImTest, RepeatedStateForwardsInBypassImeFields) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.setRepeatInfo(/*rate=*/0, /*delay=*/250);
  session.onActivate();
  app.selectLanguage(Lang::Japanese);
  session.onContentType(0, wayland::kContentPurposePassword);
  session.onCommitState(20);
  ASSERT_TRUE(session.contentPolicy().bypassIme);

  constexpr uint32_t kKeyBs = 14;
  session.onKey(100, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStatePressed, true);
  session.onKey(350, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateRepeated, true);
  session.onKey(383, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateRepeated, true);
  session.onKey(420, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateReleased, true);

  ASSERT_EQ(sink.forwardedKeys.size(), 4u);
  EXPECT_EQ(sink.forwardedKeys[0], (ForwardedKeyEvent{20, 100, kKeyBs, wayland::kKeyStatePressed}));
  EXPECT_EQ(sink.forwardedKeys[1], (ForwardedKeyEvent{20, 350, kKeyBs, wayland::kKeyStateRepeated}));
  EXPECT_EQ(sink.forwardedKeys[2], (ForwardedKeyEvent{20, 383, kKeyBs, wayland::kKeyStateRepeated}));
  EXPECT_EQ(sink.forwardedKeys[3], (ForwardedKeyEvent{20, 420, kKeyBs, wayland::kKeyStateReleased}));
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_FALSE(sink.repeatArmed);

  // PIN fields also bypass IME and forward REPEATED letters verbatim.
  sink.forwardedKeys.clear();
  session.onContentType(0, wayland::kContentPurposePin);
  session.onCommitState(21);
  ASSERT_TRUE(session.contentPolicy().bypassIme);

  constexpr uint32_t kKeyA = 30;
  session.onKey(500, kKeyA, XKB_KEY_a, 0, wayland::kKeyStatePressed, true);
  session.onKey(750, kKeyA, XKB_KEY_a, 0, wayland::kKeyStateRepeated, true);
  session.onKey(800, kKeyA, XKB_KEY_a, 0, wayland::kKeyStateReleased, true);

  ASSERT_EQ(sink.forwardedKeys.size(), 3u);
  EXPECT_EQ(sink.forwardedKeys[0], (ForwardedKeyEvent{21, 500, kKeyA, wayland::kKeyStatePressed}));
  EXPECT_EQ(sink.forwardedKeys[1], (ForwardedKeyEvent{21, 750, kKeyA, wayland::kKeyStateRepeated}));
  EXPECT_EQ(sink.forwardedKeys[2], (ForwardedKeyEvent{21, 800, kKeyA, wayland::kKeyStateReleased}));
  EXPECT_TRUE(app.core().preedit().empty());
}

TEST(WaylandImTest, RepeatedStateSwallowedToForwardedTransitionBalancesRelease) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.setRepeatInfo(/*rate=*/0, /*delay=*/250);
  session.onActivate();
  session.onCommitState(15);
  app.selectLanguage(Lang::Chinese);

  // Compose "ni" (2 characters in preedit).
  constexpr uint32_t kKeyN = 49;
  constexpr uint32_t kKeyI = 23;
  constexpr uint32_t kKeyBs = 14;
  session.onKey(10, kKeyN, XKB_KEY_n, 0, wayland::kKeyStatePressed, true);
  session.onKey(20, kKeyN, XKB_KEY_n, 0, wayland::kKeyStateReleased, true);
  session.onKey(30, kKeyI, XKB_KEY_i, 0, wayland::kKeyStatePressed, true);
  session.onKey(40, kKeyI, XKB_KEY_i, 0, wayland::kKeyStateReleased, true);
  ASSERT_FALSE(app.core().preedit().empty());
  EXPECT_TRUE(sink.forwardedKeys.empty());

  // Press BackSpace: swallows 'i', preedit still has 'n'.
  session.onKey(100, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStatePressed, true);
  EXPECT_FALSE(app.core().preedit().empty());
  EXPECT_TRUE(sink.forwardedKeys.empty());

  // 1st REPEATED: swallows 'n', preedit is now empty.
  session.onKey(350, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateRepeated, true);
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_TRUE(sink.forwardedKeys.empty());

  // 2nd & 3rd REPEATED: preedit is empty -> transitions from swallowed to forwarded.
  // First hand-off emits PRESSED (satisfying wl_keyboard v10 ordering and KWin 6.6.x),
  // and subsequent ticks emit REPEATED.
  session.onKey(383, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateRepeated, true);
  session.onKey(416, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateRepeated, true);
  ASSERT_EQ(sink.forwardedKeys.size(), 2u);
  EXPECT_EQ(sink.forwardedKeys[0], (ForwardedKeyEvent{15, 383, kKeyBs, wayland::kKeyStatePressed}));
  EXPECT_EQ(sink.forwardedKeys[1], (ForwardedKeyEvent{15, 416, kKeyBs, wayland::kKeyStateRepeated}));

  // Release MUST be forwarded because REPEATED transitioned the key to forwardedKeys_.
  session.onKey(450, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateReleased, true);
  ASSERT_EQ(sink.forwardedKeys.size(), 3u);
  EXPECT_EQ(sink.forwardedKeys[2], (ForwardedKeyEvent{15, 450, kKeyBs, wayland::kKeyStateReleased}));

  // Subsequent swallowed BackSpace press+release must stay cleanly swallowed (no stale state).
  sink.forwardedKeys.clear();
  session.onKey(500, kKeyN, XKB_KEY_n, 0, wayland::kKeyStatePressed, true);
  session.onKey(510, kKeyN, XKB_KEY_n, 0, wayland::kKeyStateReleased, true);
  session.onKey(520, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStatePressed, true);
  session.onKey(530, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateReleased, true);
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_TRUE(sink.forwardedKeys.empty());

  // Edge case: key pressed BEFORE focus entered (not in swallowedKeys_), then REPEATED is
  // not swallowed -> forwards REPEATED directly (not PRESSED) and balances on RELEASED.
  session.onKey(560, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateRepeated, true);
  session.onKey(580, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateReleased, true);
  ASSERT_EQ(sink.forwardedKeys.size(), 2u);
  EXPECT_EQ(sink.forwardedKeys[0], (ForwardedKeyEvent{15, 560, kKeyBs, wayland::kKeyStateRepeated}));
  EXPECT_EQ(sink.forwardedKeys[1], (ForwardedKeyEvent{15, 580, kKeyBs, wayland::kKeyStateReleased}));

  // Edge case: key pressed BEFORE focus entered, then REPEATED is swallowed, then RELEASED.
  // Release must still be forwarded so the client is never left with a stuck key.
  sink.forwardedKeys.clear();
  session.onKey(600, kKeyN, XKB_KEY_n, 0, wayland::kKeyStateRepeated, true);
  EXPECT_FALSE(app.core().preedit().empty());
  EXPECT_TRUE(sink.forwardedKeys.empty());
  session.onKey(620, kKeyN, XKB_KEY_n, 0, wayland::kKeyStateReleased, true);
  ASSERT_EQ(sink.forwardedKeys.size(), 1u);
  EXPECT_EQ(sink.forwardedKeys[0], (ForwardedKeyEvent{15, 620, kKeyN, wayland::kKeyStateReleased}));
}

TEST(WaylandImTest, RepeatTimerTickContinuesForwardingAfterPreeditEmpties) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  // < v10 client: sebtype-im drives key repeat via sd-event timer.
  session.setRepeatInfo(/*rate=*/20, /*delay=*/500);
  session.onActivate();
  session.onCommitState(8);
  app.selectLanguage(Lang::Chinese);

  constexpr uint32_t kKeyN = 49;
  constexpr uint32_t kKeyI = 23;
  constexpr uint32_t kKeyBs = 14;
  session.onKey(10, kKeyN, XKB_KEY_n, 0, wayland::kKeyStatePressed, true);
  session.onKey(20, kKeyN, XKB_KEY_n, 0, wayland::kKeyStateReleased, true);
  session.onKey(30, kKeyI, XKB_KEY_i, 0, wayland::kKeyStatePressed, true);
  session.onKey(40, kKeyI, XKB_KEY_i, 0, wayland::kKeyStateReleased, true);
  ASSERT_FALSE(app.core().preedit().empty());

  // Hold BackSpace: press deletes 'i' (preedit "n") and arms initial 500 ms timer.
  session.onKey(100, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStatePressed, true);
  EXPECT_TRUE(session.repeatActive());
  EXPECT_TRUE(sink.repeatArmed);
  EXPECT_EQ(sink.lastRepeatDelayMs, 500u);
  EXPECT_TRUE(sink.forwardedKeys.empty());

  // 1st timer tick (t=600): deletes 'n' (preedit now empty), stays swallowed, rearms at 50 ms.
  session.onRepeatTimerTick();
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_TRUE(session.repeatActive());
  EXPECT_TRUE(sink.repeatArmed);
  EXPECT_EQ(sink.lastRepeatDelayMs, 50u);
  EXPECT_TRUE(sink.forwardedKeys.empty());

  // 2nd timer tick (t=650): preedit empty -> forwards balanced press+release pulse and keeps repeating.
  session.onRepeatTimerTick();
  EXPECT_TRUE(session.repeatActive());
  EXPECT_TRUE(sink.repeatArmed);
  EXPECT_EQ(sink.lastRepeatDelayMs, 50u);
  ASSERT_EQ(sink.forwardedKeys.size(), 2u);
  EXPECT_EQ(sink.forwardedKeys[0], (ForwardedKeyEvent{8, 650, kKeyBs, wayland::kKeyStatePressed}));
  EXPECT_EQ(sink.forwardedKeys[1], (ForwardedKeyEvent{8, 650, kKeyBs, wayland::kKeyStateReleased}));

  // 3rd timer tick (t=700): continues forwarding balanced press+release pulse.
  session.onRepeatTimerTick();
  EXPECT_TRUE(session.repeatActive());
  ASSERT_EQ(sink.forwardedKeys.size(), 4u);
  EXPECT_EQ(sink.forwardedKeys[2], (ForwardedKeyEvent{8, 700, kKeyBs, wayland::kKeyStatePressed}));
  EXPECT_EQ(sink.forwardedKeys[3], (ForwardedKeyEvent{8, 700, kKeyBs, wayland::kKeyStateReleased}));

  // Physical release stops repeat timer and is cleanly swallowed (no stray extra release).
  session.onKey(720, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateReleased, true);
  EXPECT_FALSE(session.repeatActive());
  EXPECT_FALSE(sink.repeatArmed);
  EXPECT_EQ(sink.forwardedKeys.size(), 4u);

  // setRepeatInfo(0, ...) while a local timer is armed must cancel it immediately.
  session.onKey(800, kKeyN, XKB_KEY_n, 0, wayland::kKeyStatePressed, true);
  EXPECT_TRUE(session.repeatActive());
  EXPECT_TRUE(sink.repeatArmed);
  session.setRepeatInfo(/*rate=*/0, /*delay=*/250);
  EXPECT_FALSE(session.repeatActive());
  EXPECT_FALSE(sink.repeatArmed);
  session.onKey(820, kKeyN, XKB_KEY_n, 0, wayland::kKeyStateReleased, true);
}

TEST(WaylandImTest, HeldToggleShortcutTogglesOnceAndReleasesCleanly) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.setRepeatInfo(/*rate=*/0, /*delay=*/250);
  session.onActivate();
  session.onCommitState(30);
  app.selectLanguage(Lang::Chinese);

  // Hold Ctrl+Shift+F under compositor-driven REPEATED: toggles alternate() ONCE, swallows all
  // repeats and release, and does not leak duplicate Core::swallow_ entries.
  constexpr uint32_t kKeyF = 33;
  const bool altInitial = app.core().alternate();
  session.onKey(100, kKeyF, XKB_KEY_F, mod::Ctrl | mod::Shift, wayland::kKeyStatePressed, true);
  EXPECT_NE(app.core().alternate(), altInitial);
  session.onKey(350, kKeyF, XKB_KEY_F, mod::Ctrl | mod::Shift, wayland::kKeyStateRepeated, true);
  session.onKey(383, kKeyF, XKB_KEY_F, mod::Ctrl | mod::Shift, wayland::kKeyStateRepeated, true);
  session.onKey(416, kKeyF, XKB_KEY_F, mod::Ctrl | mod::Shift, wayland::kKeyStateRepeated, true);
  EXPECT_NE(app.core().alternate(), altInitial);  // still toggled only once
  session.onKey(450, kKeyF, XKB_KEY_F, mod::Ctrl | mod::Shift, wayland::kKeyStateReleased, true);
  EXPECT_TRUE(sink.forwardedKeys.empty());

  // Also test holding Ctrl+Shift+F under < v10 local repeat timer (repeatRate_ > 0).
  session.setRepeatInfo(/*rate=*/20, /*delay=*/400);
  const bool altBeforeTimer = app.core().alternate();
  session.onKey(500, kKeyF, XKB_KEY_F, mod::Ctrl | mod::Shift, wayland::kKeyStatePressed, true);
  EXPECT_NE(app.core().alternate(), altBeforeTimer);
  session.onRepeatTimerTick();
  session.onRepeatTimerTick();
  session.onRepeatTimerTick();
  EXPECT_NE(app.core().alternate(), altBeforeTimer);  // still toggled only once
  session.onKey(700, kKeyF, XKB_KEY_F, mod::Ctrl | mod::Shift, wayland::kKeyStateReleased, true);
  EXPECT_FALSE(session.repeatActive());
  EXPECT_TRUE(sink.forwardedKeys.empty());

  // Verify no duplicate swallow_ entries leaked: a normal plain 'F' release is not swallowed by Core.
  const Key plainFRelease{XKB_KEY_F, 0, /*release=*/true};
  EXPECT_FALSE(app.core().key(plainFRelease));

  // Verify holding Super+Space under compositor-driven REPEATED toggles language only once.
  session.setRepeatInfo(/*rate=*/0, /*delay=*/250);
  constexpr uint32_t kKeySpace = 57;
  const Lang langBefore = app.core().language();
  session.onKey(800, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStatePressed, true);
  const Lang langAfterPress = app.core().language();
  EXPECT_NE(langAfterPress, langBefore);
  session.onKey(1050, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStateRepeated, true);
  session.onKey(1083, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStateRepeated, true);
  EXPECT_EQ(app.core().language(), langAfterPress);
  session.onKey(1120, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStateReleased, true);
  EXPECT_TRUE(sink.forwardedKeys.empty());
  const Key plainSpaceRelease{XKB_KEY_space, 0, /*release=*/true};
  EXPECT_FALSE(app.core().key(plainSpaceRelease));
}

TEST(WaylandImTest, CompactNoticePillOnShiftTapCapsLockAndLanguageSwitch) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.onActivate();
  session.onCommitState(1);

  constexpr uint32_t kKeySpace = 57;
  constexpr uint32_t kKeyLeftShift = 42;
  constexpr uint32_t kKeyCapsLock = 58;

  // Win+Space: English -> Chinese emits compact "中文".
  sink.popupUpdates.clear();
  session.onKey(100, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStatePressed, true);
  session.onKey(110, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStateReleased, true);
  ASSERT_EQ(app.core().language(), Lang::Chinese);
  ASSERT_FALSE(sink.popupUpdates.empty());
  EXPECT_EQ(sink.popupUpdates.front().notice, "中文");

  // Bare Shift tap in Chinese emits compact "abc" (NOT "中文 (Latin Mode)").
  sink.popupUpdates.clear();
  session.onKey(200, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  session.onKey(240, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);
  ASSERT_TRUE(app.core().latin());
  auto lastNonEmptyNotice = [&]() -> std::string {
    for (auto it = sink.popupUpdates.rbegin(); it != sink.popupUpdates.rend(); ++it) {
      if (!it->notice.empty()) return it->notice;
    }
    return {};
  };
  EXPECT_EQ(lastNonEmptyNotice(), "abc");

  // Bare Shift tap back to Chinese emits "中文".
  sink.popupUpdates.clear();
  session.onKey(300, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  session.onKey(340, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);
  ASSERT_FALSE(app.core().latin());
  EXPECT_EQ(lastNonEmptyNotice(), "中文");

  // Caps Lock on in Chinese emits compact "ABC", off returns "中文".
  sink.popupUpdates.clear();
  session.onKey(400, kKeyCapsLock, XKB_KEY_Caps_Lock, 0, wayland::kKeyStatePressed, false);
  session.onKey(420, kKeyCapsLock, XKB_KEY_Caps_Lock, mod::Lock, wayland::kKeyStateReleased, false);
  EXPECT_EQ(lastNonEmptyNotice(), "ABC");

  sink.popupUpdates.clear();
  session.onKey(500, kKeyCapsLock, XKB_KEY_Caps_Lock, mod::Lock, wayland::kKeyStatePressed, false);
  session.onKey(520, kKeyCapsLock, XKB_KEY_Caps_Lock, 0, wayland::kKeyStateReleased, false);
  EXPECT_EQ(lastNonEmptyNotice(), "中文");

  // Win+Space: Chinese -> English emits compact "en".
  sink.popupUpdates.clear();
  session.onKey(600, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStatePressed, true);
  session.onKey(610, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStateReleased, true);
  ASSERT_EQ(app.core().language(), Lang::English);
  EXPECT_EQ(lastNonEmptyNotice(), "en");
}

TEST(WaylandImTest, LateActiveAppIdDuringInFlightShiftTapPreservesSwitch) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  constexpr uint32_t kKeyLeftShift = 42;

  // Prime both "qq" and "com.t3tools.T3Code" in Chinese.
  session.setActiveAppId("com.t3tools.T3Code");
  session.onActivate();
  app.selectLanguage(Lang::Chinese);
  session.onDeactivate();

  session.setActiveAppId("qq");
  session.onActivate();
  app.selectLanguage(Lang::Chinese);
  session.onDeactivate();

  // Case A: Click into T3 Code while observerDisplay_ still reports stale "qq".
  // User presses Shift_L, late setActiveAppId("com.t3tools.T3Code") arrives mid-press, then Shift_L releases.
  session.onActivate();
  session.onCommitState(1);
  ASSERT_EQ(app.core().language(), Lang::Chinese);
  ASSERT_FALSE(app.core().latin());

  sink.popupUpdates.clear();
  session.onKey(100, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  session.setActiveAppId("com.t3tools.T3Code");
  session.onKey(140, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);

  EXPECT_EQ(session.activeAppId(), "com.t3tools.T3Code");
  EXPECT_EQ(app.core().language(), Lang::Chinese);
  EXPECT_TRUE(app.core().latin());
  ASSERT_FALSE(sink.popupUpdates.empty());
  EXPECT_EQ(sink.popupUpdates.back().notice, "abc");
  session.onDeactivate();

  // Case B: Switching from English app ("org.kde.konsole") into Chinese app ("com.t3tools.T3Code"):
  // Shift_L pressed before late setActiveAppId still resolves T3 Code's Chinese and completes the Shift tap.
  session.setActiveAppId("org.kde.konsole");
  session.onActivate();
  ASSERT_EQ(app.core().language(), Lang::English);
  session.onDeactivate();

  session.onActivate();
  session.onCommitState(2);
  ASSERT_EQ(app.core().language(), Lang::English);

  session.onKey(200, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  session.setActiveAppId("com.t3tools.T3Code");
  EXPECT_EQ(app.core().language(), Lang::Chinese);
  session.onKey(240, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);

  EXPECT_EQ(session.activeAppId(), "com.t3tools.T3Code");
  EXPECT_EQ(app.core().language(), Lang::Chinese);
  EXPECT_TRUE(app.core().latin());
}

TEST(WaylandImTest, LateActiveAppIdAfterShiftTapOrWinSpacePreservesToggleAndPerAppMemory) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  constexpr uint32_t kKeyLeftShift = 42;
  constexpr uint32_t kKeySpace = 57;

  // Prime "com.t3tools.T3Code" in Chinese, "org.kde.konsole" in English, and "qq" in Chinese.
  session.setActiveAppId("com.t3tools.T3Code");
  session.onActivate();
  app.selectLanguage(Lang::Chinese);
  session.onDeactivate();

  session.setActiveAppId("org.kde.konsole");
  session.onActivate();
  ASSERT_EQ(app.core().language(), Lang::English);
  session.onDeactivate();

  session.setActiveAppId("qq");
  session.onActivate();
  app.selectLanguage(Lang::Chinese);
  session.onDeactivate();

  // 1. Late setActiveAppId AFTER a completed Shift tap must NOT undo Shift-English ("abc").
  session.onActivate();
  session.onCommitState(10);
  session.onKey(100, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  session.onKey(140, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);
  ASSERT_TRUE(app.core().latin());

  const int hidesBefore = sink.popupHideCount;
  session.setActiveAppId("com.t3tools.T3Code");
  EXPECT_EQ(session.activeAppId(), "com.t3tools.T3Code");
  EXPECT_EQ(app.core().language(), Lang::Chinese);
  EXPECT_TRUE(app.core().latin());
  EXPECT_EQ(sink.popupHideCount, hidesBefore);
  session.onDeactivate();

  // 2. Late setActiveAppId AFTER Win+Space must NOT snap language back, and must keep previous app's language.
  session.setActiveAppId("qq");
  session.onActivate();
  ASSERT_EQ(app.core().language(), Lang::Chinese);
  session.onDeactivate();

  // Click into T3 Code (remembered as Chinese) while activeAppId_ is still stale "qq" (Chinese).
  session.onActivate();
  session.onCommitState(11);
  session.onKey(200, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStatePressed, true);
  session.onKey(210, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStateReleased, true);
  ASSERT_EQ(app.core().language(), Lang::English);

  // Late settle to T3 Code must keep English instead of reverting to T3 Code's old Chinese.
  session.setActiveAppId("com.t3tools.T3Code");
  EXPECT_EQ(app.core().language(), Lang::English);
  session.onDeactivate();

  // Returning to "qq" must still restore Chinese (not corrupted by the Win+Space meant for T3 Code).
  session.setActiveAppId("qq");
  session.onActivate();
  EXPECT_EQ(app.core().language(), Lang::Chinese);
  session.onDeactivate();

  // Returning to T3 Code must remember English (the language toggled into it).
  session.setActiveAppId("com.t3tools.T3Code");
  session.onActivate();
  EXPECT_EQ(app.core().language(), Lang::English);
  session.onDeactivate();

  // 3. Normal late setActiveAppId with NO user override still restores the target app's remembered language.
  session.setActiveAppId("qq");
  session.onActivate();
  ASSERT_EQ(app.core().language(), Lang::Chinese);
  session.onDeactivate();

  session.onActivate();  // stale "qq" (Chinese)
  ASSERT_EQ(app.core().language(), Lang::Chinese);
  session.setActiveAppId("org.kde.konsole");  // no user key -> restores Konsole's English
  EXPECT_EQ(app.core().language(), Lang::English);
  session.onDeactivate();

  // 4. Intermediate "wayland-unknown" before real app_id still protects Shift-English.
  session.setActiveAppId("qq");
  session.onActivate();
  ASSERT_EQ(app.core().language(), Lang::Chinese);
  session.onDeactivate();

  session.onActivate();
  session.onKey(300, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  session.onKey(340, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);
  ASSERT_TRUE(app.core().latin());
  session.setActiveAppId("");  // normalizes to "wayland-unknown"
  session.setActiveAppId("com.t3tools.T3Code");
  EXPECT_EQ(session.activeAppId(), "com.t3tools.T3Code");
  EXPECT_TRUE(app.core().latin());
}

TEST(WaylandImTest, EmptyPreeditResetPreservesInFlightShiftAndSwitchNoticePill) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.onActivate();
  session.onCommitState(5);
  app.selectLanguage(Lang::Chinese);

  constexpr uint32_t kKeyLeftShift = 42;
  constexpr uint32_t kKeyN = 49;
  constexpr uint32_t kKeyI = 23;

  // Empty-preedit onReset() between Shift_L press and release must NOT cancel the Shift tap or hide popup.
  const int hidesBefore = sink.popupHideCount;
  sink.popupUpdates.clear();
  session.onKey(100, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  session.onReset();
  EXPECT_EQ(sink.popupHideCount, hidesBefore);

  session.onKey(140, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);
  EXPECT_TRUE(app.core().latin());
  ASSERT_FALSE(sink.popupUpdates.empty());
  EXPECT_EQ(sink.popupUpdates.back().notice, "abc");

  // Another empty-preedit onReset() right after the notice pill is shown must NOT hide the pill.
  session.onReset();
  EXPECT_EQ(sink.popupHideCount, hidesBefore);

  // Toggle back to Chinese, compose "ni" inline, then onReset() with active preedit MUST clear
  // engine + client preedit and hide popup without emitting an unexpected commit.
  session.onKey(200, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  session.onKey(240, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);
  ASSERT_FALSE(app.core().latin());

  session.onKey(300, kKeyN, XKB_KEY_n, 0, wayland::kKeyStatePressed, true);
  session.onKey(310, kKeyN, XKB_KEY_n, 0, wayland::kKeyStateReleased, true);
  session.onKey(320, kKeyI, XKB_KEY_i, 0, wayland::kKeyStatePressed, true);
  session.onKey(330, kKeyI, XKB_KEY_i, 0, wayland::kKeyStateReleased, true);
  ASSERT_FALSE(app.core().preedit().empty());

  sink.commits.clear();
  const size_t preeditsBeforeZhReset = sink.preedits.size();
  session.onReset();
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_TRUE(sink.commits.empty());
  EXPECT_GT(sink.preedits.size(), preeditsBeforeZhReset);
  EXPECT_EQ(sink.preedits.back().text, "");
  EXPECT_GT(sink.popupHideCount, hidesBefore);

  // Inline preedit in Japanese: active preedit onReset() clears both engine and client preedit and hides popup.
  app.selectLanguage(Lang::Japanese);
  constexpr uint32_t kKeyA = 30;
  session.onKey(400, kKeyA, XKB_KEY_a, 0, wayland::kKeyStatePressed, true);
  session.onKey(410, kKeyA, XKB_KEY_a, 0, wayland::kKeyStateReleased, true);
  ASSERT_FALSE(app.core().preedit().empty());
  const int hidesBeforeJaReset = sink.popupHideCount;
  const size_t preeditsBeforeJaReset = sink.preedits.size();
  session.onReset();
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_GT(sink.preedits.size(), preeditsBeforeJaReset);
  EXPECT_EQ(sink.preedits.back().text, "");
  EXPECT_GT(sink.popupHideCount, hidesBeforeJaReset);

  // Empty-preedit onReset() MUST still cancel an active < v10 repeat timer (e.g. BackSpace held
  // past empty preedit) while still NOT hiding a fresh notice pill.
  session.setRepeatInfo(/*rate=*/20, /*delay=*/400);
  app.selectLanguage(Lang::Chinese);
  constexpr uint32_t kKeyBs = 14;
  session.onKey(500, kKeyN, XKB_KEY_n, 0, wayland::kKeyStatePressed, true);
  session.onKey(510, kKeyN, XKB_KEY_n, 0, wayland::kKeyStateReleased, true);
  ASSERT_FALSE(app.core().preedit().empty());
  session.onKey(520, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStatePressed, true);
  EXPECT_TRUE(app.core().preedit().empty());
  EXPECT_TRUE(session.repeatActive());
  EXPECT_TRUE(sink.repeatArmed);

  const int hidesBeforeRepeatReset = sink.popupHideCount;
  session.onReset();
  EXPECT_FALSE(session.repeatActive());
  EXPECT_FALSE(sink.repeatArmed);
  EXPECT_EQ(sink.popupHideCount, hidesBeforeRepeatReset);
  session.onKey(560, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateReleased, true);
}

TEST(WaylandImTest, MidSessionAppSwitchAfterSyncedActivationOrGracePreservesPerAppMemory) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  auto now = std::chrono::steady_clock::now();
  WaylandImSession session(&app, &sink, [&]() { return now; });

  constexpr uint32_t kKeySpace = 57;
  constexpr uint32_t kKeyN = 49;

  // Prime app-b in English and app-a in English.
  session.setActiveAppId("app-b");
  session.onActivate(/*appIdSynced=*/true);
  ASSERT_EQ(app.core().language(), Lang::English);
  session.onDeactivate();

  // Case 1: Synced activation on app-a. User switches app-a to Chinese and types, then
  // observerDisplay_ delivers app-b ACTIVE mid-session (before app-a's deactivate).
  // Must save app-a's new Chinese and restore app-b's English (NOT rebindApp!).
  session.setActiveAppId("app-a");
  session.onActivate(/*appIdSynced=*/true);
  session.onCommitState(1);
  ASSERT_EQ(app.core().language(), Lang::English);

  session.onKey(100, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStatePressed, true);
  session.onKey(110, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStateReleased, true);
  ASSERT_EQ(app.core().language(), Lang::Chinese);
  session.onKey(120, kKeyN, XKB_KEY_n, 0, wayland::kKeyStatePressed, true);
  session.onKey(130, kKeyN, XKB_KEY_n, 0, wayland::kKeyStateReleased, true);
  ASSERT_FALSE(app.core().preedit().empty());

  // Even 5 ms after synced activation, switching to app-b mid-session uses focusApp(), not rebindApp().
  now += std::chrono::milliseconds(5);
  session.setActiveAppId("app-b");
  EXPECT_EQ(app.core().language(), Lang::English);
  EXPECT_TRUE(app.core().preedit().empty());
  session.onDeactivate();

  // Returning to app-a must restore its newly chosen Chinese (not reverted to English).
  session.setActiveAppId("app-a");
  session.onActivate(/*appIdSynced=*/true);
  EXPECT_EQ(app.core().language(), Lang::Chinese);
  session.onDeactivate();

  // Case 2: Unsynced activation (e.g. observer sync timed out), user switches app-b to Chinese,
  // and > kLateAppIdGrace (300 ms) later switches to app-c mid-session before deactivate.
  // Past the grace period, must save app-b's Chinese and start app-c in home language (English).
  session.setActiveAppId("app-b");
  session.onActivate(/*appIdSynced=*/false);
  ASSERT_EQ(app.core().language(), Lang::English);
  session.onKey(200, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStatePressed, true);
  session.onKey(210, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStateReleased, true);
  ASSERT_EQ(app.core().language(), Lang::Chinese);

  now += std::chrono::milliseconds(500);
  session.setActiveAppId("app-c");  // brand-new app starts in home language (English)
  EXPECT_EQ(app.core().language(), Lang::English);
  session.onDeactivate();

  // Returning to app-b must still remember Chinese.
  session.setActiveAppId("app-b");
  session.onActivate(/*appIdSynced=*/true);
  EXPECT_EQ(app.core().language(), Lang::Chinese);
}

TEST(WaylandImTest, CompletedShiftTapInStaleEnglishReplaysWhenLateSettledAppIsChinese) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  auto now = std::chrono::steady_clock::now();
  WaylandImSession session(&app, &sink, [&]() { return now; });

  constexpr uint32_t kKeyLeftShift = 42;
  constexpr uint32_t kKeyA = 30;

  // Prime "com.t3tools.T3Code" in Chinese and "org.kde.konsole" in English.
  session.setActiveAppId("com.t3tools.T3Code");
  session.onActivate(/*appIdSynced=*/true);
  app.selectLanguage(Lang::Chinese);
  session.onDeactivate();

  session.setActiveAppId("org.kde.konsole");
  session.onActivate(/*appIdSynced=*/true);
  ASSERT_EQ(app.core().language(), Lang::English);
  session.onDeactivate();

  // 1. Unsynced activation with stale English "org.kde.konsole": user completes a full Shift_L tap
  // within 500 ms, then "com.t3tools.T3Code" settles within the 300 ms grace period -> enters Chinese abc!
  session.onActivate(/*appIdSynced=*/false);
  session.onCommitState(3);
  ASSERT_EQ(app.core().language(), Lang::English);

  sink.forwardedKeys.clear();
  sink.popupUpdates.clear();
  session.onKey(100, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  now += std::chrono::milliseconds(40);
  session.onKey(140, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);
  ASSERT_EQ(sink.forwardedKeys.size(), 2u);

  now += std::chrono::milliseconds(30);
  session.setActiveAppId("com.t3tools.T3Code");
  EXPECT_EQ(app.core().language(), Lang::Chinese);
  EXPECT_TRUE(app.core().latin());
  EXPECT_EQ(sink.forwardedKeys.size(), 2u);  // replay must NOT emit duplicate Shift key events
  ASSERT_FALSE(sink.popupUpdates.empty());
  EXPECT_EQ(sink.popupUpdates.back().notice, "abc");
  session.onDeactivate();

  // 2. Negative case: Shift+A chord in stale English must NOT replay as a standalone Shift tap.
  session.setActiveAppId("org.kde.konsole");
  session.onActivate(/*appIdSynced=*/true);
  session.onDeactivate();

  session.onActivate(/*appIdSynced=*/false);
  session.onKey(200, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  session.onKey(210, kKeyA, XKB_KEY_A, mod::Shift, wayland::kKeyStatePressed, true);
  session.onKey(220, kKeyA, XKB_KEY_A, mod::Shift, wayland::kKeyStateReleased, true);
  session.onKey(230, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);
  now += std::chrono::milliseconds(20);
  session.setActiveAppId("com.t3tools.T3Code");
  EXPECT_EQ(app.core().language(), Lang::Chinese);
  EXPECT_FALSE(app.core().latin());
  session.onDeactivate();

  // 3. Typing 'a' right after a completed Shift tap in stale English must NOT cancel replay.
  session.setActiveAppId("org.kde.konsole");
  session.onActivate(/*appIdSynced=*/true);
  session.onDeactivate();

  session.onActivate(/*appIdSynced=*/false);
  session.onKey(300, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  now += std::chrono::milliseconds(40);
  session.onKey(340, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);
  session.onKey(350, kKeyA, XKB_KEY_a, 0, wayland::kKeyStatePressed, true);
  session.onKey(360, kKeyA, XKB_KEY_a, 0, wayland::kKeyStateReleased, true);
  now += std::chrono::milliseconds(20);
  session.setActiveAppId("com.t3tools.T3Code");
  EXPECT_EQ(app.core().language(), Lang::Chinese);
  EXPECT_TRUE(app.core().latin());
  session.onDeactivate();

  // 4. Tapping Shift_L then Shift_R cancels out (even number of toggles).
  constexpr uint32_t kKeyRightShift = 54;
  session.setActiveAppId("org.kde.konsole");
  session.onActivate(/*appIdSynced=*/true);
  session.onDeactivate();

  session.onActivate(/*appIdSynced=*/false);
  session.onKey(400, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  now += std::chrono::milliseconds(20);
  session.onKey(420, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);
  session.onKey(440, kKeyRightShift, XKB_KEY_Shift_R, 0, wayland::kKeyStatePressed, false);
  now += std::chrono::milliseconds(20);
  session.onKey(460, kKeyRightShift, XKB_KEY_Shift_R, mod::Shift, wayland::kKeyStateReleased, false);
  now += std::chrono::milliseconds(20);
  session.setActiveAppId("com.t3tools.T3Code");
  EXPECT_EQ(app.core().language(), Lang::Chinese);
  EXPECT_FALSE(app.core().latin());
  session.onDeactivate();

  // 5. Negative case: Shift tap completed in stale English, but late settle arrives AFTER the 300 ms grace.
  session.setActiveAppId("org.kde.konsole");
  session.onActivate(/*appIdSynced=*/true);
  session.onDeactivate();

  session.onActivate(/*appIdSynced=*/false);
  session.onKey(500, kKeyLeftShift, XKB_KEY_Shift_L, 0, wayland::kKeyStatePressed, false);
  now += std::chrono::milliseconds(40);
  session.onKey(540, kKeyLeftShift, XKB_KEY_Shift_L, mod::Shift, wayland::kKeyStateReleased, false);
  now += std::chrono::milliseconds(400);  // past kLateAppIdGrace
  session.setActiveAppId("com.t3tools.T3Code");
  EXPECT_EQ(app.core().language(), Lang::Chinese);
  EXPECT_FALSE(app.core().latin());
}

TEST(WaylandImTest, DisplaySourceSyncWhileReadPreparedCompletesAndTimesOutWithoutDeadlock) {
  int fds[2] = {-1, -1};
  ASSERT_EQ(::socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0, fds), 0);

  wl_display *display = wl_display_connect_to_fd(fds[0]);
  ASSERT_NE(display, nullptr);

  sd_event *event = nullptr;
  ASSERT_GE(sd_event_new(&event), 0);

  WaylandDisplaySource source;
  bool disconnected = false;
  ASSERT_TRUE(source.attach(event, display, [&] {
    disconnected = true;
    sd_event_exit(event, 0);
  }));

  // Minimal mock compositor thread: answers the first wl_display::sync request with wl_callback::done
  // + wl_display::delete_id, then stays silent for the second sync to exercise bounded timeout.
  std::thread peer([peerFd = fds[1]]() {
    uint32_t req[3] = {0, 0, 0};
    size_t got = 0;
    while (got < sizeof(req)) {
      struct pollfd pfd{peerFd, POLLIN, 0};
      if (::poll(&pfd, 1, 1000) <= 0) return;
      const ssize_t r = ::read(peerFd, reinterpret_cast<char *>(req) + got, sizeof(req) - got);
      if (r <= 0) return;
      got += static_cast<size_t>(r);
    }
    // wl_display(1)::sync(opcode=0, size=12, new_id=req[2]).
    const uint32_t cbId = req[2];
    const uint32_t reply[6] = {
        cbId, (12u << 16) | 0u, 1u,    // wl_callback::done(serial=1)
        1u,   (12u << 16) | 1u, cbId,  // wl_display::delete_id(cbId)
    };
    const ssize_t w = ::write(peerFd, reply, sizeof(reply));
    (void)w;
  });

  struct SyncTestState {
    sd_event *event = nullptr;
    WaylandDisplaySource *source = nullptr;
    bool wasPreparedBeforeSync = false;
    bool firstSyncOk = false;
    bool secondSyncOk = true;
  } st{event, &source, false, false, true};

  sd_event_source *timer = nullptr;
  uint64_t now = 0;
  sd_event_now(event, CLOCK_MONOTONIC, &now);
  sd_event_add_time(
      event, &timer, CLOCK_MONOTONIC, now + 5000, 1000,
      [](sd_event_source *, uint64_t, void *userdata) -> int {
        auto *s = static_cast<SyncTestState *>(userdata);
        // onPrepare ran before this timer fired, so readPrepared_ is true (matching primaryLoop_::onIo).
        s->wasPreparedBeforeSync = s->source->readPrepared();
        s->firstSyncOk = s->source->sync(/*timeoutMs=*/500);
        // Peer does not answer a second sync -> must time out cleanly without hanging or disconnecting.
        s->secondSyncOk = s->source->sync(/*timeoutMs=*/15);
        sd_event_exit(s->event, 0);
        return 0;
      },
      &st);

  EXPECT_EQ(sd_event_loop(event), 0);
  peer.join();

  EXPECT_TRUE(st.wasPreparedBeforeSync);
  EXPECT_TRUE(st.firstSyncOk);
  EXPECT_FALSE(st.secondSyncOk);
  EXPECT_FALSE(disconnected);
  EXPECT_TRUE(source.attached());

  source.detach();
  if (timer) sd_event_source_unref(timer);
  ::close(fds[1]);
  wl_display_disconnect(display);
  sd_event_unref(event);
}

TEST(WaylandImTest, ExtractSurroundingContextUtf8SlicingAndSelection) {
  // Multi-byte Chinese + emoji: "你"(3) "好"(3) "😀"(4) "世"(3) "界"(3) = 16 bytes
  const std::string text = "你好😀世界";

  // Idle caret after "😀" (byte 10).
  const auto idle = extractSurroundingContext(text, 10, 10);
  EXPECT_EQ(idle.before, "你好😀");
  EXPECT_EQ(idle.after, "世界");
  EXPECT_FALSE(idle.selection);

  // Forward selection over "😀" (cursor 10, anchor 6) -> before up to min(6), after from max(10).
  const auto fwd = extractSurroundingContext(text, 10, 6);
  EXPECT_EQ(fwd.before, "你好");
  EXPECT_EQ(fwd.after, "世界");
  EXPECT_TRUE(fwd.selection);

  // Backward selection over "好😀" (cursor 3, anchor 10).
  const auto back = extractSurroundingContext(text, 3, 10);
  EXPECT_EQ(back.before, "你");
  EXPECT_EQ(back.after, "世界");
  EXPECT_TRUE(back.selection);

  // UTF-8-safe tail cap (~1000 bytes) and head cap (~64 bytes): never split a 3-byte char.
  std::string longBefore;
  for (int i = 0; i < 400; ++i) longBefore += "汉";  // 1200 bytes
  std::string longAfter;
  for (int i = 0; i < 30; ++i) longAfter += "字";  // 90 bytes
  const std::string combined = longBefore + longAfter;
  const auto capped = extractSurroundingContext(combined, static_cast<uint32_t>(longBefore.size()),
                                                static_cast<uint32_t>(longBefore.size()));
  EXPECT_LE(capped.before.size(), kMaxSurroundingBeforeBytes);
  EXPECT_EQ(capped.before.size() % 3u, 0u);  // intact 3-byte UTF-8 chars
  EXPECT_EQ(capped.before.size(), 999u);
  EXPECT_LE(capped.after.size(), kMaxSurroundingAfterBytes);
  EXPECT_EQ(capped.after.size() % 3u, 0u);  // intact 3-byte UTF-8 chars
  EXPECT_EQ(capped.after.size(), 63u);
  EXPECT_FALSE(capped.selection);

  // Mid-codepoint cursor/anchor byte offsets snap safely to codepoint boundaries.
  const auto snapped = extractSurroundingContext("你好世界", 4, 4);  // byte 4 is inside "好" (bytes 3..5)
  EXPECT_EQ(snapped.before, "你");
  EXPECT_EQ(snapped.after, "世界");
  EXPECT_FALSE(snapped.selection);
}

TEST(WaylandImTest, TrustedScopeRejectsWaylandUnknownAndClearsOnDeactivate) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  auto now = std::chrono::steady_clock::now();
  WaylandImSession session(&app, &sink, [&now] { return now; });

  // Default "wayland-unknown" must never acquire a RAM scope.
  session.onActivate(/*appIdSynced=*/false);
  session.onCommitState(1);
  EXPECT_TRUE(app.core().activeScope().empty());

  // Late initial settle to a trusted app sets the scope.
  session.setActiveAppId("org.mozilla.firefox.desktop");
  EXPECT_EQ(app.core().activeScope(), "org.mozilla.firefox");

  // Deactivate clears scope.
  session.onDeactivate();
  EXPECT_TRUE(app.core().activeScope().empty());

  // Re-activating on a known app with appIdSynced=true restores its scope immediately.
  session.onActivate(/*appIdSynced=*/true);
  session.onCommitState(2);
  EXPECT_EQ(app.core().activeScope(), "org.mozilla.firefox");

  // Unsynchronized activation (appIdSynced=false) with stale previous appId MUST keep scope
  // cleared until the window observer confirms the active window (even when it confirms the same app!).
  session.onDeactivate();
  EXPECT_TRUE(app.core().activeScope().empty());
  session.onActivate(/*appIdSynced=*/false);
  session.onCommitState(3);
  EXPECT_EQ(session.activeAppId(), "org.mozilla.firefox");
  EXPECT_TRUE(app.core().activeScope().empty());
  // Observer confirms the same app -> settles session and enables its trusted scope.
  session.setActiveAppId("org.mozilla.firefox.desktop");
  EXPECT_EQ(app.core().activeScope(), "org.mozilla.firefox");

  // Unsynchronized activation followed by settlement to a different app switches scope to the new app.
  session.onDeactivate();
  session.onActivate(/*appIdSynced=*/false);
  session.onCommitState(4);
  EXPECT_TRUE(app.core().activeScope().empty());
  session.setActiveAppId("org.kde.kate.desktop");
  EXPECT_EQ(app.core().activeScope(), "org.kde.kate");

  // Active window disappears / observer tears down: trusted scope is explicitly revoked even while
  // activeAppId_ retains the last app as fallback, and requires fresh confirmation to re-enable.
  session.clearActiveAppScope();
  EXPECT_EQ(session.activeAppId(), "org.kde.kate");
  EXPECT_TRUE(app.core().activeScope().empty());
  session.setActiveAppId("org.kde.kate.desktop");
  EXPECT_EQ(app.core().activeScope(), "org.kde.kate");

  // RebindApp path (late settle after user override) also sets trusted scope.
  session.onDeactivate();
  session.setActiveAppId("wayland-unknown");
  session.onActivate(/*appIdSynced=*/false);
  session.onCommitState(5);
  EXPECT_TRUE(app.core().activeScope().empty());
  constexpr uint32_t kKeySpace = 57;
  session.onKey(10, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStatePressed, true);
  session.onKey(20, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStateReleased, true);
  ASSERT_EQ(app.core().language(), Lang::Chinese);
  session.setActiveAppId("com.t3tools.T3Code");
  EXPECT_EQ(app.core().activeScope(), "com.t3tools.T3Code");
}

TEST(WaylandImTest, HybridSurroundingTextDedupComposingAndPasswordGating) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.setActiveAppId("org.kde.kate");
  session.onActivate(/*appIdSynced=*/true);
  session.onCommitState(1);
  app.selectLanguage(Lang::Chinese);

  // Stopped engine must NOT be cold-started by surrounding_text on commit_state.
  app.core().stop(Lang::Chinese);
  ASSERT_EQ(app.core().running(Lang::Chinese), nullptr);
  session.onSurroundingText("未启动时的上下文", 24, 24);
  session.onCommitState(2);
  EXPECT_EQ(app.core().running(Lang::Chinese), nullptr);
  EXPECT_EQ(session.contextPushCount(), 0u);

  // Once the engine is running, surrounding_text + commit_state forwards context once.
  ASSERT_NE(app.core().engine(Lang::Chinese), nullptr);
  session.onSurroundingText("今天天气不错", 18, 18);
  session.onCommitState(3);
  EXPECT_EQ(session.contextPushCount(), 1u);

  // Redundant identical surrounding_text + commit_state must be deduplicated.
  session.onSurroundingText("今天天气不错", 18, 18);
  session.onCommitState(4);
  EXPECT_EQ(session.contextPushCount(), 1u);

  // Changed text forwards once more.
  session.onSurroundingText("今天天气真好", 18, 18);
  session.onCommitState(5);
  EXPECT_EQ(session.contextPushCount(), 2u);

  // While composing, surrounding_text updates must NOT push setContext.
  constexpr uint32_t kKeyN = 49;
  session.onKey(100, kKeyN, XKB_KEY_n, 0, wayland::kKeyStatePressed, true);
  session.onKey(110, kKeyN, XKB_KEY_n, 0, wayland::kKeyStateReleased, true);
  ASSERT_TRUE(app.core().running(Lang::Chinese) && app.core().running(Lang::Chinese)->composing());
  session.onSurroundingText("今天天气真好n", 19, 19);
  session.onCommitState(6);
  EXPECT_EQ(session.contextPushCount(), 2u);

  // Password field: even when surrounding_text arrives BEFORE content_type in the same commit_state batch,
  // password text must NEVER be forwarded to Core::setContext().
  session.onDeactivate();
  session.onActivate(/*appIdSynced=*/true);
  const uint64_t pushesBeforePwd = session.contextPushCount();
  session.onSurroundingText("super-secret-password", 21, 21);
  session.onContentType(0, wayland::kContentPurposePassword);
  session.onCommitState(7);
  EXPECT_EQ(session.contextPushCount(), pushesBeforePwd);
  EXPECT_EQ(app.core().field(), Field::Password);
  EXPECT_TRUE(app.core().activeScope().empty());
}

TEST(WaylandImTest, CommitAndIdleKeyClearStaleSurroundingSnapshot) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.setActiveAppId("org.kde.kate");
  session.onActivate(/*appIdSynced=*/true);
  session.onCommitState(1);
  app.selectLanguage(Lang::Chinese);
  ASSERT_NE(app.core().engine(Lang::Chinese), nullptr);

  // Client reports initial surrounding text while idle.
  session.onSurroundingText("你好", 6, 6);
  session.onCommitState(2);
  EXPECT_EQ(session.contextPushCount(), 1u);

  // Simulate committing text (e.g. a Chinese word) when the client does not immediately
  // send an updated surrounding_text event.
  PanelUpdate commitUpd;
  commitUpd.commit = "世界";
  session.applyUpdate(commitUpd);

  // Typing the next key must NOT re-push the stale pre-commit "你好" snapshot.
  constexpr uint32_t kKeyN = 49;
  session.onKey(100, kKeyN, XKB_KEY_n, 0, wayland::kKeyStatePressed, true);
  session.onKey(110, kKeyN, XKB_KEY_n, 0, wayland::kKeyStateReleased, true);
  EXPECT_EQ(session.contextPushCount(), 1u);

  // Cancel composition, then test that an idle non-modifier key (BackSpace) also clears
  // the surrounding snapshot so a subsequent typing key does not re-push stale text.
  constexpr uint32_t kKeyEsc = 1;
  constexpr uint32_t kKeyBs = 14;
  session.onKey(120, kKeyEsc, XKB_KEY_Escape, 0, wayland::kKeyStatePressed, true);
  session.onKey(130, kKeyEsc, XKB_KEY_Escape, 0, wayland::kKeyStateReleased, true);
  session.onSurroundingText("你好世界", 12, 12);
  session.onCommitState(3);
  EXPECT_EQ(session.contextPushCount(), 2u);
  session.onKey(140, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStatePressed, true);
  session.onKey(150, kKeyBs, XKB_KEY_BackSpace, 0, wayland::kKeyStateReleased, true);
  session.onKey(160, kKeyN, XKB_KEY_n, 0, wayland::kKeyStatePressed, true);
  session.onKey(170, kKeyN, XKB_KEY_n, 0, wayland::kKeyStateReleased, true);
  EXPECT_EQ(session.contextPushCount(), 2u);
}

TEST(WaylandImTest, CancelCompositionPreservesSurroundingForLanguageSwitch) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockWaylandSink sink;
  WaylandImSession session(&app, &sink);

  session.setActiveAppId("org.kde.kate");
  session.onActivate(/*appIdSynced=*/true);
  session.onCommitState(1);
  ASSERT_NE(app.core().engine(Lang::Chinese), nullptr);
  ASSERT_NE(app.core().engine(Lang::Japanese), nullptr);
  Settings s = app.core().settings();
  s.languages = {Lang::Japanese, Lang::Chinese};
  app.core().setSettings(s);
  app.selectLanguage(Lang::Chinese);

  session.onSurroundingText("未変更の文脈", 18, 18);
  session.onCommitState(2);
  EXPECT_EQ(session.contextPushCount(), 1u);

  // Start Chinese composition (consumed, does not modify the client field), then cancel with Escape.
  constexpr uint32_t kKeyN = 49;
  constexpr uint32_t kKeyEsc = 1;
  constexpr uint32_t kKeySpace = 57;
  session.onKey(100, kKeyN, XKB_KEY_n, 0, wayland::kKeyStatePressed, true);
  session.onKey(110, kKeyN, XKB_KEY_n, 0, wayland::kKeyStateReleased, true);
  ASSERT_TRUE(app.core().running(Lang::Chinese)->composing());
  session.onKey(120, kKeyEsc, XKB_KEY_Escape, 0, wayland::kKeyStatePressed, true);
  session.onKey(130, kKeyEsc, XKB_KEY_Escape, 0, wayland::kKeyStateReleased, true);
  ASSERT_FALSE(app.core().running(Lang::Chinese)->composing());
  EXPECT_TRUE(sink.commits.empty());

  // Switch to Japanese via Super+Space without any new surrounding_text event:
  // the preserved snapshot must be forwarded to the newly selected engine.
  session.onKey(140, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStatePressed, true);
  session.onKey(150, kKeySpace, XKB_KEY_space, mod::Super, wayland::kKeyStateReleased, true);
  EXPECT_EQ(app.core().language(), Lang::Japanese);
  EXPECT_EQ(session.contextPushCount(), 2u);
}

TEST(WaylandImTest, PopupControllerExpandedModeNavigationPagingAndAutoCollapse) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  ui::PopupController popup(&app, nullptr, nullptr);
  app.setPopupController(&popup);

  // Wire a minimal FrontendSink that forwards PanelUpdate straight into PopupController.
  struct PopupForwardSink final : public FrontendSink {
    SebTypeApp *app = nullptr;
    ui::PopupController *popup = nullptr;
    std::vector<std::string> commits;
    void applyUpdate(const PanelUpdate &u) override {
      if (!u.commit.empty()) commits.push_back(u.commit);
      if (u.holdPanel) return;
      popup->showUpdate(ui::PopupBackend::Wayland, u, app->core().language(), app->uiLanguage(),
                        app->core().alternate(), app->core().icon());
    }
  };
  PopupForwardSink sink;
  sink.app = &app;
  sink.popup = &popup;
  app.setActiveFrontend(&sink);
  app.selectLanguage(Lang::Chinese);

  // Type "shi" to produce many Chinese candidates (> 30).
  for (uint32_t sym : {uint32_t{'s'}, uint32_t{'h'}, uint32_t{'i'}}) {
    EXPECT_TRUE(app.processKey({sym, 0, false}, &sink));
    app.processKey({sym, 0, true}, &sink);
  }
  ASSERT_FALSE(popup.isExpanded());
  const auto collapsedLayout = popup.renderer().lastLayout();
  ASSERT_FALSE(collapsedLayout.expandBox.empty());
  ASSERT_TRUE(collapsedLayout.hasNext);
  const float collapsedWidth = collapsedLayout.width;

  // 1. Click ⌄ to expand -> exact same width, multi-row grid, active row 0 labeled 1..N.
  popup.handleClick((collapsedLayout.expandBox.l + collapsedLayout.expandBox.r) * 0.5f,
                    (collapsedLayout.expandBox.t + collapsedLayout.expandBox.b) * 0.5f);
  ASSERT_TRUE(popup.isExpanded());
  const auto exp0 = popup.renderer().lastLayout();
  EXPECT_FLOAT_EQ(exp0.width, collapsedWidth);
  EXPECT_GT(exp0.height, collapsedLayout.height);
  EXPECT_GE(exp0.rows.size(), 2u);
  EXPECT_EQ(exp0.activeRow, 0);
  EXPECT_EQ(exp0.cells[0].label, "1.");
  EXPECT_TRUE(exp0.cells[static_cast<size_t>(exp0.rows[1].start)].label.empty());

  // 2. Press Down -> active row moves to row 1 without changing width or cell positions.
  EXPECT_TRUE(app.processKey({XKB_KEY_Down, 0, false}, &sink));
  EXPECT_TRUE(app.processKey({XKB_KEY_Down, 0, true}, &sink));
  ASSERT_TRUE(popup.isExpanded());
  const auto expAfterDown = popup.renderer().lastLayout();
  EXPECT_EQ(expAfterDown.activeRow, 1);
  EXPECT_EQ(expAfterDown.cells[static_cast<size_t>(expAfterDown.rows[1].start)].label, "1.");
  EXPECT_TRUE(expAfterDown.cells[0].label.empty());

  // 3. Page forward via PageDown (or mouse wheel) and back via PageUp.
  if (expAfterDown.hasNext) {
    const std::string firstPage0 = expAfterDown.cells[0].text;
    EXPECT_TRUE(app.processKey({XKB_KEY_Page_Down, 0, false}, &sink));
    EXPECT_TRUE(app.processKey({XKB_KEY_Page_Down, 0, true}, &sink));
    ASSERT_TRUE(popup.isExpanded());
    const auto expPage1 = popup.renderer().lastLayout();
    EXPECT_TRUE(expPage1.hasPrev);
    EXPECT_NE(expPage1.cells[0].text, firstPage0);

    // Page back with scroll wheel up -> returns to exact page 0.
    popup.handleScroll(/*nextPage=*/false);
    ASSERT_TRUE(popup.isExpanded());
    EXPECT_FALSE(popup.renderer().lastLayout().hasPrev);
    EXPECT_EQ(popup.renderer().lastLayout().cells[0].text, firstPage0);
  }

  // 4. Press Down to row 1, then press '2' -> commits 2nd candidate on row 1 and auto-collapses!
  EXPECT_TRUE(app.processKey({XKB_KEY_Down, 0, false}, &sink));
  EXPECT_TRUE(app.processKey({XKB_KEY_Down, 0, true}, &sink));
  const auto expBeforeDigit = popup.renderer().lastLayout();
  ASSERT_GE(expBeforeDigit.rows[1].end - expBeforeDigit.rows[1].start, 2);
  const std::string expectedPick = expBeforeDigit.cells[static_cast<size_t>(expBeforeDigit.rows[1].start + 1)].text;
  EXPECT_TRUE(app.processKey({'2', 0, false}, &sink));
  EXPECT_TRUE(app.processKey({'2', 0, true}, &sink));
  EXPECT_FALSE(popup.isExpanded());
  ASSERT_EQ(sink.commits.size(), 1u);
  EXPECT_EQ(sink.commits.back(), expectedPick);

  // 5. Re-type "shi", expand, press Esc -> collapses without cancelling composition!
  for (uint32_t sym : {uint32_t{'s'}, uint32_t{'h'}, uint32_t{'i'}}) {
    app.processKey({sym, 0, false}, &sink);
    app.processKey({sym, 0, true}, &sink);
  }
  const auto col2 = popup.renderer().lastLayout();
  popup.handleClick((col2.expandBox.l + col2.expandBox.r) * 0.5f, (col2.expandBox.t + col2.expandBox.b) * 0.5f);
  ASSERT_TRUE(popup.isExpanded());
  EXPECT_TRUE(app.processKey({XKB_KEY_Escape, 0, false}, &sink));
  EXPECT_TRUE(app.processKey({XKB_KEY_Escape, 0, true}, &sink));
  EXPECT_FALSE(popup.isExpanded());
  EXPECT_TRUE(app.core().running(Lang::Chinese)->composing());

  // 6. Expand again, then type a letter ('j') -> auto-collapses and appends 'j' to preedit!
  const auto col3 = popup.renderer().lastLayout();
  popup.handleClick((col3.expandBox.l + col3.expandBox.r) * 0.5f, (col3.expandBox.t + col3.expandBox.b) * 0.5f);
  ASSERT_TRUE(popup.isExpanded());
  EXPECT_TRUE(app.processKey({'j', 0, false}, &sink));
  app.processKey({'j', 0, true}, &sink);
  EXPECT_FALSE(popup.isExpanded());
  EXPECT_NE(app.core().preedit().text().find('j'), std::string::npos);

  // 7. Expand again, then focusApp() -> auto-collapses cleanly.
  const auto col4 = popup.renderer().lastLayout();
  if (!col4.expandBox.empty()) {
    popup.handleClick((col4.expandBox.l + col4.expandBox.r) * 0.5f, (col4.expandBox.t + col4.expandBox.b) * 0.5f);
    ASSERT_TRUE(popup.isExpanded());
    app.focusApp("org.kde.konsole");
    EXPECT_FALSE(popup.isExpanded());
  }

  // 8. PC Japanese: highlightCandidate() preserves highlight on collapse, out-of-range selectExpandedCandidate()
  // is a safe no-op, and valid selectExpandedCandidate() commits single-segment conversion.
  Settings s = app.core().settings();
  s.languages = {Lang::Japanese, Lang::Chinese, Lang::English};
  app.core().setSettings(s);
  app.selectLanguage(Lang::Japanese);
  ASSERT_NE(app.core().engine(Lang::Japanese), nullptr);
  for (uint32_t sym : {uint32_t{'k'}, uint32_t{'a'}, uint32_t{'n'}, uint32_t{'j'}, uint32_t{'i'}}) {
    app.processKey({sym, 0, false}, &sink);
    app.processKey({sym, 0, true}, &sink);
  }
  // Enter conversion and open candidate window with two Space taps.
  app.processKey({XKB_KEY_space, 0, false}, &sink);
  app.processKey({XKB_KEY_space, 0, true}, &sink);
  app.processKey({XKB_KEY_space, 0, false}, &sink);
  app.processKey({XKB_KEY_space, 0, true}, &sink);
  bool jaHasMore = false;
  const auto jaCands = app.core().candidateWindow(0, 20, jaHasMore);
  ASSERT_GE(jaCands.size(), 3u);
  app.core().highlightCandidate(2);
  EXPECT_EQ(app.core().highlighted(), 2);
  // Out-of-range index must not commit or mutate composition.
  const size_t commitsBefore = sink.commits.size();
  app.core().selectExpandedCandidate(9999);
  app.update(&sink);
  EXPECT_EQ(sink.commits.size(), commitsBefore);
  EXPECT_TRUE(app.core().running(Lang::Japanese)->composing());
  // Valid expanded index commits single-segment Japanese conversion cleanly.
  app.core().selectExpandedCandidate(2);
  app.update(&sink);
  EXPECT_EQ(sink.commits.size(), commitsBefore + 1u);
  EXPECT_EQ(sink.commits.back(), jaCands[2].text);
  EXPECT_FALSE(app.core().running(Lang::Japanese)->composing());
}

}  // namespace
}  // namespace sebtype::daemon
