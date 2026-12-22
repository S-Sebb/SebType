// SebType Apache-2.0 self-owned XIM server (XMODIFIERS=@im=sebtype over raw libxcb + libxkbcommon).
// Written from scratch for SebType. Apache-2.0, SebType.
#pragma once

#include "app.h"
#include "ui/x11_popup.h"

#include <sebtype_capi.hpp>
#include <systemd/sd-event.h>
#include <xcb/xcb.h>
#include <xkbcommon/xkbcommon.h>

#include <array>
#include <cstddef>
#include <cstdint>
#include <memory>
#include <span>
#include <string>
#include <string_view>
#include <unordered_map>
#include <unordered_set>
#include <vector>

namespace sebtype::daemon {

namespace ui {
class PopupController;
}  // namespace ui

namespace xim {

// X11R6 XIM Protocol v1.0 major opcodes.
inline constexpr uint8_t kOpConnect = 1;
inline constexpr uint8_t kOpConnectReply = 2;
inline constexpr uint8_t kOpDisconnect = 3;
inline constexpr uint8_t kOpDisconnectReply = 4;
inline constexpr uint8_t kOpError = 20;
inline constexpr uint8_t kOpOpen = 30;
inline constexpr uint8_t kOpOpenReply = 31;
inline constexpr uint8_t kOpClose = 32;
inline constexpr uint8_t kOpCloseReply = 33;
inline constexpr uint8_t kOpTriggerNotify = 34;
inline constexpr uint8_t kOpTriggerNotifyReply = 35;
inline constexpr uint8_t kOpSetEventMask = 37;
inline constexpr uint8_t kOpEncodingNegotiation = 38;
inline constexpr uint8_t kOpEncodingNegotiationReply = 39;
inline constexpr uint8_t kOpQueryExtension = 40;
inline constexpr uint8_t kOpQueryExtensionReply = 41;
inline constexpr uint8_t kOpGetImValues = 44;
inline constexpr uint8_t kOpGetImValuesReply = 45;
inline constexpr uint8_t kOpCreateIc = 50;
inline constexpr uint8_t kOpCreateIcReply = 51;
inline constexpr uint8_t kOpDestroyIc = 52;
inline constexpr uint8_t kOpDestroyIcReply = 53;
inline constexpr uint8_t kOpSetIcValues = 54;
inline constexpr uint8_t kOpSetIcValuesReply = 55;
inline constexpr uint8_t kOpGetIcValues = 56;
inline constexpr uint8_t kOpGetIcValuesReply = 57;
inline constexpr uint8_t kOpSetIcFocus = 58;
inline constexpr uint8_t kOpUnsetIcFocus = 59;
inline constexpr uint8_t kOpForwardEvent = 60;
inline constexpr uint8_t kOpSync = 61;
inline constexpr uint8_t kOpSyncReply = 62;
inline constexpr uint8_t kOpCommit = 63;
inline constexpr uint8_t kOpResetIc = 64;
inline constexpr uint8_t kOpResetIcReply = 65;

// XIM_FORWARD_EVENT flags.
inline constexpr uint16_t kForwardFlagSynchronous = 0x0001u;
inline constexpr uint16_t kForwardFlagFilter = 0x0002u;
inline constexpr uint16_t kForwardFlagLookupString = 0x0004u;

// XIM_COMMIT flags.
inline constexpr uint16_t kCommitFlagSynchronous = 0x0001u;
inline constexpr uint16_t kCommitFlagLookupChars = 0x0002u;
inline constexpr uint16_t kCommitFlagLookupKeysym = 0x0004u;

// XIM_ERROR flags and codes.
inline constexpr uint16_t kErrorFlagImValid = 0x0001u;
inline constexpr uint16_t kErrorFlagIcValid = 0x0002u;
inline constexpr uint16_t kErrorBadProtocol = 13u;
inline constexpr uint16_t kErrorBadSomething = 999u;

// XIM input styles (matches X11/Xlib.h).
inline constexpr uint32_t kStylePreeditPosition = 0x0004u;
inline constexpr uint32_t kStylePreeditNothing = 0x0008u;
inline constexpr uint32_t kStylePreeditNone = 0x0010u;
inline constexpr uint32_t kStyleStatusNothing = 0x0400u;
inline constexpr uint32_t kStyleStatusNone = 0x0800u;

// X11 core event constants used in XIM_SET_EVENT_MASK and XIM_FORWARD_EVENT.
inline constexpr uint32_t kX11KeyPressMask = 0x0001u;
inline constexpr uint32_t kX11KeyReleaseMask = 0x0002u;
inline constexpr uint8_t kX11KeyPress = 2u;
inline constexpr uint8_t kX11KeyRelease = 3u;

// XIM value types (X11R6 IM Protocol Section 4.7).
inline constexpr uint16_t kTypeSeparatorOfNestedList = 0u;
inline constexpr uint16_t kTypeByte = 1u;
inline constexpr uint16_t kTypeWord = 2u;
inline constexpr uint16_t kTypeLong = 3u;
inline constexpr uint16_t kTypeChar = 4u;
inline constexpr uint16_t kTypeWindow = 5u;
inline constexpr uint16_t kTypeXimStyles = 10u;
inline constexpr uint16_t kTypeXRectangle = 11u;
inline constexpr uint16_t kTypeXPoint = 12u;
inline constexpr uint16_t kTypeXFontSet = 13u;
inline constexpr uint16_t kTypePreeditState = 18u;
inline constexpr uint16_t kTypeResetState = 19u;
inline constexpr uint16_t kTypeNestedList = 0x7fffu;

// IM attribute IDs advertised in XIM_OPEN_REPLY (must be non-zero: libX11 treats 0 as unsupported).
inline constexpr uint16_t kImAttrQueryInputStyle = 1u;

// IC attribute IDs advertised in XIM_OPEN_REPLY (must be non-zero: libX11 treats 0 as unsupported).
inline constexpr uint16_t kIcAttrInputStyle = 1u;
inline constexpr uint16_t kIcAttrClientWindow = 2u;
inline constexpr uint16_t kIcAttrFocusWindow = 3u;
inline constexpr uint16_t kIcAttrFilterEvents = 4u;
inline constexpr uint16_t kIcAttrPreeditAttributes = 5u;
inline constexpr uint16_t kIcAttrStatusAttributes = 6u;
inline constexpr uint16_t kIcAttrSpotLocation = 7u;
inline constexpr uint16_t kIcAttrArea = 8u;
inline constexpr uint16_t kIcAttrAreaNeeded = 9u;
inline constexpr uint16_t kIcAttrFontSet = 10u;
inline constexpr uint16_t kIcAttrForeground = 11u;
inline constexpr uint16_t kIcAttrBackground = 12u;
inline constexpr uint16_t kIcAttrLineSpace = 13u;
inline constexpr uint16_t kIcAttrSeparatorOfNestedList = 14u;
inline constexpr uint16_t kIcAttrPreeditState = 15u;
inline constexpr uint16_t kIcAttrResetState = 16u;
inline constexpr uint16_t kIcAttrColorMap = 17u;
inline constexpr uint16_t kIcAttrStdColorMap = 18u;
inline constexpr uint16_t kIcAttrBackgroundPixmap = 19u;
inline constexpr uint16_t kIcAttrCursor = 20u;
inline constexpr uint16_t kIcAttrResourceName = 21u;
inline constexpr uint16_t kIcAttrResourceClass = 22u;

inline constexpr uint32_t kPreeditEnable = 1u;
inline constexpr uint32_t kResetInitialState = 1u;

// Safety cap for incoming XIM packet reassembly (1 MiB).
inline constexpr size_t kMaxPacketBytes = 1024u * 1024u;

enum class ByteOrder : uint8_t {
  Big = 0x42,     // 'B'
  Little = 0x6c,  // 'l'
};

enum class TextEncoding {
  CompoundText,
  Utf8String,
};

constexpr size_t pad4(size_t n) { return (4u - (n % 4u)) % 4u; }

// Bounds-checked endian-aware XIM wire reader.
class WireReader {
 public:
  WireReader(std::span<const uint8_t> data, ByteOrder order) : data_(data), order_(order) {}

