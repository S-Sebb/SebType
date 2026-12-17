// Unit tests for SebType's Apache-2.0 IBus Portal protocol helpers. Apache-2.0, SebType.
#include "ibus_portal.h"

#include <gtest/gtest.h>

#include <filesystem>
#include <unistd.h>

namespace sebtype::daemon {
namespace {

TEST(IbusPortalTest, KeyModifierAndReleaseTranslation) {
  const Key press = ibus::keyFromIbus(0x20, ibus::kSuperMask);
  EXPECT_EQ(press.sym, 0x20u);
  EXPECT_EQ(press.mods, mod::Super);
  EXPECT_FALSE(press.release);

  // X11/Qt Mod4Mask also maps to mod::Super.
  const Key mod4Press = ibus::keyFromIbus(0x20, ibus::kMod4Mask);
  EXPECT_EQ(mod4Press.mods, mod::Super);

  const Key chord = ibus::keyFromIbus('f', ibus::kShiftMask | ibus::kLockMask | ibus::kControlMask |
                                               ibus::kMod1Mask | ibus::kButtonMask | ibus::kReleaseMask);
  EXPECT_EQ(chord.sym, static_cast<uint32_t>('f'));
  EXPECT_EQ(chord.mods, mod::Shift | mod::Lock | mod::Ctrl | mod::Alt | mod::NoTap);
  EXPECT_TRUE(chord.release);
}

TEST(IbusPortalTest, ContentTypePasswordAndIncognitoPolicies) {
  // Normal text field
  EXPECT_EQ(ibus::contentPolicyFromIbus(0, 0), (ibus::ContentPolicy{false, Field::Text, true}));
  // URL (5), Email (6), Uppercase words (1<<5), Uppercase sentences (1<<6) must NOT bypass IME or disable learning.
  EXPECT_EQ(ibus::contentPolicyFromIbus(5, 0), (ibus::ContentPolicy{false, Field::Text, true}));
  EXPECT_EQ(ibus::contentPolicyFromIbus(6, 0), (ibus::ContentPolicy{false, Field::Text, true}));
  EXPECT_EQ(ibus::contentPolicyFromIbus(0, 1u << 5), (ibus::ContentPolicy{false, Field::Text, true}));
  EXPECT_EQ(ibus::contentPolicyFromIbus(0, 1u << 6), (ibus::ContentPolicy{false, Field::Text, true}));

  // Password (8), PIN (9), and HIDDEN_TEXT (1<<12) bypass IME completely.
  EXPECT_EQ(ibus::contentPolicyFromIbus(ibus::kPurposePassword, 0), (ibus::ContentPolicy{true, Field::Password, false}));
  EXPECT_EQ(ibus::contentPolicyFromIbus(ibus::kPurposePin, 0), (ibus::ContentPolicy{true, Field::Password, false}));
  EXPECT_EQ(ibus::contentPolicyFromIbus(0, ibus::kHintHiddenText), (ibus::ContentPolicy{true, Field::Password, false}));

  // PRIVATE (1<<11) keeps IME active while disabling learning.
  EXPECT_EQ(ibus::contentPolicyFromIbus(0, ibus::kHintPrivate), (ibus::ContentPolicy{false, Field::Text, false}));
  // Password takes precedence over PRIVATE.
  EXPECT_EQ(ibus::contentPolicyFromIbus(ibus::kPurposePassword, ibus::kHintPrivate),
            (ibus::ContentPolicy{true, Field::Password, false}));
}

TEST(IbusPortalTest, GenericClientNameClassification) {
  EXPECT_TRUE(ibus::isGenericClientName(""));
  EXPECT_TRUE(ibus::isGenericClientName("(null)"));
  EXPECT_TRUE(ibus::isGenericClientName("QIBusInputContext"));
  EXPECT_TRUE(ibus::isGenericClientName("gtk-im"));
  EXPECT_TRUE(ibus::isGenericClientName("gtk3-im"));
  EXPECT_TRUE(ibus::isGenericClientName("gtk4-im"));
  EXPECT_TRUE(ibus::isGenericClientName("gtk3-im:"));
  EXPECT_TRUE(ibus::isGenericClientName("gtk3-im:(null)"));
  EXPECT_TRUE(ibus::isGenericClientName("gtk-im:fake"));
  EXPECT_FALSE(ibus::isGenericClientName("wechat"));
  EXPECT_FALSE(ibus::isGenericClientName("firefox"));
  EXPECT_FALSE(ibus::isGenericClientName("onlyoffice"));
  EXPECT_FALSE(ibus::isGenericClientName("gtk3-im:qq"));
  EXPECT_EQ(ibus::normalizeClientName("gtk3-im:qq"), "qq");
  EXPECT_EQ(ibus::normalizeClientName("gtk-im:electron"), "electron");
  EXPECT_EQ(ibus::normalizeClientName("gtk4-im:gedit"), "gedit");
  EXPECT_EQ(ibus::normalizeClientName("gtk3-im:"), "");
  EXPECT_EQ(ibus::normalizeClientName("gtk3-im:(null)"), "");
  EXPECT_EQ(ibus::normalizeClientName("wechat"), "wechat");
}

TEST(IbusPortalTest, Utf8HelpersAndPreeditConversion) {
  const std::string mixed = "a你好😀b";  // 1 + 3 + 3 + 4 + 1 = 12 bytes, 5 code points
  EXPECT_EQ(ibus::utf8CodePointCount(mixed), 5u);
  EXPECT_EQ(ibus::utf8ByteOffsetForCodePoints(mixed, 0), 0u);
  EXPECT_EQ(ibus::utf8ByteOffsetForCodePoints(mixed, 1), 1u);
  EXPECT_EQ(ibus::utf8ByteOffsetForCodePoints(mixed, 3), 7u);
  EXPECT_EQ(ibus::utf8ByteOffsetForCodePoints(mixed, 4), 11u);
  EXPECT_EQ(ibus::utf8ByteOffsetForCodePoints(mixed, 5), 12u);
  EXPECT_EQ(ibus::utf8ByteOffsetForCodePoints(mixed, 99), 12u);
  EXPECT_EQ(ibus::utf8CodePointsInPrefix(mixed, 7), 3u);
  EXPECT_EQ(ibus::utf8CodePointsInPrefix(mixed, 11), 4u);

  Preedit p;
  p.segments.push_back({"日本", /*underline=*/true, /*highlight=*/true});
  p.segments.push_back({"ご", /*underline=*/true, /*highlight=*/false});
  p.cursor = 6;  // byte offset after "日本" (2 code points)

  const ibus::PreeditData data = ibus::buildPreeditData(p);
  EXPECT_TRUE(data.visible);
  EXPECT_EQ(data.text, "日本ご");
  EXPECT_EQ(data.cursorPos, 2u);
  ASSERT_EQ(data.attrs.size(), 4u);
  EXPECT_EQ(data.attrs[0], (ibus::PreeditAttr{ibus::kAttrTypeUnderline, ibus::kAttrUnderlineSingle, 0, 2}));
  EXPECT_EQ(data.attrs[1], (ibus::PreeditAttr{ibus::kAttrTypeForeground, 0xffffffu, 0, 2}));
  EXPECT_EQ(data.attrs[2], (ibus::PreeditAttr{ibus::kAttrTypeBackground, 0xc2506au, 0, 2}));
  EXPECT_EQ(data.attrs[3], (ibus::PreeditAttr{ibus::kAttrTypeUnderline, ibus::kAttrUnderlineSingle, 2, 3}));

  const ibus::PreeditData empty = ibus::buildPreeditData(Preedit{});
  EXPECT_FALSE(empty.visible);
  EXPECT_TRUE(empty.text.empty());
  EXPECT_EQ(empty.cursorPos, 0u);
}

TEST(IbusPortalTest, ExtractSurroundingContextCodePointOffsets) {
  // "a你好😀b": code points 0:'a', 1:'你', 2:'好', 3:'😀', 4:'b'
  const std::string mixed = "a你好😀b";
  const auto idle = ibus::extractSurroundingContext(mixed, 4, 4);
  EXPECT_EQ(idle.before, "a你好😀");
  EXPECT_EQ(idle.after, "b");
  EXPECT_FALSE(idle.selection);

  // Backward selection from cp 4 to cp 1 ("你好😀" selected).
  const auto sel = ibus::extractSurroundingContext(mixed, 1, 4);
  EXPECT_EQ(sel.before, "a");
  EXPECT_EQ(sel.after, "b");
  EXPECT_TRUE(sel.selection);
}

TEST(IbusPortalTest, TrustedScopeAndHybridSurroundingText) {
  namespace fs = std::filesystem;
  const fs::path tmp = fs::temp_directory_path() / ("sebtype-ibus-test-" + std::to_string(::getpid()));
  std::error_code ec;
  fs::remove_all(tmp, ec);
  fs::create_directories(tmp / "data", ec);
  fs::create_symlink(SEBTYPE_ZH_DICT, tmp / "data" / "zh.dict", ec);

  EXPECT_EQ(ibus::scopeFromAuthenticatedPid(4242), "ibus-pid:4242");
  EXPECT_TRUE(ibus::scopeFromAuthenticatedPid(0).empty());
  EXPECT_TRUE(ibus::scopeFromAuthenticatedPid(-1).empty());

  AppOptions opts;
  opts.headless = true;
  opts.configDir = (tmp / "cfg").string();
  opts.dataDir = (tmp / "data").string();
  opts.allowLegacyMigration = false;
  SebTypeApp app(nullptr, opts);
  IbusPortal portal(&app, nullptr, nullptr);

  // Trusted RecentContext scope comes strictly from the authenticated sender PID, never untrusted clientName.
  IbusContext wechat(&portal, 1, "/org/freedesktop/IBus/InputContext_1", ":1.10", "wechat", /*namedApp=*/true,
                     ibus::scopeFromAuthenticatedPid(1001));
  IbusContext spoofedWechat(&portal, 2, "/org/freedesktop/IBus/InputContext_2", ":1.11", "wechat", /*namedApp=*/true,
                            ibus::scopeFromAuthenticatedPid(2002));
  IbusContext unauthenticatedCtx(&portal, 3, "/org/freedesktop/IBus/InputContext_3", ":1.12", "wechat",
                                 /*namedApp=*/true, /*authScope=*/"");

  // Surrounding text must NOT cold-start a stopped engine.
  portal.focusContext(&wechat);
  app.selectLanguage(Lang::Chinese);
  app.core().stop(Lang::Chinese);
  ASSERT_EQ(app.core().running(Lang::Chinese), nullptr);
  EXPECT_EQ(app.core().activeScope(), "ibus-pid:1001");
  wechat.onSurroundingText("未启动时的上下文", 8, 8);
  EXPECT_EQ(app.core().running(Lang::Chinese), nullptr);
  EXPECT_EQ(wechat.contextPushCount(), 0u);

  // Once the engine is running, cached surrounding text is forwarded when FocusIn runs.
  ASSERT_NE(app.core().engine(Lang::Chinese), nullptr);
  portal.unfocusContext(&wechat);
  wechat.onSurroundingText("你好世界", 2, 2);
  EXPECT_EQ(wechat.contextPushCount(), 0u);  // not focused yet
  portal.focusContext(&wechat);
  EXPECT_EQ(app.core().activeScope(), "ibus-pid:1001");
  EXPECT_EQ(wechat.contextPushCount(), 1u);

  // Duplicate surrounding text while idle is deduplicated.
  wechat.onSurroundingText("你好世界", 2, 2);
  EXPECT_EQ(wechat.contextPushCount(), 1u);

  // Changed surrounding text forwards once.
  wechat.onSurroundingText("你好世界！", 5, 5);
  EXPECT_EQ(wechat.contextPushCount(), 2u);

  // Password content type blocks surrounding text forwarding and clears scope.
  wechat.onContentType(ibus::kPurposePassword, 0);
  EXPECT_EQ(app.core().field(), Field::Password);
  EXPECT_TRUE(app.core().activeScope().empty());
  wechat.onSurroundingText("my-password", 11, 11);
  EXPECT_EQ(wechat.contextPushCount(), 2u);

  // Focus out clears scope and stale surrounding text snapshot.
  portal.unfocusContext(&wechat);
  EXPECT_TRUE(app.core().activeScope().empty());

  // Refocusing without a new surrounding_text event must NOT forward stale pre-blur text.
  wechat.onContentType(0, 0);
  portal.focusContext(&wechat);
  wechat.onSurroundingText("聚焦前文本", 5, 5);
  const uint64_t pushesBeforeBlur = wechat.contextPushCount();
  EXPECT_EQ(pushesBeforeBlur, 3u);
  portal.unfocusContext(&wechat);
  portal.focusContext(&wechat);
  EXPECT_EQ(wechat.contextPushCount(), pushesBeforeBlur);
  portal.unfocusContext(&wechat);

  // Another process claiming clientName="wechat" gets its own PID scope, never PID 1001's.
  portal.focusContext(&spoofedWechat);
  EXPECT_EQ(app.core().activeScope(), "ibus-pid:2002");

  // Unauthenticated client (PID lookup failed) receives no scope even with a valid clientName.
  portal.focusContext(&unauthenticatedCtx);
  EXPECT_TRUE(app.core().activeScope().empty());
  portal.unfocusContext(&unauthenticatedCtx);

  fs::remove_all(tmp, ec);
}

}  // namespace
}  // namespace sebtype::daemon
