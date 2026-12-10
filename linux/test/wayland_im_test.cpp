// Unit tests for SebType's Apache-2.0 Wayland IM protocol helpers and session state machine.
// Apache-2.0, SebType.
#include "wayland_im.h"

#include <gtest/gtest.h>
#include <xkbcommon/xkbcommon-keysyms.h>

#include <filesystem>
#include <string>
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

  // Chinese with PinyinRow=true -> preeditInPanel=true, no client preedit emitted.
  EXPECT_TRUE(session.wantsPreeditInPanel(Lang::Chinese, true));
  EXPECT_FALSE(session.wantsPreeditInPanel(Lang::Chinese, false));
  EXPECT_FALSE(session.wantsPreeditInPanel(Lang::Japanese, true));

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

}  // namespace
}  // namespace sebtype::daemon
