// Unit tests for SebType's Apache-2.0 XIM wire helpers and protocol state machine.
// Apache-2.0, SebType.
#include "xim_server.h"

#include <gtest/gtest.h>
#include <unistd.h>
#include <xkbcommon/xkbcommon-keysyms.h>

#include <filesystem>
#include <functional>
#include <string>
#include <unordered_map>
#include <vector>

namespace sebtype::daemon {
namespace {

namespace fs = std::filesystem;

class ScopedTempDir {
 public:
  ScopedTempDir() {
    path_ = fs::temp_directory_path() / ("sebtype-xim-test-" + std::to_string(::getpid()));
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

struct SentPacket {
  uint32_t clientId = 0;
  std::vector<uint8_t> bytes;

  uint8_t opcode() const { return bytes.empty() ? 0 : bytes[0]; }
  uint16_t lengthUnits(xim::ByteOrder order) const {
    if (bytes.size() < 4) return 0;
    return (order == xim::ByteOrder::Big)
               ? static_cast<uint16_t>((bytes[2] << 8) | bytes[3])
               : static_cast<uint16_t>(bytes[2] | (bytes[3] << 8));
  }
  xim::WireReader payload(xim::ByteOrder order) const {
    if (bytes.size() <= 4) return xim::WireReader({}, order);
    return xim::WireReader(std::span<const uint8_t>(bytes.data() + 4, bytes.size() - 4), order);
  }
};

class MockXimSink final : public XimTransportSink {
 public:
  void sendPacket(uint32_t clientId, const std::vector<uint8_t> &packet) override {
    sent.push_back({clientId, packet});
  }
  void closeClient(uint32_t clientId) override { closedClients.push_back(clientId); }
  std::string resolveClientApp(uint32_t clientWindow, uint32_t focusWindow) override {
    ++resolveClientAppCalls;
    if (auto it = appByWindow.find(clientWindow); it != appByWindow.end()) return it->second;
    if (auto it = appByWindow.find(focusWindow); it != appByWindow.end()) return it->second;
    return {};
  }
  ui::CaretRect resolveCaretRect(uint32_t targetWindow, bool hasSpot, int16_t spotX, int16_t spotY,
                                 bool forNotice) override {
    if (!hasSpot && forNotice) return ui::CaretRect{0, 0, 0, 0, false};
    if (targetWindow == 0) return ui::CaretRect{0, 0, 0, 0, false};
    const int32_t baseX = static_cast<int32_t>(targetWindow & 0xffu) * 10;
    const int32_t baseY = 100;
    return ui::CaretRect{baseX + (hasSpot ? spotX : 0), baseY + (hasSpot ? spotY : 0), 0, 0, true};
  }
  uint32_t translateKeycode(uint8_t keycode, uint16_t state) override {
    auto it = keymap.find(keycode);
    if (it == keymap.end()) return 0;
    uint32_t sym = it->second;
    if ((state & 0x0001u) && sym >= 'a' && sym <= 'z') {
      sym = sym - 'a' + 'A';
    }
    return sym;
  }
  void onPopupUpdate(const PanelUpdate &update, const ui::CaretRect &caret) override {
    popupUpdates.push_back({update, caret});
    if (onPopupUpdateHook) onPopupUpdateHook();
  }
  void onPopupReposition(const ui::CaretRect &caret) override { repositions.push_back(caret); }
  void onPopupHide() override { ++popupHides; }
  void onPopupHideNotice() override { ++popupHideNotices; }

  void seedDefaultKeymap() {
    for (uint8_t i = 0; i < 26; ++i) {
      keymap[static_cast<uint8_t>(10 + i)] = static_cast<uint32_t>('a' + i);
    }
    keymap[65] = XKB_KEY_space;
    keymap[36] = XKB_KEY_Return;
    keymap[50] = XKB_KEY_Shift_L;
    keymap[22] = XKB_KEY_BackSpace;
  }

  uint8_t codeForChar(char c) const {
    if (c >= 'a' && c <= 'z') return static_cast<uint8_t>(10 + (c - 'a'));
    if (c == ' ') return 65;
    if (c == '\n') return 36;
    return 0;
  }

  std::vector<SentPacket> sent;
  std::vector<uint32_t> closedClients;
  std::unordered_map<uint32_t, std::string> appByWindow;
  std::unordered_map<uint8_t, uint32_t> keymap;
  std::vector<std::pair<PanelUpdate, ui::CaretRect>> popupUpdates;
  std::vector<ui::CaretRect> repositions;
  int popupHides = 0;
  int popupHideNotices = 0;
  int resolveClientAppCalls = 0;
  std::function<void()> onPopupUpdateHook;
};

// Packet builders for tests (parametrized by byte order).
std::vector<uint8_t> makeConnect(xim::ByteOrder order) {
  xim::WireWriter w(order);
  w.writeU8(static_cast<uint8_t>(order));
  w.writeU8(0);
  w.writeU16(1);
  w.writeU16(0);
  w.writeU16(0);
  return w.finishPacket(xim::kOpConnect);
}

std::vector<uint8_t> makeOpen(xim::ByteOrder order, std::string_view locale) {
  xim::WireWriter w(order);
  w.writeU8(static_cast<uint8_t>(locale.size()));
  w.writeString(locale);
  w.padTo4();
  return w.finishPacket(xim::kOpOpen);
}

std::vector<uint8_t> makeEncodingNeg(xim::ByteOrder order, uint16_t imid,
                                     const std::vector<std::string> &encodings) {
  xim::WireWriter names(order);
  for (const auto &e : encodings) {
    names.writeU8(static_cast<uint8_t>(e.size()));
    names.writeString(e);
  }
  xim::WireWriter w(order);
  w.writeU16(imid);
  w.writeU16(static_cast<uint16_t>(names.size()));
  w.writeBytes(names.bytes());
  w.padTo4();
  w.writeU16(0);
  w.writeU16(0);
  return w.finishPacket(xim::kOpEncodingNegotiation);
}

std::vector<uint8_t> makeGetImValues(xim::ByteOrder order, uint16_t imid, const std::vector<uint16_t> &ids) {
  xim::WireWriter w(order);
  w.writeU16(imid);
  w.writeU16(static_cast<uint16_t>(ids.size() * 2u));
  for (uint16_t id : ids) w.writeU16(id);
  w.padTo4();
  return w.finishPacket(xim::kOpGetImValues);
}

void writeTestAttr(xim::WireWriter &w, uint16_t id, std::span<const uint8_t> val) {
  w.writeU16(id);
  w.writeU16(static_cast<uint16_t>(val.size()));
  w.writeBytes(val);
  w.padTo4();
}

std::vector<uint8_t> makeCreateIc(xim::ByteOrder order, uint16_t imid, uint32_t clientWin, uint32_t focusWin,
                                  bool withSpot, int16_t spotX, int16_t spotY) {
  xim::WireWriter attrs(order);
  {
    xim::WireWriter v(order);
    v.writeU32(xim::kStylePreeditPosition | xim::kStyleStatusNothing);
    writeTestAttr(attrs, xim::kIcAttrInputStyle, v.bytes());
  }
  if (clientWin != 0) {
    xim::WireWriter v(order);
    v.writeU32(clientWin);
    writeTestAttr(attrs, xim::kIcAttrClientWindow, v.bytes());
  }
  if (focusWin != 0) {
    xim::WireWriter v(order);
    v.writeU32(focusWin);
    writeTestAttr(attrs, xim::kIcAttrFocusWindow, v.bytes());
  }
  if (withSpot) {
    xim::WireWriter nested(order);
    xim::WireWriter sp(order);
    sp.writeI16(spotX);
    sp.writeI16(spotY);
    writeTestAttr(nested, xim::kIcAttrSpotLocation, sp.bytes());
    writeTestAttr(attrs, xim::kIcAttrPreeditAttributes, nested.bytes());
  }
  xim::WireWriter w(order);
  w.writeU16(imid);
  w.writeU16(static_cast<uint16_t>(attrs.size()));
  w.writeBytes(attrs.bytes());
  return w.finishPacket(xim::kOpCreateIc);
}

std::vector<uint8_t> makeSetSpot(xim::ByteOrder order, uint16_t imid, uint16_t icid, int16_t spotX, int16_t spotY) {
  xim::WireWriter nested(order);
  xim::WireWriter sp(order);
  sp.writeI16(spotX);
  sp.writeI16(spotY);
  writeTestAttr(nested, xim::kIcAttrSpotLocation, sp.bytes());

  xim::WireWriter attrs(order);
  writeTestAttr(attrs, xim::kIcAttrPreeditAttributes, nested.bytes());

  xim::WireWriter w(order);
  w.writeU16(imid);
  w.writeU16(icid);
  w.writeU16(static_cast<uint16_t>(attrs.size()));
  w.writeU16(0);
  w.writeBytes(attrs.bytes());
  return w.finishPacket(xim::kOpSetIcValues);
}

std::vector<uint8_t> makeForwardKey(xim::ByteOrder order, uint16_t imid, uint16_t icid, uint8_t keycode,
                                    uint16_t state, bool release, uint16_t flag = xim::kForwardFlagSynchronous,
                                    uint16_t serial = 1) {
  xim::X11KeyEventData ev{};
  ev.responseType = release ? xim::kX11KeyRelease : xim::kX11KeyPress;
  ev.detail = keycode;
  ev.sequence = serial;
  ev.state = state;
  const auto wireEv = xim::serializeX11KeyEvent(ev, order);

  xim::WireWriter w(order);
  w.writeU16(imid);
  w.writeU16(icid);
  w.writeU16(flag);
  w.writeU16(serial);
  w.writeBytes(wireEv);
  return w.finishPacket(xim::kOpForwardEvent);
}

std::vector<uint8_t> makeSimpleIcPacket(xim::ByteOrder order, uint8_t op, uint16_t imid, uint16_t icid) {
  xim::WireWriter w(order);
  w.writeU16(imid);
  w.writeU16(icid);
  return w.finishPacket(op);
}

// --- Pure helper tests ---

TEST(XimWireTest, LittleAndBigEndianRoundTrip) {
  for (xim::ByteOrder order : {xim::ByteOrder::Little, xim::ByteOrder::Big}) {
    xim::WireWriter w(order);
    w.writeU8(0xab);
    w.writeU8(0xcd);
    w.writeU16(0x1234);
    w.writeI16(-42);
    w.writeU32(0xdeadbeefu);
    w.writeU8(5);
    w.writeString("hello");
    const auto pkt = w.finishPacket(xim::kOpOpenReply, 0);

    ASSERT_EQ(pkt.size() % 4u, 0u);
    ASSERT_GE(pkt.size(), 4u);
    EXPECT_EQ(pkt[0], xim::kOpOpenReply);
    EXPECT_EQ(pkt[1], 0u);

    xim::WireReader r(std::span<const uint8_t>(pkt.data() + 4, pkt.size() - 4), order);
    uint8_t b0 = 0, b1 = 0;
    uint16_t u16 = 0;
    int16_t i16 = 0;
    uint32_t u32 = 0;
    std::string s;
    ASSERT_TRUE(r.readU8(b0));
    ASSERT_TRUE(r.readU8(b1));
    ASSERT_TRUE(r.readU16(u16));
    ASSERT_TRUE(r.readI16(i16));
    ASSERT_TRUE(r.readU32(u32));
    ASSERT_TRUE(r.readStr8(s));
    EXPECT_EQ(b0, 0xab);
    EXPECT_EQ(b1, 0xcd);
    EXPECT_EQ(u16, 0x1234u);
    EXPECT_EQ(i16, -42);
    EXPECT_EQ(u32, 0xdeadbeefu);
    EXPECT_EQ(s, "hello");
  }

  // X11KeyEventData round-trip in both endiannesses.
  xim::X11KeyEventData ev{};
  ev.responseType = xim::kX11KeyPress;
  ev.detail = 38;
  ev.sequence = 0x1234;
  ev.time = 0x01020304;
  ev.root = 0x00000100;
  ev.event = 0x00400001;
  ev.rootX = -120;
  ev.rootY = 480;
  ev.eventX = 12;
  ev.eventY = 34;
  ev.state = 0x0141;
  ev.sameScreen = 1;

  for (xim::ByteOrder order : {xim::ByteOrder::Little, xim::ByteOrder::Big}) {
    const auto bytes = xim::serializeX11KeyEvent(ev, order);
    xim::X11KeyEventData decoded{};
    ASSERT_TRUE(xim::parseX11KeyEvent(bytes, order, decoded));
    EXPECT_EQ(decoded, ev);
  }
}

TEST(XimWireTest, CompoundTextUtf8Encoding) {
  EXPECT_EQ(xim::encodeCompoundTextUtf8(""), "");
  EXPECT_EQ(xim::encodeCompoundTextUtf8("hello world\t\n"), "hello world\t\n");
  EXPECT_EQ(xim::encodeCompoundTextUtf8("你好"), std::string("\x1b%G你好\x1b%@", 3 + 6 + 3));
  EXPECT_EQ(xim::encodeCompoundTextUtf8("日本語"), std::string("\x1b%G日本語\x1b%@", 3 + 9 + 3));
  EXPECT_EQ(xim::encodeCompoundTextUtf8("hi世界"), std::string("\x1b%Ghi世界\x1b%@", 3 + 8 + 3));
  EXPECT_EQ(xim::encodeText("你好", xim::TextEncoding::Utf8String), "你好");
  EXPECT_EQ(xim::encodeText("你好", xim::TextEncoding::CompoundText), std::string("\x1b%G你好\x1b%@", 12));
}

TEST(XimWireTest, WmClassAndXkbRulesAndLocalesAndButtonMask) {
  EXPECT_EQ(xim::parseWmClass(std::string_view("navigator\0Firefox\0", 18)), "Firefox");
  EXPECT_EQ(xim::parseWmClass(std::string_view("\0Steam\0", 7)), "Steam");
  EXPECT_EQ(xim::parseWmClass("xterm"), "xterm");
  EXPECT_EQ(xim::parseWmClass(""), "");

  const auto rules = xim::parseXkbRulesNames(std::string_view("evdev\0pc105\0us\0intl\0ctrl:nocaps\0", 32));
  EXPECT_EQ(rules.rules, "evdev");
  EXPECT_EQ(rules.model, "pc105");
  EXPECT_EQ(rules.layout, "us");
  EXPECT_EQ(rules.variant, "intl");
  EXPECT_EQ(rules.options, "ctrl:nocaps");

  const std::string locs = xim::buildLocalesReply("el_GR.UTF-8");
  EXPECT_TRUE(locs.starts_with("@locale="));
  for (const char *expected :
       {"C", "POSIX", "en", "en_US", "zh", "zh_CN", "zh_TW", "ja", "ja_JP", "ko_KR", "fr_FR", "de_DE", "es_ES",
        "pt_BR", "ru_RU", "uk_UA", "cs_CZ", "el_GR", "el"}) {
    EXPECT_NE(locs.find(expected), std::string::npos) << "missing locale " << expected;
  }

  // Core X11 keyboard mapping helper: unshifted, shifted, CapsLock, group 1, NumLock keypad.
  // Keycodes 10..11 with 4 syms per keycode:
  //   kc 10: group 0 = ('a', 'A'), group 1 = ('q', 'Q') (simulating non-US layout)
  //   kc 11: group 0 = (KP_End, KP_1), group 1 = (0, 0)
  const std::vector<uint32_t> table = {
      'a', 'A', 'q', 'Q',
      XKB_KEY_KP_End, XKB_KEY_KP_1, 0, 0,
  };
  EXPECT_EQ(xim::lookupCoreKeysym(table, 10, 11, 4, 10, 0x0000), static_cast<uint32_t>('a'));
  EXPECT_EQ(xim::lookupCoreKeysym(table, 10, 11, 4, 10, 0x0001), static_cast<uint32_t>('A'));  // Shift
  EXPECT_EQ(xim::lookupCoreKeysym(table, 10, 11, 4, 10, 0x0002), static_cast<uint32_t>('A'));  // Lock
  EXPECT_EQ(xim::lookupCoreKeysym(table, 10, 11, 4, 10, 1u << 13), static_cast<uint32_t>('q'));  // Group 1
  EXPECT_EQ(xim::lookupCoreKeysym(table, 10, 11, 4, 10, (1u << 13) | 0x0001), static_cast<uint32_t>('Q'));
  EXPECT_EQ(xim::lookupCoreKeysym(table, 10, 11, 4, 11, 0x0000), static_cast<uint32_t>(XKB_KEY_KP_End));
  EXPECT_EQ(xim::lookupCoreKeysym(table, 10, 11, 4, 11, 0x0010), static_cast<uint32_t>(XKB_KEY_KP_1));  // NumLock
  EXPECT_EQ(xim::lookupCoreKeysym(table, 10, 11, 4, 11, 0x0011), static_cast<uint32_t>(XKB_KEY_KP_End));  // NumLock+Shift
  EXPECT_EQ(xim::lookupCoreKeysym(table, 10, 11, 4, 99, 0x0000), 0u);

  EXPECT_EQ(xim::keyModsFromX11State(0x0001u), mod::Shift);
  EXPECT_EQ(xim::keyModsFromX11State(0x0002u), mod::Lock);
  EXPECT_EQ(xim::keyModsFromX11State(0x0004u), mod::Ctrl);
  EXPECT_EQ(xim::keyModsFromX11State(0x0008u), mod::Alt);
  EXPECT_EQ(xim::keyModsFromX11State(0x0040u), mod::Super);
  for (uint16_t btn : {uint16_t{0x0100}, uint16_t{0x0200}, uint16_t{0x0400}, uint16_t{0x0800}, uint16_t{0x1000}}) {
    EXPECT_EQ(xim::keyModsFromX11State(btn), mod::NoTap);
  }
  EXPECT_EQ(xim::keyModsFromX11State(0x0101u), mod::Shift | mod::NoTap);
}

// --- Protocol state machine tests ---

TEST(XimProtocolTest, FullHandshakeAndTypingBothEndiannesses) {
  for (xim::ByteOrder order : {xim::ByteOrder::Little, xim::ByteOrder::Big}) {
    ScopedTempDir tmp;
    SebTypeApp app(nullptr, testAppOpts(tmp.path()));
    MockXimSink sink;
    sink.seedDefaultKeymap();
    sink.appByWindow[0x1001] = "TestApp";

    XimProtocol proto(&app, &sink);
    const uint32_t cid = 1;
    proto.addClient(cid);

    // 1. XIM_CONNECT
    proto.handlePacket(cid, makeConnect(order));
    ASSERT_EQ(sink.sent.size(), 1u);
    EXPECT_EQ(sink.sent.back().opcode(), xim::kOpConnectReply);
    {
      auto r = sink.sent.back().payload(order);
      uint16_t maj = 0, min = 0;
      ASSERT_TRUE(r.readU16(maj) && r.readU16(min));
      EXPECT_EQ(maj, 1u);
      EXPECT_EQ(min, 0u);
    }

    // 2. XIM_OPEN
    sink.sent.clear();
    proto.handlePacket(cid, makeOpen(order, "en_US.UTF-8"));
    ASSERT_EQ(sink.sent.size(), 1u);
    EXPECT_EQ(sink.sent.back().opcode(), xim::kOpOpenReply);
    uint16_t imid = 0;
    {
      auto r = sink.sent.back().payload(order);
      uint16_t imLen = 0, icLen = 0, unused = 0;
      ASSERT_TRUE(r.readU16(imid) && r.readU16(imLen));
      EXPECT_NE(imid, 0u);
      EXPECT_GT(imLen, 0u);
      ASSERT_TRUE(r.skip(imLen));
      ASSERT_TRUE(r.readU16(icLen) && r.readU16(unused));
      EXPECT_GT(icLen, 0u);
    }

    // 3. XIM_QUERY_EXTENSION
    sink.sent.clear();
    {
      xim::WireWriter w(order);
      w.writeU16(imid);
      w.writeU16(0);
      proto.handlePacket(cid, w.finishPacket(xim::kOpQueryExtension));
    }
    ASSERT_EQ(sink.sent.size(), 1u);
    EXPECT_EQ(sink.sent.back().opcode(), xim::kOpQueryExtensionReply);

    // 4. XIM_ENCODING_NEGOTIATION -> selects COMPOUND_TEXT when only COMPOUND_TEXT is offered
    sink.sent.clear();
    proto.handlePacket(cid, makeEncodingNeg(order, imid, {"COMPOUND_TEXT"}));
    ASSERT_EQ(sink.sent.size(), 1u);
    EXPECT_EQ(sink.sent.back().opcode(), xim::kOpEncodingNegotiationReply);
    {
      auto r = sink.sent.back().payload(order);
      uint16_t rIm = 0, cat = 0;
      int16_t idx = -1;
      ASSERT_TRUE(r.readU16(rIm) && r.readU16(cat) && r.readI16(idx));
      EXPECT_EQ(rIm, imid);
      EXPECT_EQ(cat, 0u);
      EXPECT_EQ(idx, 0);
    }

    // 5. XIM_GET_IM_VALUES -> XNQueryInputStyle
    sink.sent.clear();
    proto.handlePacket(cid, makeGetImValues(order, imid, {xim::kImAttrQueryInputStyle}));
    ASSERT_EQ(sink.sent.size(), 1u);
    EXPECT_EQ(sink.sent.back().opcode(), xim::kOpGetImValuesReply);
    {
      auto r = sink.sent.back().payload(order);
      uint16_t rIm = 0, attrsLen = 0, attrId = 0, valLen = 0, stylesCount = 0, unused = 0;
      ASSERT_TRUE(r.readU16(rIm) && r.readU16(attrsLen));
      ASSERT_TRUE(r.readU16(attrId) && r.readU16(valLen));
      EXPECT_EQ(attrId, xim::kImAttrQueryInputStyle);
      ASSERT_TRUE(r.readU16(stylesCount) && r.readU16(unused));
      EXPECT_GE(stylesCount, 3u);
      EXPECT_EQ(valLen, 4u + stylesCount * 4u);
      uint32_t firstStyle = 0;
      ASSERT_TRUE(r.readU32(firstStyle));
      EXPECT_EQ(firstStyle, xim::kStylePreeditPosition | xim::kStyleStatusNothing);
    }

    // 6. XIM_CREATE_IC -> XIM_CREATE_IC_REPLY + XIM_SET_EVENT_MASK
    sink.sent.clear();
    proto.handlePacket(cid, makeCreateIc(order, imid, 0x1001, 0x1001, true, 40, 80));
    ASSERT_EQ(sink.sent.size(), 2u);
    EXPECT_EQ(sink.sent[0].opcode(), xim::kOpCreateIcReply);
    EXPECT_EQ(sink.sent[1].opcode(), xim::kOpSetEventMask);
    uint16_t icid = 0;
    {
      auto r = sink.sent[0].payload(order);
      uint16_t rIm = 0;
      ASSERT_TRUE(r.readU16(rIm) && r.readU16(icid));
      EXPECT_EQ(rIm, imid);
      EXPECT_NE(icid, 0u);
    }
    {
      auto r = sink.sent[1].payload(order);
      uint16_t rIm = 0, rIc = 0;
      uint32_t fwd = 0, sync = 0;
      ASSERT_TRUE(r.readU16(rIm) && r.readU16(rIc) && r.readU32(fwd) && r.readU32(sync));
      EXPECT_EQ(fwd, xim::kX11KeyPressMask | xim::kX11KeyReleaseMask);
      EXPECT_EQ(sync, xim::kX11KeyPressMask | xim::kX11KeyReleaseMask);
    }

    // 7. XIM_GET_IC_VALUES -> XNFilterEvents + nested XNSpotLocation
    sink.sent.clear();
    {
      xim::WireWriter w(order);
      w.writeU16(imid);
      w.writeU16(icid);
      w.writeU16(8);  // 4 CARD16 ids: FilterEvents, PreeditAttributes, SpotLocation, Separator
      w.writeU16(xim::kIcAttrFilterEvents);
      w.writeU16(xim::kIcAttrPreeditAttributes);
      w.writeU16(xim::kIcAttrSpotLocation);
      w.writeU16(xim::kIcAttrSeparatorOfNestedList);
      proto.handlePacket(cid, w.finishPacket(xim::kOpGetIcValues));
    }
    ASSERT_EQ(sink.sent.size(), 1u);
    EXPECT_EQ(sink.sent[0].opcode(), xim::kOpGetIcValuesReply);
    {
      auto r = sink.sent[0].payload(order);
      uint16_t rIm = 0, rIc = 0, attrsLen = 0, unused = 0;
      ASSERT_TRUE(r.readU16(rIm) && r.readU16(rIc) && r.readU16(attrsLen) && r.readU16(unused));
      uint16_t aId = 0, aLen = 0;
      uint32_t mask = 0;
      ASSERT_TRUE(r.readU16(aId) && r.readU16(aLen) && r.readU32(mask));
      EXPECT_EQ(aId, xim::kIcAttrFilterEvents);
      EXPECT_EQ(mask, xim::kX11KeyPressMask | xim::kX11KeyReleaseMask);
    }

    // 8. Focus IC and verify WM_CLASS app focus + XNSpotLocation reposition
    proto.handlePacket(cid, makeSimpleIcPacket(order, xim::kOpSetIcFocus, imid, icid));
    EXPECT_EQ(app.activeAppId(), "TestApp");

    sink.repositions.clear();
    sink.sent.clear();
    proto.handlePacket(cid, makeSetSpot(order, imid, icid, 123, 245));
    ASSERT_EQ(sink.sent.size(), 1u);
    EXPECT_EQ(sink.sent[0].opcode(), xim::kOpSetIcValuesReply);
    ASSERT_EQ(sink.repositions.size(), 1u);
    EXPECT_TRUE(sink.repositions[0].valid);
    EXPECT_EQ(sink.repositions[0].x, 10 + 123);
    EXPECT_EQ(sink.repositions[0].y, 100 + 245);

    // 9. Switch to Chinese and type "nihao " -> verify XIM_COMMIT (COMPOUND_TEXT) + XIM_SYNC_REPLY
    app.selectLanguage(Lang::Chinese);
    sink.sent.clear();
    std::string committed;
    for (char c : std::string("nihao ")) {
      const uint8_t kc = sink.codeForChar(c);
      sink.sent.clear();
      proto.handlePacket(cid, makeForwardKey(order, imid, icid, kc, 0, /*release=*/false));
      ASSERT_FALSE(sink.sent.empty());
      EXPECT_EQ(sink.sent.back().opcode(), xim::kOpSyncReply);
      for (const auto &p : sink.sent) {
        EXPECT_NE(p.opcode(), xim::kOpForwardEvent) << "Consumed Pinyin key must not be forwarded back";
        if (p.opcode() == xim::kOpCommit) {
          auto r = p.payload(order);
          uint16_t cIm = 0, cIc = 0, flag = 0, len = 0;
          std::span<const uint8_t> bytes;
          ASSERT_TRUE(r.readU16(cIm) && r.readU16(cIc) && r.readU16(flag) && r.readU16(len));
          EXPECT_EQ(flag, xim::kCommitFlagLookupChars);
          ASSERT_TRUE(r.readBytes(len, bytes));
          committed.assign(reinterpret_cast<const char *>(bytes.data()), bytes.size());
        }
      }
      // Key release for swallowed key must also be swallowed with XIM_SYNC_REPLY.
      sink.sent.clear();
      proto.handlePacket(cid, makeForwardKey(order, imid, icid, kc, 0, /*release=*/true));
      ASSERT_EQ(sink.sent.size(), 1u);
      EXPECT_EQ(sink.sent[0].opcode(), xim::kOpSyncReply);
    }
    EXPECT_EQ(committed, xim::encodeCompoundTextUtf8("你好"));

    // 10. Clean teardown: DESTROY_IC, CLOSE, DISCONNECT
    sink.sent.clear();
    proto.handlePacket(cid, makeSimpleIcPacket(order, xim::kOpDestroyIc, imid, icid));
    ASSERT_EQ(sink.sent.size(), 1u);
    EXPECT_EQ(sink.sent[0].opcode(), xim::kOpDestroyIcReply);
    EXPECT_EQ(proto.icCount(), 0u);

    sink.sent.clear();
    proto.handlePacket(cid, makeSimpleIcPacket(order, xim::kOpClose, imid, 0));
    ASSERT_EQ(sink.sent.size(), 1u);
    EXPECT_EQ(sink.sent[0].opcode(), xim::kOpCloseReply);
    EXPECT_EQ(proto.imCount(), 0u);

    sink.sent.clear();
    {
      xim::WireWriter w(order);
      proto.handlePacket(cid, w.finishPacket(xim::kOpDisconnect));
    }
    ASSERT_EQ(sink.sent.size(), 1u);
    EXPECT_EQ(sink.sent[0].opcode(), xim::kOpDisconnectReply);
    ASSERT_EQ(sink.closedClients.size(), 1u);
    EXPECT_EQ(sink.closedClients[0], cid);
    EXPECT_EQ(proto.clientCount(), 0u);
  }
}

TEST(XimProtocolTest, SyncReplyRaiiGuardInvariantEveryBranch) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockXimSink sink;
  sink.seedDefaultKeymap();
  XimProtocol proto(&app, &sink);

  const auto order = xim::ByteOrder::Little;
  const uint32_t cid = 7;
  proto.addClient(cid);
  proto.handlePacket(cid, makeConnect(order));
  proto.handlePacket(cid, makeOpen(order, "en_US"));
  uint16_t imid = 1;
  proto.handlePacket(cid, makeCreateIc(order, imid, 0x2001, 0x2001, true, 10, 20));
  uint16_t icid = 1;

  // Branch 1: Unconsumed key in English -> XIM_FORWARD_EVENT(flag=0) + XIM_SYNC_REPLY.
  sink.sent.clear();
  proto.handlePacket(cid, makeForwardKey(order, imid, icid, sink.codeForChar('a'), 0, false));
  ASSERT_EQ(sink.sent.size(), 2u);
  EXPECT_EQ(sink.sent[0].opcode(), xim::kOpForwardEvent);
  EXPECT_EQ(sink.sent[1].opcode(), xim::kOpSyncReply);
  {
    auto r = sink.sent[0].payload(order);
    uint16_t fIm = 0, fIc = 0, fFlag = 0xffff;
    ASSERT_TRUE(r.readU16(fIm) && r.readU16(fIc) && r.readU16(fFlag));
    EXPECT_EQ(fFlag, 0u);
  }

  // Branch 2: Swallowed key in Chinese -> XIM_SYNC_REPLY only.
  app.selectLanguage(Lang::Chinese);
  sink.sent.clear();
  proto.handlePacket(cid, makeForwardKey(order, imid, icid, sink.codeForChar('n'), 0, false));
  ASSERT_EQ(sink.sent.size(), 1u);
  EXPECT_EQ(sink.sent[0].opcode(), xim::kOpSyncReply);

  // Branch 3: Non-key X11 event (MotionNotify = 6) -> forwarded back + XIM_SYNC_REPLY.
  sink.sent.clear();
  {
    xim::X11KeyEventData motion{};
    motion.responseType = 6;  // MotionNotify
    const auto wire = xim::serializeX11KeyEvent(motion, order);
    xim::WireWriter w(order);
    w.writeU16(imid);
    w.writeU16(icid);
    w.writeU16(xim::kForwardFlagSynchronous);
    w.writeU16(9);
    w.writeBytes(wire);
    proto.handlePacket(cid, w.finishPacket(xim::kOpForwardEvent));
  }
  ASSERT_EQ(sink.sent.size(), 2u);
  EXPECT_EQ(sink.sent[0].opcode(), xim::kOpForwardEvent);
  EXPECT_EQ(sink.sent[1].opcode(), xim::kOpSyncReply);

  // Branch 4: Unknown / destroyed IC -> XIM_ERROR + XIM_SYNC_REPLY.
  sink.sent.clear();
  proto.handlePacket(cid, makeForwardKey(order, imid, /*icid=*/999, sink.codeForChar('a'), 0, false));
  ASSERT_EQ(sink.sent.size(), 2u);
  EXPECT_EQ(sink.sent[0].opcode(), xim::kOpError);
  EXPECT_EQ(sink.sent[1].opcode(), xim::kOpSyncReply);

  // Branch 5: Truncated XIM_FORWARD_EVENT (header with imid/icid/flag/serial, missing xEvent) -> XIM_ERROR + XIM_SYNC_REPLY.
  sink.sent.clear();
  {
    xim::WireWriter w(order);
    w.writeU16(imid);
    w.writeU16(icid);
    w.writeU16(xim::kForwardFlagSynchronous);
    w.writeU16(12);
    proto.handlePacket(cid, w.finishPacket(xim::kOpForwardEvent));
  }
  ASSERT_EQ(sink.sent.size(), 2u);
  EXPECT_EQ(sink.sent[0].opcode(), xim::kOpError);
  EXPECT_EQ(sink.sent[1].opcode(), xim::kOpSyncReply);

  // Branch 5b: Wire-level truncated XIM_FORWARD_EVENT (header lengthUnits > packet size,
  // but imid/icid/flag with sync bit are present) -> XIM_ERROR + XIM_SYNC_REPLY.
  sink.sent.clear();
  {
    // Header claims lengthUnits = 10 (40 bytes payload), but only 6 payload bytes arrive.
    std::vector<uint8_t> truncPkt = {
        xim::kOpForwardEvent, 0,
        10, 0,                             // lengthUnits = 10 (little-endian)
        static_cast<uint8_t>(imid), 0,     // imid
        static_cast<uint8_t>(icid), 0,     // icid
        xim::kForwardFlagSynchronous, 0,   // flag = synchronous
    };
    proto.handlePacket(cid, truncPkt);
  }
  ASSERT_EQ(sink.sent.size(), 2u);
  EXPECT_EQ(sink.sent[0].opcode(), xim::kOpError);
  EXPECT_EQ(sink.sent[1].opcode(), xim::kOpSyncReply);

  // Branch 6: IC destroyed re-entrantly MID-EVENT -> STILL guarantees XIM_SYNC_REPLY!
  sink.sent.clear();
  bool destroyedMidEvent = false;
  sink.onPopupUpdateHook = [&] {
    if (!destroyedMidEvent) {
      destroyedMidEvent = true;
      proto.handlePacket(cid, makeSimpleIcPacket(order, xim::kOpDestroyIc, imid, icid));
    }
  };
  proto.handlePacket(cid, makeForwardKey(order, imid, icid, sink.codeForChar('i'), 0, false));
  sink.onPopupUpdateHook = nullptr;
  EXPECT_TRUE(destroyedMidEvent);
  EXPECT_EQ(proto.icCount(), 0u);
  ASSERT_FALSE(sink.sent.empty());
  EXPECT_EQ(sink.sent.back().opcode(), xim::kOpSyncReply);

  // Branch 7: Asynchronous XIM_FORWARD_EVENT (flag = 0) -> no spurious XIM_SYNC_REPLY.
  proto.handlePacket(cid, makeCreateIc(order, imid, 0x2002, 0x2002, false, 0, 0));
  const uint16_t icid2 = 2;
  app.selectLanguage(Lang::English);
  sink.sent.clear();
  proto.handlePacket(cid, makeForwardKey(order, imid, icid2, sink.codeForChar('x'), 0, false, /*flag=*/0));
  ASSERT_EQ(sink.sent.size(), 1u);
  EXPECT_EQ(sink.sent[0].opcode(), xim::kOpForwardEvent);
}

TEST(XimProtocolTest, ShiftTapBalancedForwardAndButtonMaskDisarmsTap) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockXimSink sink;
  sink.seedDefaultKeymap();
  XimProtocol proto(&app, &sink);