  size_t pos() const { return pos_; }
  size_t size() const { return data_.size(); }
  size_t remaining() const { return data_.size() - pos_; }
  ByteOrder order() const { return order_; }

  bool skip(size_t n);
  bool skipPad4();
  bool readU8(uint8_t &out);
  bool readU16(uint16_t &out);
  bool readI16(int16_t &out);
  bool readU32(uint32_t &out);
  bool readBytes(size_t n, std::span<const uint8_t> &out);
  bool readStr8(std::string &out);   // 1-byte length prefix + bytes (no trailing pad)
  bool readStr16(std::string &out);  // 2-byte length prefix + bytes (no trailing pad)

 private:
  std::span<const uint8_t> data_;
  ByteOrder order_ = ByteOrder::Little;
  size_t pos_ = 0;
};

// Endian-aware XIM wire writer.
class WireWriter {
 public:
  explicit WireWriter(ByteOrder order) : order_(order) {}

  ByteOrder order() const { return order_; }
  size_t size() const { return buf_.size(); }
  const std::vector<uint8_t> &bytes() const { return buf_; }
  std::vector<uint8_t> takeBytes() { return std::move(buf_); }

  void writeU8(uint8_t v);
  void writeU16(uint16_t v);
  void writeI16(int16_t v);
  void writeU32(uint32_t v);
  void writeBytes(std::span<const uint8_t> bytes);
  void writeString(std::string_view s);
  void padTo4();

