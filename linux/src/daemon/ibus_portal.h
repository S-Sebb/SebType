// SebType Apache-2.0 IBus Portal frontend (org.freedesktop.portal.IBus over sd-bus).
// Written from scratch for SebType. Apache-2.0, SebType.
#pragma once

#include "app.h"

#include <sebtype_capi.hpp>
#include <sys/types.h>
#include <systemd/sd-bus.h>
#include <systemd/sd-event.h>

#include <cstdint>
#include <memory>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

namespace sebtype::daemon {

namespace ibus {

// Standard IBus modifier/state masks.
inline constexpr uint32_t kShiftMask = 1u << 0;
inline constexpr uint32_t kLockMask = 1u << 1;
inline constexpr uint32_t kControlMask = 1u << 2;
inline constexpr uint32_t kMod1Mask = 1u << 3;
inline constexpr uint32_t kMod4Mask = 1u << 6;
inline constexpr uint32_t kButtonMask = 0x1f00u;  // Button1Mask..Button5Mask
inline constexpr uint32_t kSuperMask = 1u << 26;
inline constexpr uint32_t kReleaseMask = 1u << 30;

// Standard IBus capability flags.
inline constexpr uint32_t kCapPreeditText = 1u << 0;
inline constexpr uint32_t kCapAuxiliaryText = 1u << 1;
inline constexpr uint32_t kCapLookupTable = 1u << 2;
inline constexpr uint32_t kCapFocus = 1u << 3;
inline constexpr uint32_t kCapProperty = 1u << 4;
inline constexpr uint32_t kCapSurroundingText = 1u << 5;

// Standard IBus content purpose and hint values (IBusInputPurpose / IBusInputHints).
inline constexpr uint32_t kPurposePassword = 8u;
inline constexpr uint32_t kPurposePin = 9u;
inline constexpr uint32_t kHintPrivate = 1u << 11;
inline constexpr uint32_t kHintHiddenText = 1u << 12;

// Standard IBus attribute constants (IBusAttrType / IBusAttrUnderline).
inline constexpr uint32_t kAttrTypeUnderline = 1u;
inline constexpr uint32_t kAttrTypeForeground = 2u;
inline constexpr uint32_t kAttrTypeBackground = 3u;
inline constexpr uint32_t kAttrUnderlineSingle = 1u;

// Standard IBus preedit focus-out modes.
inline constexpr uint32_t kPreeditClear = 0u;
inline constexpr uint32_t kPreeditCommit = 1u;

struct ContentPolicy {
  bool bypassIme = false;
  Field field = Field::Text;
  bool learning = true;

  bool operator==(const ContentPolicy &) const = default;
};

struct PreeditAttr {
  uint32_t type = 0;
  uint32_t value = 0;
  uint32_t start = 0;
  uint32_t end = 0;

  bool operator==(const PreeditAttr &) const = default;
};

struct PreeditData {
  std::string text;
  std::vector<PreeditAttr> attrs;
  uint32_t cursorPos = 0;
  bool visible = false;

  bool operator==(const PreeditData &) const = default;
};

// Pure protocol translation helpers (unit-tested without D-Bus).
Key keyFromIbus(uint32_t keyval, uint32_t state);
ContentPolicy contentPolicyFromIbus(uint32_t purpose, uint32_t hints);
std::string_view normalizeClientName(std::string_view name);
bool isGenericClientName(std::string_view name);
// Builds a kernel-authenticated RecentContext scope ID strictly from the D-Bus sender PID (empty if pid <= 0).
std::string scopeFromAuthenticatedPid(pid_t pid);
size_t utf8CodePointCount(std::string_view text);
size_t utf8ByteOffsetForCodePoints(std::string_view text, size_t codePoints);
uint32_t utf8CodePointsInPrefix(std::string_view text, size_t byteOffset);
SurroundingContext extractSurroundingContext(std::string_view text, uint32_t cursorCodePoints,
                                             uint32_t anchorCodePoints,
                                             size_t maxBeforeBytes = kMaxSurroundingBeforeBytes,
                                             size_t maxAfterBytes = kMaxSurroundingAfterBytes);
PreeditData buildPreeditData(const Preedit &preedit);

}  // namespace ibus

class IbusPortal;

class IbusContext final : public FrontendSink {
 public:
  IbusContext(IbusPortal *portal, uint64_t id, std::string objectPath, std::string sender, std::string appId,
              bool namedApp, std::string authScope = {});
  ~IbusContext() override;

  IbusContext(const IbusContext &) = delete;
  IbusContext &operator=(const IbusContext &) = delete;

  bool exportOnBus(sd_bus *bus);
  void unexport();

  uint64_t id() const { return id_; }
  const std::string &objectPath() const { return objectPath_; }
  const std::string &sender() const { return sender_; }
  const std::string &appId() const { return appId_; }
  const std::string &authScope() const { return authScope_; }
  bool namedApp() const { return namedApp_; }
  uint64_t contextPushCount() const { return contextPushCount_; }

  void onFocusIn();
  void onFocusOut();
  void onReset();
  void onContentType(uint32_t purpose, uint32_t hints);
  void onSurroundingText(std::string text, uint32_t cursorPos, uint32_t anchorPos);

