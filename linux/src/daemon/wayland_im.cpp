// SebType Apache-2.0 Wayland Input Method frontend (zwp_input_method_v1 + plasma-window-management).
// Written from scratch for SebType. Apache-2.0, SebType.
#include "wayland_im.h"

#include "ui/popup_controller.h"
#include "ui/wayland_popup.h"

#include "fractional-scale-v1-client-protocol.h"
#include "input-method-unstable-v1-client-protocol.h"
#include "plasma-window-management-client-protocol.h"
#include "text-input-unstable-v1-client-protocol.h"
#include "viewporter-client-protocol.h"

#include <xkbcommon/xkbcommon-keysyms.h>
#include <xkbcommon/xkbcommon-names.h>

#include <algorithm>
#include <cerrno>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <sys/mman.h>
#include <unistd.h>

namespace sebtype::daemon {

namespace wayland {

static_assert(kContentHintHiddenText == ZWP_TEXT_INPUT_V1_CONTENT_HINT_HIDDEN_TEXT);
static_assert(kContentHintSensitiveData == ZWP_TEXT_INPUT_V1_CONTENT_HINT_SENSITIVE_DATA);
static_assert(kContentPurposePassword == ZWP_TEXT_INPUT_V1_CONTENT_PURPOSE_PASSWORD);
static_assert(kPreeditStyleHighlight == ZWP_TEXT_INPUT_V1_PREEDIT_STYLE_HIGHLIGHT);
static_assert(kPreeditStyleUnderline == ZWP_TEXT_INPUT_V1_PREEDIT_STYLE_UNDERLINE);

ContentPolicy contentPolicyFromTextInput(uint32_t hint, uint32_t purpose) {
  if (purpose == kContentPurposePassword || purpose == kContentPurposePin || (hint & kContentHintHiddenText)) {
    return ContentPolicy{/*bypassIme=*/true, Field::Password, /*learning=*/false};
  }
  if (hint & kContentHintSensitiveData) {
    return ContentPolicy{/*bypassIme=*/false, Field::Text, /*learning=*/false};
  }
  return ContentPolicy{/*bypassIme=*/false, Field::Text, /*learning=*/true};
}

uint32_t utf8DeleteBytesBefore(std::string_view surroundingText, uint32_t cursorBytes, int deleteCodePoints) {
  if (deleteCodePoints <= 0 || surroundingText.empty() || cursorBytes == 0) return 0;
  size_t pos = std::min<size_t>(cursorBytes, surroundingText.size());
  const size_t start = pos;
  int remaining = deleteCodePoints;
  while (pos > 0 && remaining > 0) {
    --pos;
    // Skip UTF-8 continuation bytes (10xxxxxx).
    while (pos > 0 && (static_cast<unsigned char>(surroundingText[pos]) & 0xc0u) == 0x80u) {
      --pos;
    }
    --remaining;
  }
  return static_cast<uint32_t>(start - pos);
}

PreeditPayload buildPreeditPayload(const Preedit &preedit, std::string_view unfinished) {
  PreeditPayload out;
  uint32_t byteOffset = 0;
  for (const auto &seg : preedit.segments) {
    const uint32_t len = static_cast<uint32_t>(seg.text.size());
    out.text += seg.text;
    if (len > 0) {
      if (seg.underline) {
        out.styles.push_back({byteOffset, len, kPreeditStyleUnderline});
      }
      if (seg.highlight) {
        out.styles.push_back({byteOffset, len, kPreeditStyleHighlight});
      }
    }
    byteOffset += len;
  }
  out.commitText = std::string(unfinished);
  if (out.text.empty()) {
    out.cursorBytes = 0;
  } else if (preedit.cursor < 0) {
    out.cursorBytes = static_cast<int32_t>(out.text.size());
  } else {
    out.cursorBytes = static_cast<int32_t>(std::min<size_t>(static_cast<size_t>(preedit.cursor), out.text.size()));
  }
  return out;
}

std::string normalizeAppId(std::string_view appId, std::string_view resourceName) {
  std::string_view chosen = !appId.empty() ? appId : resourceName;
  if (chosen.ends_with(".desktop")) {
    chosen.remove_suffix(std::strlen(".desktop"));
  }
  if (chosen.empty()) return "wayland-unknown";
  return std::string(chosen);
}

}  // namespace wayland

// --- WaylandImSession ---

WaylandImSession::WaylandImSession(SebTypeApp *app, WaylandContextSink *sink) : app_(app), sink_(sink) {}

void WaylandImSession::setActiveAppId(const std::string &appId) {
  const std::string norm = wayland::normalizeAppId(appId);
  if (norm == activeAppId_) return;
  activeAppId_ = norm;
  if (active_ && app_) {
    app_->focusApp(activeAppId_);
  }
}

void WaylandImSession::setRepeatInfo(int32_t rate, int32_t delay) {
  repeatRate_ = std::max<int32_t>(0, rate);
  repeatDelay_ = std::max<int32_t>(0, delay);
}

void WaylandImSession::onActivate() {
  if (active_) onDeactivate();
  active_ = true;
  serial_ = 0;
  contentHint_ = 0;
  contentPurpose_ = 0;
  policy_ = {};
  surroundingText_.clear();
  surroundingCursor_ = 0;
  surroundingAnchor_ = 0;
  forwardedKeys_.clear();
  swallowedKeys_.clear();
  clientPreeditVisible_ = false;
  lastClientPreedit_.clear();
  lastClientCommit_.clear();
  cancelRepeat();

  if (app_) {
    app_->setActiveFrontend(this);
    app_->focusApp(activeAppId_);
    app_->core().setField(policy_.field, policy_.learning);
    app_->updateStatus();
  }
}

void WaylandImSession::onDeactivate() {
  if (!active_) return;
  cancelRepeat();
  if (sink_) sink_->onPopupHide(/*immediate=*/true);

  if (app_) {
    const bool inPanel = wantsPreeditInPanel(app_->core().language(), app_->core().settings().pinyinRow);
    if (inPanel) {
      app_->core().focusOut();
      (void)app_->core().takeCommit();  // KWin already blurred the client surface
    } else {
      app_->core().clear();
    }
    app_->clearActiveFrontend(this);
  }

  active_ = false;
  forwardedKeys_.clear();
  swallowedKeys_.clear();
  surroundingText_.clear();
  surroundingCursor_ = 0;
  surroundingAnchor_ = 0;
  clientPreeditVisible_ = false;
  lastClientPreedit_.clear();
  lastClientCommit_.clear();
}

void WaylandImSession::onReset() {
  if (!active_) return;
  cancelRepeat();
  if (app_) {
    const bool inPanel = wantsPreeditInPanel(app_->core().language(), app_->core().settings().pinyinRow);
    if (inPanel) {
      app_->core().focusOut();
      const std::string commit = app_->core().takeCommit();
      if (!commit.empty() && sink_) {
        clearClientPreedit();
        sink_->sendCommitString(serial_, commit);
      }
    } else {
      app_->core().clear();
    }
  }
  clearClientPreedit();
  if (sink_) sink_->onPopupHide(/*immediate=*/true);
}

void WaylandImSession::onSurroundingText(std::string_view text, uint32_t cursorBytes, uint32_t anchorBytes) {
  surroundingText_.assign(text);
  surroundingCursor_ = cursorBytes;
  surroundingAnchor_ = anchorBytes;
}

void WaylandImSession::onContentType(uint32_t hint, uint32_t purpose) {
  contentHint_ = hint;
  contentPurpose_ = purpose;
}

void WaylandImSession::onCommitState(uint32_t serial) {
  serial_ = serial;
  applyContentPolicy();
}

void WaylandImSession::applyContentPolicy() {
  const wayland::ContentPolicy next = wayland::contentPolicyFromTextInput(contentHint_, contentPurpose_);
  const bool changed = (next != policy_);
  policy_ = next;
  if (!active_ || !app_) return;
  app_->core().setField(policy_.field, policy_.learning);
  if (policy_.bypassIme && changed) {
    cancelRepeat();
    app_->core().clear();
    clearClientPreedit();
    if (sink_) sink_->onPopupHide(/*immediate=*/true);
  }
}

void WaylandImSession::onModifiers(uint32_t modsDepressed, uint32_t modsLatched, uint32_t modsLocked, uint32_t group,
                                   bool capsLocked) {
  if (!active_) return;
  if (app_) {
    app_->core().setCapsLock(capsLocked);
    app_->updateStatus();
  }
  if (sink_) {
    sink_->sendForwardModifiers(serial_, modsDepressed, modsLatched, modsLocked, group);
  }
}

void WaylandImSession::onKey(uint32_t time, uint32_t keycode, uint32_t sym, uint32_t mods, uint32_t state,
                             bool keyRepeats) {
  if (!active_ || !app_ || !sink_) return;

  const bool pressed = (state == wayland::kKeyStatePressed);
  const bool released = (state == wayland::kKeyStateReleased);
  if (!pressed && !released) return;

  if (policy_.bypassIme) {
    cancelRepeat();
    if (pressed) {
      forwardedKeys_.insert(keycode);
    } else {
      forwardedKeys_.erase(keycode);
      swallowedKeys_.erase(keycode);
    }
    sink_->sendForwardKey(serial_, time, keycode, state);
    return;
  }

  if (pressed) {
    cancelRepeat();
    if (sym == XKB_KEY_BackSpace && (mods & mod::Ctrl) && !surroundingText_.empty()) {
      const size_t clamped = std::min<size_t>(surroundingCursor_, surroundingText_.size());
      app_->core().setContext(surroundingText_.substr(0, clamped), {}, surroundingAnchor_ != surroundingCursor_);
    }

    const Key k{sym, mods, /*release=*/false};
    const bool taken = app_->processKey(k, this);
    if (taken) {
      swallowedKeys_.insert(keycode);
      if (repeatRate_ > 0 && keyRepeats) {
        repeatingKey_ = keycode;
        repeatSym_ = sym;
        repeatMods_ = mods;
        sink_->armRepeatTimer(static_cast<uint32_t>(std::max<int32_t>(1, repeatDelay_)));
      }
    } else {
      forwardedKeys_.insert(keycode);
      sink_->sendForwardKey(serial_, time, keycode, wayland::kKeyStatePressed);
    }
    return;
  }

  // Key release.
  if (repeatingKey_.has_value() && *repeatingKey_ == keycode) {
    cancelRepeat();
  }

  const Key k{sym, mods, /*release=*/true};
  (void)app_->processKey(k, this);

  // Critical invariant: if press was forwarded to the client, ALWAYS forward the matching release
  // even when Core::key(release) returned true (e.g. bare Shift tap!), so Shift never gets stuck.
  if (forwardedKeys_.erase(keycode) > 0) {
    sink_->sendForwardKey(serial_, time, keycode, wayland::kKeyStateReleased);
  } else if (swallowedKeys_.erase(keycode) > 0) {
    // Swallowed on press -> swallow matching release.
  } else {
    // Key pressed before focus entered this context -> forward release to avoid stuck keys.
    sink_->sendForwardKey(serial_, time, keycode, wayland::kKeyStateReleased);
  }
}

void WaylandImSession::onRepeatTimerTick() {
  if (!active_ || policy_.bypassIme || !repeatingKey_.has_value() || !app_ || !sink_) {
    cancelRepeat();
    return;
  }
  const Key k{repeatSym_, repeatMods_, /*release=*/false};
  const bool taken = app_->processKey(k, this);
  if (!taken || !active_ || policy_.bypassIme || !repeatingKey_.has_value() || repeatRate_ <= 0) {
    cancelRepeat();
    return;
  }
  const uint32_t intervalMs = static_cast<uint32_t>(std::max<int32_t>(1, 1000 / repeatRate_));
  sink_->armRepeatTimer(intervalMs);
}

void WaylandImSession::cancelRepeat() {
  if (repeatingKey_.has_value()) {
    repeatingKey_.reset();
    if (sink_) sink_->disarmRepeatTimer();
  }
}

void WaylandImSession::clearClientPreedit() {
  if (!clientPreeditVisible_ && lastClientPreedit_.empty()) return;
  clientPreeditVisible_ = false;
  lastClientPreedit_.clear();
  lastClientCommit_.clear();
  if (sink_) {
    sink_->sendPreeditString(serial_, "", "");
  }
}

bool WaylandImSession::wantsPreeditInPanel(Lang lang, bool pinyinRowSetting) const {
  return lang == Lang::Chinese && pinyinRowSetting;
}

void WaylandImSession::applyUpdate(const PanelUpdate &u) {
  if (!active_ || !sink_) return;

  if (u.deleteBefore > 0) {
    const uint32_t delBytes =
        wayland::utf8DeleteBytesBefore(surroundingText_, surroundingCursor_, u.deleteBefore);
    if (delBytes > 0) {
      sink_->sendDeleteSurroundingText(-static_cast<int32_t>(delBytes), delBytes);
      // Adjust local surrounding snapshot so sequential edits stay consistent until next surrounding_text.
      const size_t clamped = std::min<size_t>(surroundingCursor_, surroundingText_.size());
      const size_t start = clamped >= delBytes ? clamped - delBytes : 0;
      surroundingText_.erase(start, clamped - start);
      surroundingCursor_ = static_cast<uint32_t>(start);
      surroundingAnchor_ = surroundingCursor_;
    }
  }

  if (!u.commit.empty()) {
    if (clientPreeditVisible_) clearClientPreedit();
    sink_->sendCommitString(serial_, u.commit);
  }

  if (u.preeditInPanel) {
    if (clientPreeditVisible_) clearClientPreedit();
  } else {
    const wayland::PreeditPayload payload = wayland::buildPreeditPayload(u.preedit, u.unfinished);
    if (payload.text.empty()) {
      clearClientPreedit();
    } else if (!clientPreeditVisible_ || payload.text != lastClientPreedit_ ||
               payload.commitText != lastClientCommit_) {
      for (const auto &span : payload.styles) {
        sink_->sendPreeditStyling(span.index, span.length, span.style);
      }
      sink_->sendPreeditCursor(payload.cursorBytes);
      sink_->sendPreeditString(serial_, payload.text, payload.commitText);
      clientPreeditVisible_ = true;
      lastClientPreedit_ = payload.text;
      lastClientCommit_ = payload.commitText;
    }
  }

  if (!u.holdPanel) {
    sink_->onPopupUpdate(u);
  }
}

void WaylandImSession::hideNotice() {
  if (sink_) sink_->onPopupHideNotice();
}

// --- Live WaylandIm backend ---

namespace {

void noopShowDesktop(void *, org_kde_plasma_window_management *, uint32_t) {}
void noopStackingOrder(void *, org_kde_plasma_window_management *, wl_array *) {}
void noopStackingUuid(void *, org_kde_plasma_window_management *, const char *) {}
void noopStackingOrder2(void *, org_kde_plasma_window_management *) {}

void noopWinTitle(void *, org_kde_plasma_window *, const char *) {}
void noopWinVdesk(void *, org_kde_plasma_window *, int32_t) {}
void noopWinThemedIcon(void *, org_kde_plasma_window *, const char *) {}
void noopWinEmpty(void *, org_kde_plasma_window *) {}
void noopWinParent(void *, org_kde_plasma_window *, org_kde_plasma_window *) {}
void noopWinGeometry(void *, org_kde_plasma_window *, int32_t, int32_t, uint32_t, uint32_t) {}
void noopWinPid(void *, org_kde_plasma_window *, uint32_t) {}
void noopWinStr(void *, org_kde_plasma_window *, const char *) {}
void noopWinAppMenu(void *, org_kde_plasma_window *, const char *, const char *) {}

}  // namespace

WaylandIm::WaylandIm(SebTypeApp *app, sd_event *event, ui::PopupController *popupController)
    : app_(app), event_(event), popupController_(popupController), session_(app, this) {}

WaylandIm::~WaylandIm() { stop(); }

bool WaylandIm::start() {
  if (!app_ || !event_) return false;
  if (app_->options().headless) return false;

  const char *wlSocket = std::getenv("WAYLAND_SOCKET");
  const char *wlDisplay = std::getenv("WAYLAND_DISPLAY");
  const bool hadWlSocket = (wlSocket && *wlSocket);
  const bool hadWlDisplay = (wlDisplay && *wlDisplay);
  if (!hadWlSocket && !hadWlDisplay) {
    return false;
  }

  xkbCtx_ = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
  if (!xkbCtx_) {
    std::fprintf(stderr, "sebtype-im: xkb_context_new failed\n");
    return false;
  }

  display_ = wl_display_connect(nullptr);
  if (!display_) {
    std::fprintf(stderr, "sebtype-im: wl_display_connect failed; running without Wayland IM\n");
    cleanupXkb();
    return false;
  }

  static const wl_registry_listener primaryReg = {
      &WaylandIm::onPrimaryGlobal,
      &WaylandIm::onPrimaryGlobalRemove,
  };
  registry_ = wl_display_get_registry(display_);
  wl_registry_add_listener(registry_, &primaryReg, this);
  wl_display_roundtrip(display_);

  if (!attachDisplayLoop(primaryLoop_, display_, /*isPrimary=*/true)) {
    stop();
    return false;
  }

  // If KWin filtered org_kde_plasma_window_management from WAYLAND_SOCKET, try secondary observer display.
  if (!primaryPwm_ && hadWlSocket && hadWlDisplay) {
    startObserverDisplay();
  }

  maybeCreatePopup();

  app_->addDebugInfoContributor([this](std::ostringstream &out) {
    out << "wayland_connected=" << (display_ ? "true" : "false") << "\n"
        << "wayland_input_method=" << (inputMethod_ ? "true" : "false") << "\n"
        << "wayland_window_mgmt=" << (hasWindowManagement() ? "true" : "false") << "\n"
        << "wayland_active=" << (session_.isActive() ? "true" : "false") << "\n"
        << "wayland_app_id=" << session_.activeAppId() << "\n";
  });

  return true;
}

void WaylandIm::stop() {
  cleanupContext();

  if (popupController_ && popup_) {
    popupController_->setWaylandPopup(nullptr);
  }
  popup_.reset();

  if (repeatTimer_) {
    sd_event_source_unref(repeatTimer_);
    repeatTimer_ = nullptr;
  }

  for (auto &w : windows_) {
    if (w && w->proxy) org_kde_plasma_window_destroy(w->proxy);
  }
  windows_.clear();

  stopObserverDisplay();
  detachDisplayLoop(primaryLoop_);

  if (primaryPwm_) {
    org_kde_plasma_window_management_destroy(primaryPwm_);
    primaryPwm_ = nullptr;
  }
  if (fractionalScaleMgr_) {
    wp_fractional_scale_manager_v1_destroy(fractionalScaleMgr_);
    fractionalScaleMgr_ = nullptr;
  }
  if (viewporter_) {
    wp_viewporter_destroy(viewporter_);
    viewporter_ = nullptr;
  }
  if (inputPanel_) {
    zwp_input_panel_v1_destroy(inputPanel_);
    inputPanel_ = nullptr;
  }
  if (inputMethod_) {
    zwp_input_method_v1_destroy(inputMethod_);
    inputMethod_ = nullptr;
  }
  if (seat_) {
    wl_seat_destroy(seat_);
    seat_ = nullptr;
  }
  if (shm_) {
    wl_shm_destroy(shm_);
    shm_ = nullptr;
  }
  if (compositor_) {
    wl_compositor_destroy(compositor_);
    compositor_ = nullptr;
  }
  if (registry_) {
    wl_registry_destroy(registry_);
    registry_ = nullptr;
  }
  if (display_) {
    wl_display_disconnect(display_);
    display_ = nullptr;
  }
  cleanupXkb();
}

void WaylandIm::cleanupXkb() {
  if (xkbState_) {
    xkb_state_unref(xkbState_);
    xkbState_ = nullptr;
  }
  if (xkbKeymap_) {
    xkb_keymap_unref(xkbKeymap_);
    xkbKeymap_ = nullptr;
  }
  if (xkbCtx_) {
    xkb_context_unref(xkbCtx_);
    xkbCtx_ = nullptr;
  }
}

void WaylandIm::cleanupContext() {
  session_.onDeactivate();
  if (grab_) {
    wl_keyboard_destroy(grab_);
    grab_ = nullptr;
  }
  if (ctx_) {
    zwp_input_method_context_v1_destroy(ctx_);
    ctx_ = nullptr;
  }
}

bool WaylandIm::attachDisplayLoop(DisplayLoop &loop, wl_display *display, bool isPrimary) {
  loop.owner = this;
  loop.display = display;
  loop.isPrimary = isPrimary;
  loop.readPrepared = false;
  const int fd = wl_display_get_fd(display);
  if (fd < 0) return false;
  int r = sd_event_add_io(event_, &loop.ioSource, fd, EPOLLIN | EPOLLHUP | EPOLLERR, &WaylandIm::onDisplayIo, &loop);
  if (r < 0) return false;
  r = sd_event_source_set_prepare(loop.ioSource, &WaylandIm::onDisplayPrepare);
  if (r < 0) {
    sd_event_source_unref(loop.ioSource);
    loop.ioSource = nullptr;
    return false;
  }
  return true;
}

void WaylandIm::detachDisplayLoop(DisplayLoop &loop) {
  if (loop.readPrepared && loop.display) {
    wl_display_cancel_read(loop.display);
    loop.readPrepared = false;
  }
  if (loop.ioSource) {
    sd_event_source_unref(loop.ioSource);
    loop.ioSource = nullptr;
  }
  loop.display = nullptr;
}

int WaylandIm::onDisplayPrepare(sd_event_source *src, void *userdata) {
  auto *loop = static_cast<DisplayLoop *>(userdata);
  if (!loop || !loop->display) return 0;

  while (wl_display_prepare_read(loop->display) != 0) {
    if (wl_display_dispatch_pending(loop->display) < 0) {
      if (loop->isPrimary) loop->owner->handlePrimaryDisconnect();
      else loop->owner->stopObserverDisplay();
      return 0;
    }
  }
  loop->readPrepared = true;

  uint32_t events = EPOLLIN | EPOLLHUP | EPOLLERR;
  if (wl_display_flush(loop->display) < 0) {
    if (errno == EAGAIN) {
      events |= EPOLLOUT;
    } else {
      wl_display_cancel_read(loop->display);
      loop->readPrepared = false;
      if (loop->isPrimary) loop->owner->handlePrimaryDisconnect();
      else loop->owner->stopObserverDisplay();
      return 0;
    }
  }
  sd_event_source_set_io_events(src, events);
  return 0;
}

int WaylandIm::onDisplayIo(sd_event_source *, int, uint32_t revents, void *userdata) {
  auto *loop = static_cast<DisplayLoop *>(userdata);
  if (!loop || !loop->display) return 0;

  if (revents & (EPOLLHUP | EPOLLERR)) {
    if (loop->readPrepared) {
      wl_display_cancel_read(loop->display);
      loop->readPrepared = false;
    }
    if (loop->isPrimary) loop->owner->handlePrimaryDisconnect();
    else loop->owner->stopObserverDisplay();
    return 0;
  }

  if (revents & EPOLLIN) {
    if (loop->readPrepared) {
      loop->readPrepared = false;
      if (wl_display_read_events(loop->display) < 0) {
        if (loop->isPrimary) loop->owner->handlePrimaryDisconnect();
        else loop->owner->stopObserverDisplay();
        return 0;
      }
    }
    if (wl_display_dispatch_pending(loop->display) < 0) {
      if (loop->isPrimary) loop->owner->handlePrimaryDisconnect();
      else loop->owner->stopObserverDisplay();
      return 0;
    }
  } else if (loop->readPrepared) {
    wl_display_cancel_read(loop->display);
    loop->readPrepared = false;
  }

  if (revents & EPOLLOUT) {
    if (wl_display_flush(loop->display) < 0 && errno != EAGAIN) {
      if (loop->isPrimary) loop->owner->handlePrimaryDisconnect();
      else loop->owner->stopObserverDisplay();
      return 0;
    }
  }
  return 0;
}

void WaylandIm::handlePrimaryDisconnect() {
  detachDisplayLoop(primaryLoop_);
  cleanupContext();
  if (app_ && app_->options().kwinManaged) {
    app_->requestQuit();
  }
}

void WaylandIm::startObserverDisplay() {
  const char *wlDisplay = std::getenv("WAYLAND_DISPLAY");
  if (!wlDisplay || !*wlDisplay) return;
  observerDisplay_ = wl_display_connect(wlDisplay);
  if (!observerDisplay_) return;
  static const wl_registry_listener obsReg = {
      &WaylandIm::onObserverGlobal,
      &WaylandIm::onObserverGlobalRemove,
  };
  observerRegistry_ = wl_display_get_registry(observerDisplay_);
  wl_registry_add_listener(observerRegistry_, &obsReg, this);
  wl_display_roundtrip(observerDisplay_);
  if (!observerPwm_) {
    stopObserverDisplay();
    return;
  }
  if (!attachDisplayLoop(observerLoop_, observerDisplay_, /*isPrimary=*/false)) {
    stopObserverDisplay();
  }
}

void WaylandIm::stopObserverDisplay() {
  detachDisplayLoop(observerLoop_);
  if (observerPwm_) {
    org_kde_plasma_window_management_destroy(observerPwm_);
    observerPwm_ = nullptr;
  }
  if (observerRegistry_) {
    wl_registry_destroy(observerRegistry_);
    observerRegistry_ = nullptr;
  }
  if (observerDisplay_) {
    wl_display_disconnect(observerDisplay_);
    observerDisplay_ = nullptr;
  }
}

void WaylandIm::maybeCreatePopup() {
  if (popup_ || !display_ || !compositor_ || !shm_ || !inputPanel_) return;
  popup_ = std::make_unique<ui::WaylandPopup>(display_, compositor_, shm_, inputPanel_, viewporter_,
                                              fractionalScaleMgr_, seat_);
  if (popupController_) {
    popupController_->setWaylandPopup(popup_.get());
  }
}

void WaylandIm::onPrimaryGlobal(void *data, wl_registry *reg, uint32_t name, const char *iface, uint32_t version) {
  auto *self = static_cast<WaylandIm *>(data);
  if (std::strcmp(iface, wl_compositor_interface.name) == 0) {
    self->compositor_ = static_cast<wl_compositor *>(
        wl_registry_bind(reg, name, &wl_compositor_interface, std::min<uint32_t>(version, 6u)));
  } else if (std::strcmp(iface, wl_shm_interface.name) == 0) {
    self->shm_ = static_cast<wl_shm *>(wl_registry_bind(reg, name, &wl_shm_interface, 1u));
  } else if (std::strcmp(iface, wl_seat_interface.name) == 0) {
    self->seat_ = static_cast<wl_seat *>(
        wl_registry_bind(reg, name, &wl_seat_interface, std::min<uint32_t>(version, 8u)));
  } else if (std::strcmp(iface, zwp_input_method_v1_interface.name) == 0) {
    self->inputMethod_ = static_cast<zwp_input_method_v1 *>(
        wl_registry_bind(reg, name, &zwp_input_method_v1_interface, 1u));
    static const zwp_input_method_v1_listener kImListener = {
        &WaylandIm::onImActivate,
        &WaylandIm::onImDeactivate,
    };
    zwp_input_method_v1_add_listener(self->inputMethod_, &kImListener, self);
  } else if (std::strcmp(iface, zwp_input_panel_v1_interface.name) == 0) {
    self->inputPanel_ = static_cast<zwp_input_panel_v1 *>(
        wl_registry_bind(reg, name, &zwp_input_panel_v1_interface, 1u));
  } else if (std::strcmp(iface, wp_viewporter_interface.name) == 0) {
    self->viewporter_ = static_cast<wp_viewporter *>(
        wl_registry_bind(reg, name, &wp_viewporter_interface, 1u));
  } else if (std::strcmp(iface, wp_fractional_scale_manager_v1_interface.name) == 0) {
    self->fractionalScaleMgr_ = static_cast<wp_fractional_scale_manager_v1 *>(
        wl_registry_bind(reg, name, &wp_fractional_scale_manager_v1_interface, 1u));
  } else if (std::strcmp(iface, org_kde_plasma_window_management_interface.name) == 0) {
    const uint32_t bindVer = std::min<uint32_t>(version, 16u);
    self->primaryPwm_ = static_cast<org_kde_plasma_window_management *>(
        wl_registry_bind(reg, name, &org_kde_plasma_window_management_interface, bindVer));
    static const org_kde_plasma_window_management_listener kPwmListener = {
        &noopShowDesktop,
        &WaylandIm::onPwmWindow,
        &noopStackingOrder,
        &noopStackingUuid,
        &WaylandIm::onPwmWindowWithUuid,
        &noopStackingOrder2,
    };
    org_kde_plasma_window_management_add_listener(self->primaryPwm_, &kPwmListener, self);
  }
}

void WaylandIm::onPrimaryGlobalRemove(void *, wl_registry *, uint32_t) {}

void WaylandIm::onObserverGlobal(void *data, wl_registry *reg, uint32_t name, const char *iface, uint32_t version) {
  auto *self = static_cast<WaylandIm *>(data);
  if (std::strcmp(iface, org_kde_plasma_window_management_interface.name) == 0 && !self->observerPwm_) {
    const uint32_t bindVer = std::min<uint32_t>(version, 16u);
    self->observerPwm_ = static_cast<org_kde_plasma_window_management *>(
        wl_registry_bind(reg, name, &org_kde_plasma_window_management_interface, bindVer));
    static const org_kde_plasma_window_management_listener kPwmListener = {
        &noopShowDesktop,
        &WaylandIm::onPwmWindow,
        &noopStackingOrder,
        &noopStackingUuid,
        &WaylandIm::onPwmWindowWithUuid,
        &noopStackingOrder2,
    };
    org_kde_plasma_window_management_add_listener(self->observerPwm_, &kPwmListener, self);
  }
}

void WaylandIm::onObserverGlobalRemove(void *, wl_registry *, uint32_t) {}

void WaylandIm::onImActivate(void *data, zwp_input_method_v1 *, zwp_input_method_context_v1 *ctx) {
  auto *self = static_cast<WaylandIm *>(data);
  self->cleanupContext();
  self->ctx_ = ctx;

  static const zwp_input_method_context_v1_listener kCtxListener = {
      &WaylandIm::onCtxSurroundingText,
      &WaylandIm::onCtxReset,
      &WaylandIm::onCtxContentType,
      &WaylandIm::onCtxInvokeAction,
      &WaylandIm::onCtxCommitState,
      &WaylandIm::onCtxPreferredLanguage,
  };
  zwp_input_method_context_v1_add_listener(self->ctx_, &kCtxListener, self);

  // Advertise standard 4-entry modifiers map in case keysym requests are ever used.
  static constexpr char kModsMap[] = "Shift\0Control\0Mod1\0Mod4";
  wl_array modsArr;
  modsArr.size = sizeof(kModsMap);
  modsArr.alloc = sizeof(kModsMap);
  modsArr.data = const_cast<char *>(kModsMap);
  zwp_input_method_context_v1_modifiers_map(self->ctx_, &modsArr);

  self->grab_ = zwp_input_method_context_v1_grab_keyboard(self->ctx_);
  if (self->grab_) {
    self->grabVersion_ = wl_proxy_get_version(reinterpret_cast<wl_proxy *>(self->grab_));
    static const wl_keyboard_listener kKbListener = {
        &WaylandIm::onKbKeymap,
        &WaylandIm::onKbEnter,
        &WaylandIm::onKbLeave,
        &WaylandIm::onKbKey,
        &WaylandIm::onKbModifiers,
        &WaylandIm::onKbRepeatInfo,
    };
    wl_keyboard_add_listener(self->grab_, &kKbListener, self);
  }

  self->session_.onActivate();
}

void WaylandIm::onImDeactivate(void *data, zwp_input_method_v1 *, zwp_input_method_context_v1 *ctx) {
  auto *self = static_cast<WaylandIm *>(data);
  if (self->ctx_ == ctx) {
    self->cleanupContext();
  } else if (ctx) {
    zwp_input_method_context_v1_destroy(ctx);
  }
}

void WaylandIm::onCtxSurroundingText(void *data, zwp_input_method_context_v1 *ctx, const char *text, uint32_t cursor,
                                     uint32_t anchor) {
  auto *self = static_cast<WaylandIm *>(data);
  if (self->ctx_ != ctx) return;
  self->session_.onSurroundingText(text ? text : "", cursor, anchor);
}

void WaylandIm::onCtxReset(void *data, zwp_input_method_context_v1 *ctx) {
  auto *self = static_cast<WaylandIm *>(data);
  if (self->ctx_ != ctx) return;
  self->session_.onReset();
}

void WaylandIm::onCtxContentType(void *data, zwp_input_method_context_v1 *ctx, uint32_t hint, uint32_t purpose) {
  auto *self = static_cast<WaylandIm *>(data);
  if (self->ctx_ != ctx) return;
  self->session_.onContentType(hint, purpose);
}

void WaylandIm::onCtxInvokeAction(void *, zwp_input_method_context_v1 *, uint32_t, uint32_t) {}

void WaylandIm::onCtxCommitState(void *data, zwp_input_method_context_v1 *ctx, uint32_t serial) {
  auto *self = static_cast<WaylandIm *>(data);
  if (self->ctx_ != ctx) return;
  self->session_.onCommitState(serial);
}

void WaylandIm::onCtxPreferredLanguage(void *, zwp_input_method_context_v1 *, const char *) {}

void WaylandIm::onKbKeymap(void *data, wl_keyboard *, uint32_t format, int32_t fd, uint32_t size) {
  auto *self = static_cast<WaylandIm *>(data);
  if (fd < 0) return;
  if (format != WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1 || size == 0 || !self->xkbCtx_) {
    ::close(fd);
    return;
  }

  void *mapped = ::mmap(nullptr, size, PROT_READ, MAP_PRIVATE, fd, 0);
  ::close(fd);
  if (mapped == MAP_FAILED) return;

  xkb_keymap *km = xkb_keymap_new_from_string(self->xkbCtx_, static_cast<const char *>(mapped),
                                              XKB_KEYMAP_FORMAT_TEXT_V1, XKB_KEYMAP_COMPILE_NO_FLAGS);
  ::munmap(mapped, size);
  if (!km) return;

  xkb_state *st = xkb_state_new(km);
  if (!st) {
    xkb_keymap_unref(km);
    return;
  }

  if (self->xkbState_) xkb_state_unref(self->xkbState_);
  if (self->xkbKeymap_) xkb_keymap_unref(self->xkbKeymap_);
  self->xkbKeymap_ = km;
  self->xkbState_ = st;

  self->shiftIdx_ = xkb_keymap_mod_get_index(km, XKB_MOD_NAME_SHIFT);
  self->lockIdx_ = xkb_keymap_mod_get_index(km, XKB_MOD_NAME_CAPS);
  self->ctrlIdx_ = xkb_keymap_mod_get_index(km, XKB_MOD_NAME_CTRL);
  self->altIdx_ = xkb_keymap_mod_get_index(km, XKB_MOD_NAME_ALT);
  self->superIdx_ = xkb_keymap_mod_get_index(km, XKB_MOD_NAME_LOGO);
}

void WaylandIm::onKbEnter(void *, wl_keyboard *, uint32_t, wl_surface *, wl_array *) {}
void WaylandIm::onKbLeave(void *, wl_keyboard *, uint32_t, wl_surface *) {}

uint32_t WaylandIm::currentXkbMods() const {
  if (!xkbState_) return 0;
  uint32_t mods = 0;
  auto active = [&](xkb_mod_index_t idx, xkb_state_component comp) {
    return idx != XKB_MOD_INVALID && xkb_state_mod_index_is_active(xkbState_, idx, comp) > 0;
  };
  if (active(shiftIdx_, XKB_STATE_MODS_EFFECTIVE)) mods |= mod::Shift;
  if (active(lockIdx_, XKB_STATE_MODS_LOCKED)) mods |= mod::Lock;
  if (active(ctrlIdx_, XKB_STATE_MODS_EFFECTIVE)) mods |= mod::Ctrl;
  if (active(altIdx_, XKB_STATE_MODS_EFFECTIVE)) mods |= mod::Alt;
  if (active(superIdx_, XKB_STATE_MODS_EFFECTIVE)) mods |= mod::Super;
  return mods;
}

void WaylandIm::onKbKey(void *data, wl_keyboard *, uint32_t, uint32_t time, uint32_t key, uint32_t state) {
  auto *self = static_cast<WaylandIm *>(data);
  if (!self->ctx_) return;
  if (!self->xkbState_ || !self->xkbKeymap_) {
    self->sendForwardKey(self->session_.serial(), time, key, state);
    return;
  }

  const xkb_keycode_t xkbCode = key + 8u;
  const uint32_t sym = xkb_state_key_get_one_sym(self->xkbState_, xkbCode);
  const uint32_t mods = self->currentXkbMods();
  const bool repeats = xkb_keymap_key_repeats(self->xkbKeymap_, xkbCode) != 0;
  self->session_.onKey(time, key, sym, mods, state, repeats);
}

void WaylandIm::onKbModifiers(void *data, wl_keyboard *, uint32_t, uint32_t modsDepressed, uint32_t modsLatched,
                              uint32_t modsLocked, uint32_t group) {
  auto *self = static_cast<WaylandIm *>(data);
  bool capsLocked = false;
  if (self->xkbState_) {
    xkb_state_update_mask(self->xkbState_, modsDepressed, modsLatched, modsLocked, 0, 0, group);
    if (self->lockIdx_ != XKB_MOD_INVALID) {
      capsLocked = xkb_state_mod_index_is_active(self->xkbState_, self->lockIdx_, XKB_STATE_MODS_LOCKED) > 0;
    }
  }
  self->session_.onModifiers(modsDepressed, modsLatched, modsLocked, group, capsLocked);
}

void WaylandIm::onKbRepeatInfo(void *data, wl_keyboard *, int32_t rate, int32_t delay) {
  auto *self = static_cast<WaylandIm *>(data);
  self->session_.setRepeatInfo(rate, delay);
}

// --- org_kde_plasma_window_management ---

void WaylandIm::onPwmWindow(void *data, org_kde_plasma_window_management *mgr, uint32_t id) {
  auto *self = static_cast<WaylandIm *>(data);
  if (wl_proxy_get_version(reinterpret_cast<wl_proxy *>(mgr)) >= 13u) return;
  org_kde_plasma_window *win = org_kde_plasma_window_management_get_window(mgr, id);
  if (win) self->registerPlasmaWindow(win);
}

void WaylandIm::onPwmWindowWithUuid(void *data, org_kde_plasma_window_management *mgr, uint32_t, const char *uuid) {
  auto *self = static_cast<WaylandIm *>(data);
  if (!uuid || !*uuid) return;
  org_kde_plasma_window *win = org_kde_plasma_window_management_get_window_by_uuid(mgr, uuid);
  if (win) self->registerPlasmaWindow(win);
}

void WaylandIm::registerPlasmaWindow(org_kde_plasma_window *win) {
  auto tw = std::make_unique<TrackedWindow>();
  tw->owner = this;
  tw->proxy = win;
  TrackedWindow *raw = tw.get();
  windows_.push_back(std::move(tw));

  static const org_kde_plasma_window_listener kWinListener = {
      &noopWinTitle,
      &WaylandIm::onWinAppIdChanged,
      &WaylandIm::onWinStateChanged,
      &noopWinVdesk,
      &noopWinThemedIcon,
      &WaylandIm::onWinUnmapped,
      &noopWinEmpty,
      &noopWinParent,
      &noopWinGeometry,
      &noopWinEmpty,
      &noopWinPid,
      &noopWinStr,
      &noopWinStr,
      &noopWinAppMenu,
      &noopWinStr,
      &noopWinStr,
      &WaylandIm::onWinResourceNameChanged,
      &noopWinGeometry,
      &noopWinEmpty,
  };
  org_kde_plasma_window_add_listener(win, &kWinListener, raw);
}

void WaylandIm::removePlasmaWindow(TrackedWindow *tw) {
  auto it = std::ranges::find_if(windows_, [tw](const auto &p) { return p.get() == tw; });
  if (it != windows_.end()) {
    if ((*it)->proxy) org_kde_plasma_window_destroy((*it)->proxy);
    windows_.erase(it);
    recomputeActiveApp();
  }
}

void WaylandIm::recomputeActiveApp() {
  for (const auto &w : windows_) {
    if (w && (w->state & ORG_KDE_PLASMA_WINDOW_MANAGEMENT_STATE_ACTIVE)) {
      session_.setActiveAppId(wayland::normalizeAppId(w->appId, w->resourceName));
      return;
    }
  }
}

void WaylandIm::onWinAppIdChanged(void *data, org_kde_plasma_window *, const char *appId) {
  auto *tw = static_cast<TrackedWindow *>(data);
  tw->appId = appId ? appId : "";
  if (tw->state & ORG_KDE_PLASMA_WINDOW_MANAGEMENT_STATE_ACTIVE) {
    tw->owner->recomputeActiveApp();
  }
}

void WaylandIm::onWinResourceNameChanged(void *data, org_kde_plasma_window *, const char *resourceName) {
  auto *tw = static_cast<TrackedWindow *>(data);
  tw->resourceName = resourceName ? resourceName : "";
  if (tw->state & ORG_KDE_PLASMA_WINDOW_MANAGEMENT_STATE_ACTIVE) {
    tw->owner->recomputeActiveApp();
  }
}

void WaylandIm::onWinStateChanged(void *data, org_kde_plasma_window *, uint32_t flags) {
  auto *tw = static_cast<TrackedWindow *>(data);
  tw->state = flags;
  if (flags & ORG_KDE_PLASMA_WINDOW_MANAGEMENT_STATE_ACTIVE) {
    tw->owner->recomputeActiveApp();
  }
}

void WaylandIm::onWinUnmapped(void *data, org_kde_plasma_window *) {
  auto *tw = static_cast<TrackedWindow *>(data);
  tw->owner->removePlasmaWindow(tw);
}

// --- WaylandContextSink implementation ---

void WaylandIm::sendCommitString(uint32_t serial, const std::string &text) {
  if (ctx_) zwp_input_method_context_v1_commit_string(ctx_, serial, text.c_str());
}

void WaylandIm::sendPreeditStyling(uint32_t index, uint32_t length, uint32_t style) {
  if (ctx_) zwp_input_method_context_v1_preedit_styling(ctx_, index, length, style);
}

void WaylandIm::sendPreeditCursor(int32_t index) {
  if (ctx_) zwp_input_method_context_v1_preedit_cursor(ctx_, index);
}

void WaylandIm::sendPreeditString(uint32_t serial, const std::string &text, const std::string &commitText) {
  if (ctx_) zwp_input_method_context_v1_preedit_string(ctx_, serial, text.c_str(), commitText.c_str());
}

void WaylandIm::sendDeleteSurroundingText(int32_t index, uint32_t length) {
  if (ctx_) zwp_input_method_context_v1_delete_surrounding_text(ctx_, index, length);
}

void WaylandIm::sendForwardKey(uint32_t serial, uint32_t time, uint32_t key, uint32_t state) {
  if (ctx_) zwp_input_method_context_v1_key(ctx_, serial, time, key, state);
}

void WaylandIm::sendForwardModifiers(uint32_t serial, uint32_t modsDepressed, uint32_t modsLatched,
                                     uint32_t modsLocked, uint32_t group) {
  if (ctx_) zwp_input_method_context_v1_modifiers(ctx_, serial, modsDepressed, modsLatched, modsLocked, group);
}

void WaylandIm::armRepeatTimer(uint32_t delayMs) {
  if (!event_) return;
  uint64_t nowUs = 0;
  sd_event_now(event_, CLOCK_MONOTONIC, &nowUs);
  const uint64_t delayUs = static_cast<uint64_t>(delayMs) * 1000u;
  if (!repeatTimer_) {
    sd_event_add_time(event_, &repeatTimer_, CLOCK_MONOTONIC, nowUs + delayUs, 1000, &WaylandIm::onRepeatTimeout, this);
  } else {
    sd_event_source_set_time(repeatTimer_, nowUs + delayUs);
    sd_event_source_set_enabled(repeatTimer_, SD_EVENT_ONESHOT);
  }
}

void WaylandIm::disarmRepeatTimer() {
  if (repeatTimer_) {
    sd_event_source_set_enabled(repeatTimer_, SD_EVENT_OFF);
  }
}

int WaylandIm::onRepeatTimeout(sd_event_source *, uint64_t, void *userdata) {
  auto *self = static_cast<WaylandIm *>(userdata);
  self->session_.onRepeatTimerTick();
  return 0;
}

void WaylandIm::onPopupUpdate(const PanelUpdate &update) {
  if (!popupController_ || !app_) return;
  const bool trad = app_->core().language() == Lang::Chinese && app_->core().alternate();
  popupController_->showUpdate(ui::PopupBackend::Wayland, update, app_->core().language(), app_->uiLanguage(), trad,
                               app_->core().icon());
}

void WaylandIm::onPopupHide(bool immediate) {
  if (popupController_) popupController_->hide(immediate);
}

void WaylandIm::onPopupHideNotice() {
  if (popupController_) popupController_->hideNotice();
}

}  // namespace sebtype::daemon
