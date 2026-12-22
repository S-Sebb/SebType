// SebType Apache-2.0 Wayland Input Method frontend (zwp_input_method_v1 + plasma-window-management).
// Written from scratch for SebType. Apache-2.0, SebType.
#pragma once

#include "app.h"

#include <sebtype_capi.hpp>
#include <systemd/sd-event.h>
#include <wayland-client.h>
#include <xkbcommon/xkbcommon.h>

#include <chrono>
#include <cstdint>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <unordered_map>
#include <unordered_set>
#include <vector>

struct zwp_input_method_v1;
struct zwp_input_method_context_v1;
struct zwp_input_panel_v1;
struct wp_viewporter;
struct wp_fractional_scale_manager_v1;
struct org_kde_plasma_window_management;
struct org_kde_plasma_window;

namespace sebtype::daemon {

namespace ui {
class PopupController;
class WaylandPopup;
}  // namespace ui

namespace wayland {

// zwp_text_input_v1 content hints / purposes (matches text-input-unstable-v1.xml).
inline constexpr uint32_t kContentHintHiddenText = 0x40u;
inline constexpr uint32_t kContentHintSensitiveData = 0x80u;
inline constexpr uint32_t kContentPurposePassword = 8u;
inline constexpr uint32_t kContentPurposePin = 9u;  // text-input-v3/Qt/GTK PIN value

// zwp_text_input_v1 preedit styles (matches text-input-unstable-v1.xml).
inline constexpr uint32_t kPreeditStyleHighlight = 4u;
inline constexpr uint32_t kPreeditStyleUnderline = 5u;

// wl_keyboard key state values.
inline constexpr uint32_t kKeyStateReleased = 0u;
inline constexpr uint32_t kKeyStatePressed = 1u;
inline constexpr uint32_t kKeyStateRepeated = 2u;  // wl_keyboard v10+ compositor-driven repeat

struct ContentPolicy {
  bool bypassIme = false;
  Field field = Field::Text;
  bool learning = true;

  bool operator==(const ContentPolicy &) const = default;
};

struct PreeditStyleSpan {
  uint32_t index = 0;   // UTF-8 byte offset
  uint32_t length = 0;  // UTF-8 byte length
  uint32_t style = 0;

  bool operator==(const PreeditStyleSpan &) const = default;
};

struct PreeditPayload {
  std::string text;
  std::string commitText;
  int32_t cursorBytes = 0;
  std::vector<PreeditStyleSpan> styles;

  bool operator==(const PreeditPayload &) const = default;
};

// Pure protocol helpers (unit-tested without a Wayland compositor).
ContentPolicy contentPolicyFromTextInput(uint32_t hint, uint32_t purpose);
uint32_t utf8DeleteBytesBefore(std::string_view surroundingText, uint32_t cursorBytes, int deleteCodePoints);
PreeditPayload buildPreeditPayload(const Preedit &preedit, std::string_view unfinished);
std::string normalizeAppId(std::string_view appId, std::string_view resourceName = {});
float outputLogicalWidth(int32_t modeWidth, int32_t modeHeight, int32_t transform, int32_t scale);

// Pure active-window focus tracker prioritizing newly activated windows over stale ACTIVE flags.
class WindowFocusTracker {
 public:
  void addWindow(uint64_t id, bool fromObserver);
  void removeWindow(uint64_t id);
  void removeObserverWindows();
  void setAppId(uint64_t id, std::string_view appId);
  void setResourceName(uint64_t id, std::string_view resourceName);
  // Updates state flags; returns true if the resolved active app ID changed.
  bool setState(uint64_t id, uint32_t flags, uint32_t activeFlag);

  const std::string &activeAppId() const { return activeAppId_; }
  bool hasActiveWindow() const { return activeId_ != 0; }
  size_t size() const { return windows_.size(); }

 private:
  struct Entry {
    uint64_t id = 0;
    bool fromObserver = false;
    std::string appId;
    std::string resourceName;
    uint32_t state = 0;
  };