  // FrontendSink
  bool wantsPreeditInPanel(Lang lang, bool pinyinRowSetting) const override;
  void applyUpdate(const PanelUpdate &update) override;
  void hideNotice() override;

 private:
  void emitCommitText(const std::string &text);
  void emitDeleteSurroundingText(int32_t offset, uint32_t nchars);
  void emitPreedit(const ibus::PreeditData &data);
  void emitLookupTable(const Page &page);
  void emitAuxiliaryText(const std::string &text);
  void hideClientPreedit();
  void hideLookupTable();
  void hideAuxiliaryText();
  void maybeRequestSurroundingText();
  bool hasTrustedScope() const;
  void forwardSurroundingContext(bool allowStart = false);
  void invalidatePushedContext();
  sd_bus_message *newContextSignal(const char *member) const;
  void emitSimpleSignal(const char *member) const;
  int checkOwner(sd_bus_message *m, sd_bus_error *retError) const;

  static const sd_bus_vtable kIcVtable[];
  static const sd_bus_vtable kServiceVtable[];

  static int onProcessKeyEvent(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onFocusInCall(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onFocusOutCall(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onResetCall(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onSetCursorLocation(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onSetCursorLocationRelative(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onSetCapabilities(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onSetContentType(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onSetSurroundingText(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onPropertyActivate(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onSetEngine(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onDestroy(sd_bus_message *m, void *userdata, sd_bus_error *retError);

  static int getContentTypeProp(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int setContentTypeProp(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *val, void *u, sd_bus_error *err);
  static int getClientCommitPreeditProp(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int setClientCommitPreeditProp(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *val, void *u, sd_bus_error *err);

  IbusPortal *portal_ = nullptr;
  sd_bus *bus_ = nullptr;
  sd_bus_slot *icSlot_ = nullptr;
  sd_bus_slot *serviceSlot_ = nullptr;

  uint64_t id_ = 0;
  std::string objectPath_;
  std::string sender_;
  std::string appId_;
  bool namedApp_ = false;
  std::string authScope_;

  uint32_t capabilities_ = ibus::kCapPreeditText | ibus::kCapFocus;
  uint32_t purpose_ = 0;
  uint32_t hints_ = 0;
  ibus::ContentPolicy policy_{};
  bool clientCommitPreedit_ = false;

  std::string surroundingText_;
  uint32_t surroundingCursor_ = 0;
  uint32_t surroundingAnchor_ = 0;
  bool hasSurrounding_ = false;
  bool surroundingRequested_ = false;
  bool hasPushedContext_ = false;
  Lang lastContextLang_ = Lang::English;
  SurroundingContext lastContext_{};
  uint64_t contextPushCount_ = 0;

  int32_t cursorX_ = 0, cursorY_ = 0, cursorW_ = 0, cursorH_ = 0;
  bool hasCursor_ = false;

  ibus::PreeditData lastPreedit_{};
  bool preeditVisible_ = false;
  bool lookupVisible_ = false;
  std::string lastAux_;
  bool auxVisible_ = false;
};

class IbusPortal {
 public:
  static constexpr const char *kBusName = "org.freedesktop.portal.IBus";
  static constexpr const char *kPortalPath = "/org/freedesktop/IBus";
  static constexpr const char *kPortalInterface = "org.freedesktop.IBus.Portal";
  static constexpr const char *kIcInterface = "org.freedesktop.IBus.InputContext";
  static constexpr const char *kServiceInterface = "org.freedesktop.IBus.Service";

  IbusPortal(SebTypeApp *app, sd_bus *bus, sd_event *event);
  ~IbusPortal();

  IbusPortal(const IbusPortal &) = delete;
  IbusPortal &operator=(const IbusPortal &) = delete;

  bool start();
  void stop();

  SebTypeApp *app() const { return app_; }
  sd_bus *bus() const { return bus_; }
  IbusContext *focusedContext() const { return focused_; }
  size_t contextCount() const { return contexts_.size(); }

  void focusContext(IbusContext *ctx);
  void unfocusContext(IbusContext *ctx);
  void scheduleDestroyContext(uint64_t id);

 private:
  void destroyContextNow(uint64_t id);
  void destroyContextsForSender(const std::string &sender);
  std::pair<std::string, bool> resolveAppIdentity(sd_bus_message *m, const std::string &clientName, uint64_t id);
  std::string resolveAuthenticatedScope(sd_bus_message *m);

  static const sd_bus_vtable kPortalVtable[];
  static int onCreateInputContext(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onNameOwnerChanged(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onDestroyDefer(sd_event_source *src, void *userdata);

  SebTypeApp *app_ = nullptr;
  sd_bus *bus_ = nullptr;
  sd_event *event_ = nullptr;
  sd_bus_slot *portalSlot_ = nullptr;
  sd_bus_slot *ownerWatchSlot_ = nullptr;
  sd_event_source *destroyDefer_ = nullptr;
  bool nameAcquired_ = false;

  uint64_t nextId_ = 1;
  std::unordered_map<uint64_t, std::unique_ptr<IbusContext>> contexts_;
  std::vector<uint64_t> pendingDestroy_;
  IbusContext *focused_ = nullptr;
};

}  // namespace sebtype::daemon