  const auto order = xim::ByteOrder::Little;
  const uint32_t cid = 1;
  proto.addClient(cid);
  proto.handlePacket(cid, makeConnect(order));
  proto.handlePacket(cid, makeOpen(order, "en_US"));
  proto.handlePacket(cid, makeCreateIc(order, 1, 0x3001, 0x3001, true, 10, 10));
  proto.handlePacket(cid, makeSimpleIcPacket(order, xim::kOpSetIcFocus, 1, 1));
  app.selectLanguage(Lang::Chinese);
  ASSERT_FALSE(app.core().latin());

  // Mouse button held + Shift tap (Button1Mask = 0x0100 -> mod::NoTap) must NOT toggle Latin mode.
  proto.handlePacket(cid, makeForwardKey(order, 1, 1, 50 /*Shift_L*/, 0x0100, false));
  proto.handlePacket(cid, makeForwardKey(order, 1, 1, 50 /*Shift_L*/, 0x0101, true));
  EXPECT_FALSE(app.core().latin());

  // Bare Shift tap (no mouse button): toggles Latin mode AND forwards BOTH press and release (no stuck Shift).
  sink.sent.clear();
  proto.handlePacket(cid, makeForwardKey(order, 1, 1, 50 /*Shift_L*/, 0x0000, false));
  ASSERT_EQ(sink.sent.size(), 2u);
  EXPECT_EQ(sink.sent[0].opcode(), xim::kOpForwardEvent);
  EXPECT_EQ(sink.sent[1].opcode(), xim::kOpSyncReply);