  Entry *find(uint64_t id);
  bool updateActiveAppIdFrom(const Entry *entry);
  bool recomputeFallback(uint32_t activeFlag);

  std::vector<Entry> windows_;
  uint64_t activeId_ = 0;
  uint32_t lastActiveFlag_ = 1u;
  std::string activeAppId_ = "wayland-unknown";
};

}  // namespace wayland

// Non-blocking wl_display integration with sd-event.
// Cancels stale prepared reads across non-Wayland wakeups so libwayland's reader_count never deadlocks.
class WaylandDisplaySource {
 public:
  using DisconnectCallback = std::function<void()>;

  WaylandDisplaySource() = default;
  ~WaylandDisplaySource() { detach(); }

  WaylandDisplaySource(const WaylandDisplaySource &) = delete;
  WaylandDisplaySource &operator=(const WaylandDisplaySource &) = delete;

  bool attach(sd_event *event, wl_display *display, DisconnectCallback onDisconnect);
  void detach();
  // Synchronizes pending events on this display with a bounded wait (default 15 ms),
  // safely cancelling any active prepared read first so libwayland never deadlocks.
  // Returns true if wl_display_sync completed before the timeout.
  bool sync(int timeoutMs = 15);
  bool attached() const { return ioSource_ != nullptr; }
  bool readPrepared() const { return readPrepared_; }

 private:
  static int onPrepare(sd_event_source *src, void *userdata);
  static int onIo(sd_event_source *src, int fd, uint32_t revents, void *userdata);

  wl_display *display_ = nullptr;
  sd_event_source *ioSource_ = nullptr;
  wl_callback *syncCb_ = nullptr;
  DisconnectCallback onDisconnect_;
  bool readPrepared_ = false;
  bool syncing_ = false;
};

// Abstract output sink for zwp_input_method_context_v1 requests and repeat timer control.
// Implemented by the live WaylandIm backend and mocked in wayland-im-test.
class WaylandContextSink {
 public:
  virtual ~WaylandContextSink() = default;

  virtual void sendCommitString(uint32_t serial, const std::string &text) = 0;
  virtual void sendPreeditStyling(uint32_t index, uint32_t length, uint32_t style) = 0;
  virtual void sendPreeditCursor(int32_t index) = 0;
  virtual void sendPreeditString(uint32_t serial, const std::string &text, const std::string &commitText) = 0;
  virtual void sendDeleteSurroundingText(int32_t index, uint32_t length) = 0;
  virtual void sendForwardKey(uint32_t serial, uint32_t time, uint32_t key, uint32_t state) = 0;
  virtual void sendForwardModifiers(uint32_t serial, uint32_t modsDepressed, uint32_t modsLatched,
                                    uint32_t modsLocked, uint32_t group) = 0;

  // Swallowed-key repeat timer control (milliseconds).
  virtual void armRepeatTimer(uint32_t delayMs) = 0;
  virtual void disarmRepeatTimer() = 0;

  // Popup hooks (wired to PopupController in production, optional in unit tests).
  virtual void onPopupUpdate(const PanelUpdate &update) { (void)update; }
  virtual void onPopupHide(bool immediate) { (void)immediate; }
  virtual void onPopupHideNotice() {}
};

// Protocol state machine for an active zwp_input_method_v1 session.
// Decoupled from wl_display so unit tests can exhaustively verify every invariant.
class WaylandImSession final : public FrontendSink {
 public:
  using Clock = std::function<std::chrono::steady_clock::time_point()>;
  static constexpr auto kLateAppIdGrace = std::chrono::milliseconds(300);

  WaylandImSession(SebTypeApp *app, WaylandContextSink *sink, Clock clock = std::chrono::steady_clock::now);

  void setActiveAppId(const std::string &appId);
  // Explicitly revokes trusted RecentContext scoping when no active window is confirmed (window closed / observer torn down).
  void clearActiveAppScope();
  const std::string &activeAppId() const { return activeAppId_; }