  // Wraps the current buffer as payload inside a complete 4-byte-header XIM packet.
  std::vector<uint8_t> finishPacket(uint8_t majorOpcode, uint8_t minorOpcode = 0);

 private:
  ByteOrder order_ = ByteOrder::Little;
  std::vector<uint8_t> buf_;
};

struct X11KeyEventData {
  uint8_t responseType = 0;
  uint8_t detail = 0;
  uint16_t sequence = 0;
  uint32_t time = 0;
  uint32_t root = 0;
  uint32_t event = 0;
  uint32_t child = 0;
  int16_t rootX = 0;
  int16_t rootY = 0;
  int16_t eventX = 0;
  int16_t eventY = 0;
  uint16_t state = 0;
  uint8_t sameScreen = 0;

  bool operator==(const X11KeyEventData &) const = default;
};

struct XkbRuleNamesData {
  std::string rules;
  std::string model;
  std::string layout;
  std::string variant;
  std::string options;

  bool operator==(const XkbRuleNamesData &) const = default;
};

// Pure helpers (unit-tested without an X11 server).
std::string encodeCompoundTextUtf8(std::string_view utf8);
std::string encodeText(std::string_view utf8, TextEncoding encoding);
std::string parseWmClass(std::string_view raw);
uint32_t keyModsFromX11State(uint16_t state);
XkbRuleNamesData parseXkbRulesNames(std::string_view raw);
std::string buildLocalesReply(std::string_view envLocale = {});
uint32_t lookupCoreKeysym(std::span<const uint32_t> keysyms, uint8_t minKeycode, uint8_t maxKeycode,
                          uint8_t symsPerKeycode, uint8_t keycode, uint16_t state);
bool parseX11KeyEvent(std::span<const uint8_t> bytes, ByteOrder order, X11KeyEventData &out);
std::array<uint8_t, 32> serializeX11KeyEvent(const X11KeyEventData &ev, ByteOrder order);

}  // namespace xim

// Abstract transport/platform sink for XimProtocol.
// Implemented by XimServer (live libxcb) and mocked in xim-protocol-test.
class XimTransportSink {
 public:
  virtual ~XimTransportSink() = default;

  virtual void sendPacket(uint32_t clientId, const std::vector<uint8_t> &packet) = 0;
  virtual void closeClient(uint32_t clientId) = 0;
  virtual std::string resolveClientApp(uint32_t clientWindow, uint32_t focusWindow) = 0;
  virtual ui::CaretRect resolveCaretRect(uint32_t targetWindow, bool hasSpot, int16_t spotX, int16_t spotY,
                                         bool forNotice) = 0;
  virtual uint32_t translateKeycode(uint8_t keycode, uint16_t state) = 0;

  virtual void onPopupUpdate(const PanelUpdate &update, const ui::CaretRect &caret) = 0;
  virtual void onPopupReposition(const ui::CaretRect &caret) = 0;
  virtual void onPopupHide() = 0;
  virtual void onPopupHideNotice() = 0;
};

// Pure XIM v1.0 protocol state machine decoupled from libxcb for exhaustive unit testing.
class XimProtocol final : public FrontendSink {
 public:
  XimProtocol(SebTypeApp *app, XimTransportSink *sink);
  ~XimProtocol() override;