  sink.sent.clear();
  proto.handlePacket(cid, makeForwardKey(order, 1, 1, 50 /*Shift_L*/, 0x0001, true));
  EXPECT_TRUE(app.core().latin());
  ASSERT_EQ(sink.sent.size(), 2u);
  EXPECT_EQ(sink.sent[0].opcode(), xim::kOpForwardEvent);
  EXPECT_EQ(sink.sent[1].opcode(), xim::kOpSyncReply);
}

TEST(XimProtocolTest, ResetIcAndPerAppLanguageMemoryAndMalformedPackets) {
  ScopedTempDir tmp;
  SebTypeApp app(nullptr, testAppOpts(tmp.path()));
  MockXimSink sink;
  sink.seedDefaultKeymap();
  sink.appByWindow[0x4001] = "ChatApp";
  sink.appByWindow[0x4002] = "GameApp";
  XimProtocol proto(&app, &sink);

  const auto order = xim::ByteOrder::Little;
  const uint32_t cid = 1;
  proto.addClient(cid);
  proto.handlePacket(cid, makeConnect(order));
  proto.handlePacket(cid, makeOpen(order, "en_US"));
  // Prefer UTF8_STRING when offered alongside COMPOUND_TEXT.
  sink.sent.clear();
  proto.handlePacket(cid, makeEncodingNeg(order, 1, {"COMPOUND_TEXT", "UTF8_STRING"}));
  ASSERT_EQ(sink.sent.size(), 1u);
  {
    auto r = sink.sent[0].payload(order);
    uint16_t rIm = 0, cat = 0;
    int16_t idx = -1;
    ASSERT_TRUE(r.readU16(rIm) && r.readU16(cat) && r.readI16(idx));
    EXPECT_EQ(idx, 1);
  }

  proto.handlePacket(cid, makeCreateIc(order, 1, 0x4001, 0x4001, false, 0, 0));  // ic 1 = ChatApp
  proto.handlePacket(cid, makeCreateIc(order, 1, 0x4002, 0x4002, false, 0, 0));  // ic 2 = GameApp

  // ChatApp in Chinese, type "ni", then ResetIC commits "ni".
  proto.handlePacket(cid, makeSimpleIcPacket(order, xim::kOpSetIcFocus, 1, 1));
  EXPECT_EQ(app.activeAppId(), "ChatApp");
  app.selectLanguage(Lang::Chinese);
  proto.handlePacket(cid, makeForwardKey(order, 1, 1, sink.codeForChar('n'), 0, false));
  proto.handlePacket(cid, makeForwardKey(order, 1, 1, sink.codeForChar('i'), 0, false));

  sink.sent.clear();
  proto.handlePacket(cid, makeSimpleIcPacket(order, xim::kOpResetIc, 1, 1));
  ASSERT_EQ(sink.sent.size(), 1u);
  EXPECT_EQ(sink.sent[0].opcode(), xim::kOpResetIcReply);
  {
    auto r = sink.sent[0].payload(order);
    uint16_t rIm = 0, rIc = 0, len = 0;
    std::span<const uint8_t> bytes;
    ASSERT_TRUE(r.readU16(rIm) && r.readU16(rIc) && r.readU16(len));
    ASSERT_TRUE(r.readBytes(len, bytes));
    EXPECT_EQ(std::string(reinterpret_cast<const char *>(bytes.data()), bytes.size()), "ni");
  }

  // Switch focus to GameApp -> starts in home language (English). Switch back to ChatApp -> restores Chinese.
  proto.handlePacket(cid, makeSimpleIcPacket(order, xim::kOpSetIcFocus, 1, 2));
  EXPECT_EQ(app.activeAppId(), "GameApp");
  EXPECT_EQ(app.core().activeScope(), "GameApp");
  EXPECT_EQ(app.core().language(), Lang::English);

  proto.handlePacket(cid, makeSimpleIcPacket(order, xim::kOpSetIcFocus, 1, 1));
  EXPECT_EQ(app.activeAppId(), "ChatApp");
  EXPECT_EQ(app.core().activeScope(), "ChatApp");
  EXPECT_EQ(app.core().language(), Lang::Chinese);

  // Unnamed window: repeated XNSpotLocation updates must NOT trigger repeated resolveClientApp walks,
  // and unnamed XIM ICs must never receive a trusted RecentContext scope.
  proto.handlePacket(cid, makeCreateIc(order, 1, 0x9999, 0x9999, true, 10, 10));  // ic 3 = unnamed
  const int callsAfterCreate = sink.resolveClientAppCalls;
  proto.handlePacket(cid, makeSimpleIcPacket(order, xim::kOpSetIcFocus, 1, 3));
  EXPECT_TRUE(app.core().activeScope().empty());
  const int callsAfterFirstFocus = sink.resolveClientAppCalls;
  EXPECT_EQ(callsAfterFirstFocus, callsAfterCreate + 1);
  // Repeated spot moves should perform zero additional parent-window walks.
  for (int i = 0; i < 5; ++i) {
    proto.handlePacket(cid, makeSetSpot(order, 1, 3, static_cast<int16_t>(20 + i * 5), 40));
  }
  EXPECT_EQ(sink.resolveClientAppCalls, callsAfterFirstFocus);

  // Unfocus clears trusted scope.
  proto.handlePacket(cid, makeSimpleIcPacket(order, xim::kOpSetIcFocus, 1, 1));
  EXPECT_EQ(app.core().activeScope(), "ChatApp");
  proto.handlePacket(cid, makeSimpleIcPacket(order, xim::kOpUnsetIcFocus, 1, 1));
  EXPECT_TRUE(app.core().activeScope().empty());

  // Malformed / truncated packets must never crash or read out of bounds.
  const std::vector<std::vector<uint8_t>> garbage = {
      {},
      {1},
      {1, 0, 1},
      {xim::kOpConnect, 0, 1, 0, 'X', 0, 0, 0},
      {xim::kOpOpen, 0, 99, 0, 1, 'C', 0, 0},       // lengthUnits exceeds buffer
      {xim::kOpOpen, 0, 1, 0, 200, 'a', 'b', 'c'},  // str8 len exceeds payload
      {xim::kOpEncodingNegotiation, 0, 1, 0, 1, 0, 200, 0},
      {xim::kOpCreateIc, 0, 1, 0, 1, 0, 100, 0},
      {xim::kOpSetIcValues, 0, 1, 0, 1, 0, 1, 0},
      {xim::kOpGetIcValues, 0, 1, 0, 1, 0, 1, 0},
      {xim::kOpForwardEvent, 0, 1, 0, 1, 0, 1, 0},
      {250, 0, 0, 0},  // unknown opcode
  };
  for (const auto &pkt : garbage) {
    proto.handlePacket(cid, pkt);
  }
  // Protocol remains alive and responsive to XIM_SYNC after malformed inputs.
  sink.sent.clear();
  proto.handlePacket(cid, makeSimpleIcPacket(order, xim::kOpSync, 1, 1));
  ASSERT_EQ(sink.sent.size(), 1u);
  EXPECT_EQ(sink.sent[0].opcode(), xim::kOpSyncReply);
}

}  // namespace
}  // namespace sebtype::daemon