  bool isActive() const { return active_; }
  uint32_t serial() const { return serial_; }
  const wayland::ContentPolicy &contentPolicy() const { return policy_; }
  bool repeatActive() const { return repeatingKey_.has_value(); }
  uint64_t contextPushCount() const { return contextPushCount_; }

  void setRepeatInfo(int32_t rate, int32_t delay);

  // Protocol lifecycle events from zwp_input_method_v1 / zwp_input_method_context_v1.
  void onActivate(bool appIdSynced = false);
  void onDeactivate();
  void onReset();
  void onSurroundingText(std::string_view text, uint32_t cursorBytes, uint32_t anchorBytes);
  void onContentType(uint32_t hint, uint32_t purpose);
  void onCommitState(uint32_t serial);

  // Grabbed keyboard events (already translated from xkbcommon by WaylandIm or supplied by tests).
  void onModifiers(uint32_t modsDepressed, uint32_t modsLatched, uint32_t modsLocked, uint32_t group,
                   bool capsLocked);
  void onKey(uint32_t time, uint32_t keycode, uint32_t sym, uint32_t mods, uint32_t state, bool keyRepeats);
  void onRepeatTimerTick();

  // FrontendSink
  bool wantsPreeditInPanel(Lang lang, bool pinyinRowSetting) const override;
  void applyUpdate(const PanelUpdate &update) override;
  void hideNotice() override;

 private:
  void cancelRepeat();
  void clearClientPreedit();
  void applyContentPolicy();
  void applyScope();
  void forwardSurroundingContext(bool allowStart = false);
  void invalidatePushedContext();

  SebTypeApp *app_ = nullptr;
  WaylandContextSink *sink_ = nullptr;
  Clock clock_;

  bool active_ = false;
  uint32_t serial_ = 0;
  std::string activeAppId_ = "wayland-unknown";

  uint32_t contentHint_ = 0;
  uint32_t contentPurpose_ = 0;
  wayland::ContentPolicy policy_{};

  std::string surroundingText_;
  uint32_t surroundingCursor_ = 0;
  uint32_t surroundingAnchor_ = 0;
  bool hasSurrounding_ = false;
  bool hasPushedContext_ = false;
  Lang lastContextLang_ = Lang::English;
  SurroundingContext lastContext_{};
  uint64_t contextPushCount_ = 0;

  std::unordered_set<uint32_t> forwardedKeys_;
  std::unordered_set<uint32_t> swallowedKeys_;

  int32_t repeatRate_ = 0;
  int32_t repeatDelay_ = 600;
  std::optional<uint32_t> repeatingKey_;
  uint32_t repeatSym_ = 0;
  uint32_t repeatMods_ = 0;
  uint32_t repeatTime_ = 0;
  uint32_t repeatPendingDelayMs_ = 0;

  bool clientPreeditVisible_ = false;
  wayland::PreeditPayload lastClientPreedit_{};
  std::chrono::steady_clock::time_point activatedAt_{};
  bool appIdSettledInSession_ = false;
  bool sessionUserOverride_ = false;
  uint32_t unsettledShiftSym_ = 0;
  std::chrono::steady_clock::time_point unsettledShiftAt_{};
  uint32_t pendingUnsettledShiftTapSym_ = 0;
};

// Live Wayland Input Method frontend connecting to KWin via WAYLAND_SOCKET / WAYLAND_DISPLAY.
class WaylandIm final : public WaylandContextSink {
 public:
  WaylandIm(SebTypeApp *app, sd_event *event, ui::PopupController *popupController = nullptr);
  ~WaylandIm() override;

  WaylandIm(const WaylandIm &) = delete;
  WaylandIm &operator=(const WaylandIm &) = delete;

  // Connects to Wayland if available (gracefully returns false in --headless or no display).
  bool start();
  void stop();

  bool connected() const { return display_ != nullptr; }
  bool hasInputMethod() const { return inputMethod_ != nullptr; }
  bool hasWindowManagement() const { return primaryPwm_ != nullptr || observerPwm_ != nullptr; }
  const std::string &activeAppId() const { return session_.activeAppId(); }

  ui::WaylandPopup *popup() const { return popup_.get(); }