  XimProtocol(const XimProtocol &) = delete;
  XimProtocol &operator=(const XimProtocol &) = delete;

  void addClient(uint32_t clientId);
  void removeClient(uint32_t clientId);
  void handlePacket(uint32_t clientId, std::span<const uint8_t> rawPacket);
  void clearAll();
  void onSoftRestart();

  size_t clientCount() const { return clients_.size(); }
  size_t imCount() const;
  size_t icCount() const;
  bool hasFocusedIc() const { return focusedClientId_ != 0 && focusedImId_ != 0 && focusedIcId_ != 0; }
  uint32_t focusedClientId() const { return focusedClientId_; }
  uint16_t focusedImId() const { return focusedImId_; }
  uint16_t focusedIcId() const { return focusedIcId_; }

  // FrontendSink
  bool wantsPreeditInPanel(Lang, bool) const override { return true; }
  void applyUpdate(const PanelUpdate &update) override;
  void hideNotice() override;

 private:
  struct InputContext {
    uint16_t icid = 0;
    uint16_t imid = 0;
    uint32_t inputStyle = xim::kStylePreeditNothing | xim::kStyleStatusNothing;
    uint32_t clientWindow = 0;
    uint32_t focusWindow = 0;
    bool hasSpot = false;
    int16_t spotX = 0;
    int16_t spotY = 0;
    int16_t areaX = 0;
    int16_t areaY = 0;
    uint16_t areaW = 0;
    uint16_t areaH = 0;
    uint32_t foreground = 0;
    uint32_t background = 0;
    uint32_t lineSpace = 0;
    std::string program;
    bool namedApp = false;
    bool focusResolveTried = false;
    std::unordered_set<uint8_t> forwardedKeys;
    std::unordered_set<uint8_t> swallowedKeys;
  };

  struct InputMethod {
    uint16_t imid = 0;
    std::string locale;
    xim::TextEncoding encoding = xim::TextEncoding::CompoundText;
    uint16_t nextIcId = 1;
    std::unordered_map<uint16_t, InputContext> ics;
  };

  struct ClientState {
    uint32_t clientId = 0;
    xim::ByteOrder byteOrder = xim::ByteOrder::Little;
    bool connected = false;
    uint16_t nextImId = 1;
    std::unordered_map<uint16_t, InputMethod> ims;
  };

  // RAII guard guaranteeing XIM_SYNC_REPLY on every exit path of a synchronous XIM_FORWARD_EVENT.
  class SyncReplyGuard {
   public:
    SyncReplyGuard(XimProtocol *proto, uint32_t clientId, uint16_t imid, uint16_t icid, bool synchronous)
        : proto_(proto), clientId_(clientId), imid_(imid), icid_(icid), active_(synchronous) {}
    ~SyncReplyGuard() { flush(); }

    SyncReplyGuard(const SyncReplyGuard &) = delete;
    SyncReplyGuard &operator=(const SyncReplyGuard &) = delete;

    void flush() {
      if (!active_) return;
      active_ = false;
      if (proto_) proto_->sendSyncReplyIfConnected(clientId_, imid_, icid_);
    }

   private:
    XimProtocol *proto_ = nullptr;
    uint32_t clientId_ = 0;
    uint16_t imid_ = 0;
    uint16_t icid_ = 0;
    bool active_ = false;
  };

  ClientState *findClient(uint32_t clientId);
  InputMethod *findIm(uint32_t clientId, uint16_t imid);
  InputContext *findIc(uint32_t clientId, uint16_t imid, uint16_t icid);
  void sendSyncReplyIfConnected(uint32_t clientId, uint16_t imid, uint16_t icid);
  void sendError(ClientState &client, uint16_t imid, uint16_t icid, uint16_t errorCode, std::string_view detail);
  void sendCommit(ClientState &client, const InputMethod &im, uint16_t icid, std::string_view utf8);
  void sendForwardEventBack(ClientState &client, uint16_t imid, uint16_t icid, uint16_t serial,
                            std::span<const uint8_t> wireEvent);
  void sendSetEventMask(ClientState &client, uint16_t imid, uint16_t icid);