  // WaylandContextSink
  void sendCommitString(uint32_t serial, const std::string &text) override;
  void sendPreeditStyling(uint32_t index, uint32_t length, uint32_t style) override;
  void sendPreeditCursor(int32_t index) override;
  void sendPreeditString(uint32_t serial, const std::string &text, const std::string &commitText) override;
  void sendDeleteSurroundingText(int32_t index, uint32_t length) override;
  void sendForwardKey(uint32_t serial, uint32_t time, uint32_t key, uint32_t state) override;
  void sendForwardModifiers(uint32_t serial, uint32_t modsDepressed, uint32_t modsLatched,
                            uint32_t modsLocked, uint32_t group) override;
  void armRepeatTimer(uint32_t delayMs) override;
  void disarmRepeatTimer() override;
  void onPopupUpdate(const PanelUpdate &update) override;
  void onPopupHide(bool immediate) override;
  void onPopupHideNotice() override;

 private:
  struct TrackedWindow {
    WaylandIm *owner = nullptr;
    uint64_t id = 0;
    bool fromObserver = false;
    org_kde_plasma_window *proxy = nullptr;
  };

  struct TrackedOutput {
    WaylandIm *owner = nullptr;
    uint32_t globalName = 0;
    wl_output *proxy = nullptr;
    int32_t modeWidth = 0;
    int32_t modeHeight = 0;
    int32_t transform = WL_OUTPUT_TRANSFORM_NORMAL;
    int32_t scale = 1;
  };

  void handlePrimaryDisconnect();
  void startObserverDisplay();
  void stopObserverDisplay();
  bool syncObserverDisplay();
  void cleanupContext(bool allowCommit);
  void cleanupXkb();
  void maybeCreatePopup();
  void registerPlasmaWindow(org_kde_plasma_window *win, bool fromObserver);
  void removePlasmaWindow(TrackedWindow *tw);
  void syncSessionActiveApp();
  void updateOutputWidth(TrackedOutput *out);
  uint32_t currentXkbMods() const;

  static int onRepeatTimeout(sd_event_source *src, uint64_t usec, void *userdata);

  // Registry listeners (primary + optional observer)
  static void onPrimaryGlobal(void *data, wl_registry *reg, uint32_t name, const char *iface, uint32_t version);
  static void onPrimaryGlobalRemove(void *data, wl_registry *reg, uint32_t name);
  static void onObserverGlobal(void *data, wl_registry *reg, uint32_t name, const char *iface, uint32_t version);
  static void onObserverGlobalRemove(void *data, wl_registry *reg, uint32_t name);

  // wl_output
  static void onOutputGeometry(void *data, wl_output *out, int32_t x, int32_t y, int32_t pw, int32_t ph,
                               int32_t subpixel, const char *make, const char *model, int32_t transform);
  static void onOutputMode(void *data, wl_output *out, uint32_t flags, int32_t width, int32_t height,
                           int32_t refresh);
  static void onOutputDone(void *data, wl_output *out);
  static void onOutputScale(void *data, wl_output *out, int32_t factor);
  static void onOutputName(void *data, wl_output *out, const char *name);
  static void onOutputDescription(void *data, wl_output *out, const char *desc);

  // zwp_input_method_v1
  static void onImActivate(void *data, zwp_input_method_v1 *im, zwp_input_method_context_v1 *ctx);
  static void onImDeactivate(void *data, zwp_input_method_v1 *im, zwp_input_method_context_v1 *ctx);

  // zwp_input_method_context_v1
  static void onCtxSurroundingText(void *data, zwp_input_method_context_v1 *ctx, const char *text, uint32_t cursor,
                                   uint32_t anchor);
  static void onCtxReset(void *data, zwp_input_method_context_v1 *ctx);
  static void onCtxContentType(void *data, zwp_input_method_context_v1 *ctx, uint32_t hint, uint32_t purpose);
  static void onCtxInvokeAction(void *data, zwp_input_method_context_v1 *ctx, uint32_t button, uint32_t index);
  static void onCtxCommitState(void *data, zwp_input_method_context_v1 *ctx, uint32_t serial);
  static void onCtxPreferredLanguage(void *data, zwp_input_method_context_v1 *ctx, const char *language);

  // wl_keyboard (grabbed)
  static void onKbKeymap(void *data, wl_keyboard *kb, uint32_t format, int32_t fd, uint32_t size);
  static void onKbEnter(void *data, wl_keyboard *kb, uint32_t serial, wl_surface *surface, wl_array *keys);
  static void onKbLeave(void *data, wl_keyboard *kb, uint32_t serial, wl_surface *surface);
  static void onKbKey(void *data, wl_keyboard *kb, uint32_t serial, uint32_t time, uint32_t key, uint32_t state);
  static void onKbModifiers(void *data, wl_keyboard *kb, uint32_t serial, uint32_t modsDepressed,
                            uint32_t modsLatched, uint32_t modsLocked, uint32_t group);
  static void onKbRepeatInfo(void *data, wl_keyboard *kb, int32_t rate, int32_t delay);

  // org_kde_plasma_window_management & org_kde_plasma_window
  static void onPwmWindow(void *data, org_kde_plasma_window_management *mgr, uint32_t id);
  static void onPwmWindowWithUuid(void *data, org_kde_plasma_window_management *mgr, uint32_t id, const char *uuid);
  static void onWinAppIdChanged(void *data, org_kde_plasma_window *win, const char *appId);
  static void onWinResourceNameChanged(void *data, org_kde_plasma_window *win, const char *resourceName);
  static void onWinStateChanged(void *data, org_kde_plasma_window *win, uint32_t flags);
  static void onWinUnmapped(void *data, org_kde_plasma_window *win);

  SebTypeApp *app_ = nullptr;
  sd_event *event_ = nullptr;
  ui::PopupController *popupController_ = nullptr;
  WaylandImSession session_;

  wl_display *display_ = nullptr;
  wl_registry *registry_ = nullptr;
  WaylandDisplaySource primaryLoop_;

  // Optional secondary observer display if KWin doesn't expose plasma_window_management on WAYLAND_SOCKET.
  wl_display *observerDisplay_ = nullptr;
  wl_registry *observerRegistry_ = nullptr;
  WaylandDisplaySource observerLoop_;

  wl_compositor *compositor_ = nullptr;
  wl_shm *shm_ = nullptr;
  wl_seat *seat_ = nullptr;
  zwp_input_method_v1 *inputMethod_ = nullptr;
  zwp_input_panel_v1 *inputPanel_ = nullptr;
  wp_viewporter *viewporter_ = nullptr;
  wp_fractional_scale_manager_v1 *fractionalScaleMgr_ = nullptr;
  org_kde_plasma_window_management *primaryPwm_ = nullptr;
  org_kde_plasma_window_management *observerPwm_ = nullptr;

  zwp_input_method_context_v1 *ctx_ = nullptr;
  wl_keyboard *grab_ = nullptr;
  uint32_t grabVersion_ = 1;

  xkb_context *xkbCtx_ = nullptr;
  xkb_keymap *xkbKeymap_ = nullptr;
  xkb_state *xkbState_ = nullptr;
  xkb_mod_index_t shiftIdx_ = XKB_MOD_INVALID;
  xkb_mod_index_t lockIdx_ = XKB_MOD_INVALID;
  xkb_mod_index_t ctrlIdx_ = XKB_MOD_INVALID;
  xkb_mod_index_t altIdx_ = XKB_MOD_INVALID;
  xkb_mod_index_t superIdx_ = XKB_MOD_INVALID;

  sd_event_source *repeatTimer_ = nullptr;
  uint64_t nextWindowId_ = 1;
  wayland::WindowFocusTracker focusTracker_;
  std::vector<std::unique_ptr<TrackedWindow>> windows_;
  std::vector<std::unique_ptr<TrackedOutput>> outputs_;
  std::unique_ptr<ui::WaylandPopup> popup_;
};

}  // namespace sebtype::daemon