  void parseIcAttributes(xim::WireReader &reader, InputContext &ic, bool &spotChanged, bool &windowChanged, int depth);
  void resolveIcApp(uint32_t clientId, InputContext &ic);
  void focusIc(uint32_t clientId, uint16_t imid, uint16_t icid);
  void unfocusCurrent(bool allowCommit);
  void destroyIcState(uint32_t clientId, InputMethod &im, uint16_t icid);

  void handleConnect(ClientState &client, xim::WireReader &reader);
  void handleDisconnect(ClientState &client);
  void handleOpen(ClientState &client, xim::WireReader &reader);
  void handleClose(ClientState &client, xim::WireReader &reader);
  void handleTriggerNotify(ClientState &client, xim::WireReader &reader);
  void handleEncodingNegotiation(ClientState &client, xim::WireReader &reader);
  void handleQueryExtension(ClientState &client, xim::WireReader &reader);
  void handleGetImValues(ClientState &client, xim::WireReader &reader);
  void handleCreateIc(ClientState &client, xim::WireReader &reader);
  void handleDestroyIc(ClientState &client, xim::WireReader &reader);
  void handleSetIcValues(ClientState &client, xim::WireReader &reader);
  void handleGetIcValues(ClientState &client, xim::WireReader &reader);
  void handleSetIcFocus(ClientState &client, xim::WireReader &reader);
  void handleUnsetIcFocus(ClientState &client, xim::WireReader &reader);
  void handleForwardEvent(ClientState &client, xim::WireReader &reader);
  void handleSync(ClientState &client, xim::WireReader &reader);
  void handleResetIc(ClientState &client, xim::WireReader &reader);

  SebTypeApp *app_ = nullptr;
  XimTransportSink *sink_ = nullptr;

  std::unordered_map<uint32_t, ClientState> clients_;
  uint32_t focusedClientId_ = 0;
  uint16_t focusedImId_ = 0;
  uint16_t focusedIcId_ = 0;
};

// Live X11/XWayland XIM server over standard libxcb + libxkbcommon on sd-event.
class XimServer final : public XimTransportSink {
 public:
  static constexpr const char *kServerName = "sebtype";
  static constexpr const char *kServerAtomName = "@server=sebtype";

  XimServer(SebTypeApp *app, sd_event *event, ui::PopupController *popupController = nullptr);
  ~XimServer() override;

  XimServer(const XimServer &) = delete;
  XimServer &operator=(const XimServer &) = delete;

  // Starts the XIM server on $DISPLAY (returns false cleanly in --headless or when DISPLAY is absent).
  bool start();
  void stop();

  bool connected() const { return conn_ != nullptr && serverWin_ != XCB_NONE; }
  bool reconnecting() const { return reconnectTimer_ != nullptr && !connected(); }
  const XimProtocol &protocol() const { return protocol_; }

  // XimTransportSink
  void sendPacket(uint32_t clientId, const std::vector<uint8_t> &packet) override;
  void closeClient(uint32_t clientId) override;
  std::string resolveClientApp(uint32_t clientWindow, uint32_t focusWindow) override;
  ui::CaretRect resolveCaretRect(uint32_t targetWindow, bool hasSpot, int16_t spotX, int16_t spotY,
                                 bool forNotice) override;
  uint32_t translateKeycode(uint8_t keycode, uint16_t state) override;
  void onPopupUpdate(const PanelUpdate &update, const ui::CaretRect &caret) override;
  void onPopupReposition(const ui::CaretRect &caret) override;
  void onPopupHide() override;
  void onPopupHideNotice() override;

 private:
  struct ClientConn {
    uint32_t clientId = 0;
    xcb_window_t clientCommWin = XCB_NONE;
    xcb_window_t serverCommWin = XCB_NONE;
    std::vector<uint8_t> rxBuffer;
    bool discardUntilFinalChunk = false;
  };

  bool connectX11();
  void disconnectX11(bool unregisterServers);
  void handleDisconnect();
  void scheduleReconnect();
  void cancelReconnect();

  xcb_atom_t internAtom(const char *name);
  void registerXimServers();
  void unregisterXimServers();
  void reloadKeymap();
  void cleanupXkb();
  xcb_atom_t nextOutgoingPropAtom();

  std::string readWindowStringProperty(xcb_window_t win, xcb_atom_t prop, xcb_atom_t type);
  uint32_t readWindowCard32Property(xcb_window_t win, xcb_atom_t prop);

  void dispatchEvent(xcb_generic_event_t *ev);
  void handleSelectionRequest(const xcb_selection_request_event_t *req);
  void handleClientMessage(const xcb_client_message_event_t *cm);
  void handleXConnect(const xcb_client_message_event_t *cm);
  void handleProtocolMessage(const xcb_client_message_event_t *cm, bool moreData);
  void handleDestroyNotify(const xcb_destroy_notify_event_t *dn);
  void destroyClientConn(uint32_t clientId);

  void scheduleDrainQueuedEvents();
  void drainQueuedEvents();
  void handleXcbEvents();

  static int onXcbIo(sd_event_source *src, int fd, uint32_t revents, void *userdata);
  static int onDrainDefer(sd_event_source *src, void *userdata);
  static int onReconnectTimeout(sd_event_source *src, uint64_t usec, void *userdata);

  SebTypeApp *app_ = nullptr;
  sd_event *event_ = nullptr;
  ui::PopupController *popupController_ = nullptr;
  XimProtocol protocol_;

  bool started_ = false;
  bool debugRegistered_ = false;

  xcb_connection_t *conn_ = nullptr;
  xcb_screen_t *screen_ = nullptr;
  xcb_window_t serverWin_ = XCB_NONE;
  sd_event_source *ioSource_ = nullptr;
  sd_event_source *drainDefer_ = nullptr;
  sd_event_source *reconnectTimer_ = nullptr;
  size_t reconnectAttempt_ = 0;

  // Interned atoms.
  xcb_atom_t atomXimServers_ = XCB_ATOM_NONE;
  xcb_atom_t atomServer_ = XCB_ATOM_NONE;
  xcb_atom_t atomLocales_ = XCB_ATOM_NONE;
  xcb_atom_t atomTransport_ = XCB_ATOM_NONE;
  xcb_atom_t atomTargets_ = XCB_ATOM_NONE;
  xcb_atom_t atomXConnect_ = XCB_ATOM_NONE;
  xcb_atom_t atomProtocol_ = XCB_ATOM_NONE;
  xcb_atom_t atomMoreData_ = XCB_ATOM_NONE;
  xcb_atom_t atomNetWmPid_ = XCB_ATOM_NONE;
  xcb_atom_t atomXkbRulesNames_ = XCB_ATOM_NONE;

  // Bounded 64-slot rotating property ring for >20 B outgoing packets: XIM's static full-synchronous
  // event flow drains replies before the next client event, keeping in-flight large packets far below 64
  // while avoiding unbounded X11 server atom interning over long sessions.
  static constexpr size_t kRotatingPropAtoms = 64;
  std::array<xcb_atom_t, kRotatingPropAtoms> outgoingPropAtoms_{};
  size_t outgoingPropSeq_ = 0;

  // Per-client transport map.
  uint32_t nextClientId_ = 1;
  std::unordered_map<uint32_t, ClientConn> clientsById_;
  std::unordered_map<xcb_window_t, uint32_t> clientByServerWin_;
  std::unordered_map<xcb_window_t, uint32_t> clientByClientWin_;

  // Keymap (xkbcommon + core X11 keyboard mapping fallback).
  xkb_context *xkbCtx_ = nullptr;
  xkb_keymap *xkbKeymap_ = nullptr;
  xkb_state *xkbState_ = nullptr;
  xkb_mod_index_t shiftIdx_ = XKB_MOD_INVALID;
  xkb_mod_index_t lockIdx_ = XKB_MOD_INVALID;
  xkb_mod_index_t ctrlIdx_ = XKB_MOD_INVALID;
  xkb_mod_index_t mod1Idx_ = XKB_MOD_INVALID;
  xkb_mod_index_t mod2Idx_ = XKB_MOD_INVALID;
  xkb_mod_index_t mod3Idx_ = XKB_MOD_INVALID;
  xkb_mod_index_t mod4Idx_ = XKB_MOD_INVALID;
  xkb_mod_index_t mod5Idx_ = XKB_MOD_INVALID;

  uint8_t coreMinKeycode_ = 8;
  uint8_t coreMaxKeycode_ = 255;
  uint8_t coreSymsPerKeycode_ = 0;
  std::vector<uint32_t> coreKeysyms_;
};

}  // namespace sebtype::daemon
