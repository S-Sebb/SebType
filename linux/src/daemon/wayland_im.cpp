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
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <poll.h>
#include <sys/mman.h>
#include <tuple>
#include <unistd.h>

namespace sebtype::daemon {

namespace wayland {

static_assert(kContentHintHiddenText == ZWP_TEXT_INPUT_V1_CONTENT_HINT_HIDDEN_TEXT);
static_assert(kContentHintSensitiveData == ZWP_TEXT_INPUT_V1_CONTENT_HINT_SENSITIVE_DATA);
static_assert(kContentPurposePassword == ZWP_TEXT_INPUT_V1_CONTENT_PURPOSE_PASSWORD);
static_assert(kPreeditStyleHighlight == ZWP_TEXT_INPUT_V1_PREEDIT_STYLE_HIGHLIGHT);
static_assert(kPreeditStyleUnderline == ZWP_TEXT_INPUT_V1_PREEDIT_STYLE_UNDERLINE);
static_assert(kKeyStateReleased == WL_KEYBOARD_KEY_STATE_RELEASED);
static_assert(kKeyStatePressed == WL_KEYBOARD_KEY_STATE_PRESSED);
#ifdef WL_KEYBOARD_KEY_STATE_REPEATED_SINCE_VERSION
static_assert(kKeyStateRepeated == WL_KEYBOARD_KEY_STATE_REPEATED);
#endif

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

float outputLogicalWidth(int32_t modeWidth, int32_t modeHeight, int32_t transform, int32_t scale) {
  const bool rotated = (transform == WL_OUTPUT_TRANSFORM_90 || transform == WL_OUTPUT_TRANSFORM_270 ||
                        transform == WL_OUTPUT_TRANSFORM_FLIPPED_90 ||
                        transform == WL_OUTPUT_TRANSFORM_FLIPPED_270);
  const int32_t horizPx = rotated ? modeHeight : modeWidth;
  if (horizPx <= 0) return 0.0f;
  return static_cast<float>(horizPx) / static_cast<float>(std::max<int32_t>(1, scale));
}

// --- WindowFocusTracker ---

WindowFocusTracker::Entry *WindowFocusTracker::find(uint64_t id) {
  for (auto &w : windows_) {
    if (w.id == id) return &w;
  }
  return nullptr;
}

void WindowFocusTracker::addWindow(uint64_t id, bool fromObserver) {
  if (find(id)) return;
  windows_.push_back(Entry{id, fromObserver, {}, {}, 0});
}

void WindowFocusTracker::removeWindow(uint64_t id) {
  const auto it = std::ranges::find_if(windows_, [id](const Entry &e) { return e.id == id; });
  if (it == windows_.end()) return;
  windows_.erase(it);
  if (activeId_ == id) {
    activeId_ = 0;
    recomputeFallback(lastActiveFlag_);
  }
}

void WindowFocusTracker::removeObserverWindows() {
  std::erase_if(windows_, [](const Entry &e) { return e.fromObserver; });
  if (activeId_ != 0 && !find(activeId_)) {
    activeId_ = 0;
    recomputeFallback(lastActiveFlag_);
  }
}

void WindowFocusTracker::setAppId(uint64_t id, std::string_view appId) {
  Entry *e = find(id);
  if (!e) return;
  e->appId.assign(appId);
  if (activeId_ == id) {
    updateActiveAppIdFrom(e);
  }
}

void WindowFocusTracker::setResourceName(uint64_t id, std::string_view resourceName) {
  Entry *e = find(id);
  if (!e) return;
  e->resourceName.assign(resourceName);
  if (activeId_ == id) {
    updateActiveAppIdFrom(e);
  }
}

bool WindowFocusTracker::setState(uint64_t id, uint32_t flags, uint32_t activeFlag) {
  lastActiveFlag_ = activeFlag;
  Entry *e = find(id);
  if (!e) return false;
  const bool wasActive = (e->state & activeFlag) != 0;
  const bool nowActive = (flags & activeFlag) != 0;
  e->state = flags;

  if (nowActive && !wasActive) {
    // Prioritize the newly activated window even if the previously active window's deactivate event arrives later.
    activeId_ = id;
    return updateActiveAppIdFrom(e);
  }
  if (!nowActive && activeId_ == id) {
    activeId_ = 0;
    return recomputeFallback(activeFlag);
  }
  if (nowActive && activeId_ == 0) {
    activeId_ = id;
    return updateActiveAppIdFrom(e);
  }
  return false;
}

bool WindowFocusTracker::updateActiveAppIdFrom(const Entry *entry) {
  if (!entry) return false;
  const std::string next = normalizeAppId(entry->appId, entry->resourceName);
  if (next == activeAppId_) return false;
  activeAppId_ = next;
  return true;
}

bool WindowFocusTracker::recomputeFallback(uint32_t activeFlag) {
  for (const auto &w : windows_) {
    if (w.state & activeFlag) {
      activeId_ = w.id;
      return updateActiveAppIdFrom(&w);
    }
  }
  return false;
}

}  // namespace wayland

// --- WaylandDisplaySource ---

bool WaylandDisplaySource::attach(sd_event *event, wl_display *display, DisconnectCallback onDisconnect) {
  detach();
  if (!event || !display) return false;
  const int fd = wl_display_get_fd(display);
  if (fd < 0) return false;

  display_ = display;
  onDisconnect_ = std::move(onDisconnect);
  readPrepared_ = false;

  int r = sd_event_add_io(event, &ioSource_, fd, EPOLLIN | EPOLLHUP | EPOLLERR, &WaylandDisplaySource::onIo, this);
  if (r < 0) {
    display_ = nullptr;
    onDisconnect_ = {};
    return false;
  }
  r = sd_event_source_set_prepare(ioSource_, &WaylandDisplaySource::onPrepare);
  if (r < 0) {
    detach();
    return false;
  }
  return true;
}

void WaylandDisplaySource::detach() {
  if (syncCb_) {
    wl_callback_destroy(syncCb_);
    syncCb_ = nullptr;
  }
  if (readPrepared_ && display_) {
    wl_display_cancel_read(display_);
    readPrepared_ = false;
  }
  if (ioSource_) {
    sd_event_source_unref(ioSource_);
    ioSource_ = nullptr;
  }
  display_ = nullptr;
  onDisconnect_ = {};
}

bool WaylandDisplaySource::sync(int timeoutMs) {
  if (!display_ || syncing_) return false;
  struct SyncGuard {
    bool &flag;
    ~SyncGuard() { flag = false; }
  };
  syncing_ = true;
  SyncGuard guard{syncing_};

  if (readPrepared_) {
    wl_display_cancel_read(display_);
    readPrepared_ = false;
  }

  auto disconnect = [&]() -> bool {
    auto cb = onDisconnect_;
    detach();
    if (cb) cb();
    return false;
  };

  if (wl_display_dispatch_pending(display_) < 0) {
    return disconnect();
  }
  if (!display_) return false;

  struct SyncState {
    bool done = false;
  } state;
  static const wl_callback_listener kSyncListener = {
      [](void *data, wl_callback *, uint32_t) {
        static_cast<SyncState *>(data)->done = true;
      },
  };

  syncCb_ = wl_display_sync(display_);
  if (!syncCb_) {
    return disconnect();
  }
  wl_callback_add_listener(syncCb_, &kSyncListener, &state);

  const int fd = wl_display_get_fd(display_);
  if (fd < 0) {
    return disconnect();
  }

  const auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(std::max(0, timeoutMs));
  while (!state.done && display_) {
    while (wl_display_prepare_read(display_) != 0) {
      if (wl_display_dispatch_pending(display_) < 0) {
        return disconnect();
      }
      if (!display_) return false;
      if (state.done) break;
    }
    if (state.done || !display_) break;

    bool needOut = false;
    while (wl_display_flush(display_) < 0) {
      if (errno == EAGAIN) {
        needOut = true;
        break;
      }
      if (errno == EINTR) continue;
      wl_display_cancel_read(display_);
      return disconnect();
    }

    const auto now = std::chrono::steady_clock::now();
    const bool expired = (now >= deadline);
    const int remainMs = expired
                             ? 0
                             : std::max(1, static_cast<int>(std::chrono::duration_cast<std::chrono::milliseconds>(
                                                                deadline - now)
                                                                .count()));
    struct pollfd pfd{};
    pfd.fd = fd;
    pfd.events = static_cast<short>(POLLIN | (needOut ? POLLOUT : 0));
    const int pr = ::poll(&pfd, 1, remainMs);
    if (pr < 0) {
      wl_display_cancel_read(display_);
      if (errno == EINTR) continue;
      return disconnect();
    }
    if (pr == 0) {
      wl_display_cancel_read(display_);
      break;
    }
    if (pfd.revents & (POLLERR | POLLNVAL)) {
      wl_display_cancel_read(display_);
      return disconnect();
    }
    if (pfd.revents & POLLIN) {
      if (wl_display_read_events(display_) < 0) {
        return disconnect();
      }
      if (wl_display_dispatch_pending(display_) < 0) {
        return disconnect();
      }
      if (!display_) return false;
      if (expired && !state.done) break;
    } else if (pfd.revents & POLLHUP) {
      wl_display_cancel_read(display_);
      return disconnect();
    } else {
      wl_display_cancel_read(display_);
      if (expired) break;
    }
  }

  if (syncCb_) {
    wl_callback_destroy(syncCb_);
    syncCb_ = nullptr;
  }
  return state.done;
}

int WaylandDisplaySource::onPrepare(sd_event_source *src, void *userdata) {
  auto *self = static_cast<WaylandDisplaySource *>(userdata);
  if (!self || !self->display_) return 0;

  // sd-event invokes prepare on every loop iteration, including after non-Wayland wakeups
  // (D-Bus, timers, X11). Cancel any prior prepared read before re-preparing so libwayland's
  // reader_count never exceeds 1 (which would deadlock wl_display_read_events).
  if (self->readPrepared_) {
    wl_display_cancel_read(self->display_);
    self->readPrepared_ = false;
  }

  while (wl_display_prepare_read(self->display_) != 0) {
    if (wl_display_dispatch_pending(self->display_) < 0) {
      auto cb = self->onDisconnect_;
      self->detach();
      if (cb) cb();
      return 0;
    }
    if (!self->display_) return 0;
  }
  self->readPrepared_ = true;

  uint32_t events = EPOLLIN | EPOLLHUP | EPOLLERR;
  if (wl_display_flush(self->display_) < 0) {
    if (errno == EAGAIN) {
      events |= EPOLLOUT;
    } else {
      wl_display_cancel_read(self->display_);
      self->readPrepared_ = false;
      auto cb = self->onDisconnect_;
      self->detach();
      if (cb) cb();
      return 0;
    }
  }
  sd_event_source_set_io_events(src, events);
  return 0;
}

int WaylandDisplaySource::onIo(sd_event_source *, int, uint32_t revents, void *userdata) {
  auto *self = static_cast<WaylandDisplaySource *>(userdata);
  if (!self || !self->display_) return 0;

  if (revents & (EPOLLHUP | EPOLLERR)) {
    if (self->readPrepared_) {
      wl_display_cancel_read(self->display_);
      self->readPrepared_ = false;
    }
    auto cb = self->onDisconnect_;
    self->detach();
    if (cb) cb();
    return 0;
  }

  if (revents & EPOLLIN) {
    if (self->readPrepared_) {
      self->readPrepared_ = false;
      if (wl_display_read_events(self->display_) < 0) {
        auto cb = self->onDisconnect_;
        self->detach();
        if (cb) cb();
        return 0;
      }
    }
    if (wl_display_dispatch_pending(self->display_) < 0) {
      auto cb = self->onDisconnect_;
      self->detach();
      if (cb) cb();
      return 0;
    }
    if (!self->display_) return 0;
  } else if (self->readPrepared_) {
    wl_display_cancel_read(self->display_);
    self->readPrepared_ = false;
  }

  if (revents & EPOLLOUT) {
    if (wl_display_flush(self->display_) < 0 && errno != EAGAIN) {
      auto cb = self->onDisconnect_;
      self->detach();
      if (cb) cb();
      return 0;
    }
  }
  return 0;
}

// --- WaylandImSession ---

namespace {

constexpr auto kShiftTapWindow = std::chrono::milliseconds(500);
constexpr uint32_t kCancelShiftMods = mod::Ctrl | mod::Alt | mod::Super | mod::NoTap;

bool isShiftSym(uint32_t sym) { return sym == XKB_KEY_Shift_L || sym == XKB_KEY_Shift_R; }

}  // namespace

WaylandImSession::WaylandImSession(SebTypeApp *app, WaylandContextSink *sink, Clock clock)
    : app_(app), sink_(sink), clock_(clock ? std::move(clock) : Clock(std::chrono::steady_clock::now)) {}

void WaylandImSession::setActiveAppId(const std::string &appId) {
  const std::string norm = wayland::normalizeAppId(appId);
  if (norm == activeAppId_) {
    // If onActivate(appIdSynced=false) left scope cleared while waiting for the window observer,
    // confirming the same app ID now settles the session and enables its trusted scope (#815).
    if (active_ && app_ && !appIdSettledInSession_ && !norm.empty() && norm != "wayland-unknown") {
      appIdSettledInSession_ = true;
      applyScope();
    }
    return;
  }
  activeAppId_ = norm;
  if (!active_ || !app_) return;

  const bool withinGrace = (clock_() - activatedAt_) <= kLateAppIdGrace;
  const bool lateInitialSettle = !appIdSettledInSession_ && withinGrace;
  appIdSettledInSession_ = (norm != "wayland-unknown");

  if (lateInitialSettle && sessionUserOverride_) {
    // Late observerDisplay_ focus settle after the user already switched language/mode or began
    // composing in this session: bind the session to the resolved app without reverting the user's
    // toggle or wiping composition, while keeping the previous app's remembered language intact.
    pendingUnsettledShiftTapSym_ = 0;
    app_->rebindApp(activeAppId_);
    applyScope();
  } else {
    // Preserve an in-flight Shift press started in this session during a late initial settle,
    // while still restoring the newly focused app's remembered language.
    app_->focusApp(activeAppId_, /*preserveShift=*/lateInitialSettle);
    applyScope();
    invalidatePushedContext();
    forwardSurroundingContext();
    if (lateInitialSettle && norm != "wayland-unknown") {
      // If the user completed a standalone Shift tap while activeAppId_ was still stale on an
      // English app, replay that Shift tap once the real non-English destination app settles.
      const uint32_t replayShiftSym = std::exchange(pendingUnsettledShiftTapSym_, 0);
      if (replayShiftSym != 0 && unsettledShiftSym_ == 0 &&
          app_->core().language() != Lang::English && !app_->core().capsLock()) {
        (void)app_->processKey(Key{replayShiftSym, 0, /*release=*/false}, this);
        (void)app_->processKey(Key{replayShiftSym, mod::Shift, /*release=*/true}, this);
        sessionUserOverride_ = true;
      }
    } else if (!lateInitialSettle) {
      pendingUnsettledShiftTapSym_ = 0;
    }
  }
}

void WaylandImSession::clearActiveAppScope() {
  appIdSettledInSession_ = false;
  if (active_ && app_) {
    app_->core().setScope("", false);
  }
}

void WaylandImSession::setRepeatInfo(int32_t rate, int32_t delay) {
  repeatRate_ = std::max<int32_t>(0, rate);
  repeatDelay_ = std::max<int32_t>(0, delay);
  if (repeatRate_ == 0) {
    cancelRepeat();
  }
}

void WaylandImSession::onActivate(bool appIdSynced) {
  if (active_) onDeactivate();
  active_ = true;
  serial_ = 0;
  contentHint_ = 0;
  contentPurpose_ = 0;
  policy_ = {};
  surroundingText_.clear();
  surroundingCursor_ = 0;
  surroundingAnchor_ = 0;
  hasSurrounding_ = false;
  invalidatePushedContext();
  forwardedKeys_.clear();
  swallowedKeys_.clear();
  clientPreeditVisible_ = false;
  lastClientPreedit_ = {};
  activatedAt_ = clock_();
  appIdSettledInSession_ = appIdSynced && !activeAppId_.empty() && activeAppId_ != "wayland-unknown";
  sessionUserOverride_ = false;
  unsettledShiftSym_ = 0;
  pendingUnsettledShiftTapSym_ = 0;
  cancelRepeat();

  if (app_) {
    app_->setActiveFrontend(this);
    app_->focusApp(activeAppId_);
    applyScope();
    app_->core().setField(policy_.field, policy_.learning);
    app_->updateStatus();
  }
}

void WaylandImSession::onDeactivate() {
  if (!active_) return;
  cancelRepeat();
  if (sink_) sink_->onPopupHide(/*immediate=*/true);

  if (app_) {
    // Wayland always uses inline preedit (with commit_text carried in preedit_string), so clear
    // engine state without emitting an extra commit_string on focus loss.
    app_->core().clear();
    app_->core().setScope("", false);
    app_->clearActiveFrontend(this);
  }

  active_ = false;
  forwardedKeys_.clear();
  swallowedKeys_.clear();
  surroundingText_.clear();
  surroundingCursor_ = 0;
  surroundingAnchor_ = 0;
  hasSurrounding_ = false;
  invalidatePushedContext();
  clientPreeditVisible_ = false;
  lastClientPreedit_ = {};
  appIdSettledInSession_ = false;
  sessionUserOverride_ = false;
  unsettledShiftSym_ = 0;
  pendingUnsettledShiftTapSym_ = 0;
}

void WaylandImSession::onReset() {
  if (!active_) return;
  cancelRepeat();
  bool hasComposition = clientPreeditVisible_ || !lastClientPreedit_.text.empty();
  if (app_) {
    if (Engine *e = app_->core().running(app_->core().language())) {
      hasComposition = hasComposition || e->composing() || !e->preedit().empty() || !e->page().empty() ||
                       !e->aux().empty() || !e->unfinished().empty();
    }
  }
  if (!hasComposition) {
    // Text-input-v3 clients (notably Electron/Chromium) frequently emit reset during focus
    // settling or caret/DOM updates with no active composition. Do not cancel an in-flight
    // Shift tap or prematurely hide a fresh language/mode switch notice pill.
    return;
  }
  unsettledShiftSym_ = 0;
  pendingUnsettledShiftTapSym_ = 0;
  if (app_) {
    app_->core().clear();
  }
  clearClientPreedit();
  invalidatePushedContext();
  if (sink_) sink_->onPopupHide(/*immediate=*/true);
}

void WaylandImSession::onSurroundingText(std::string_view text, uint32_t cursorBytes, uint32_t anchorBytes) {
  if (policy_.bypassIme || policy_.field == Field::Password) {
    surroundingText_.clear();
    surroundingCursor_ = 0;
    surroundingAnchor_ = 0;
    hasSurrounding_ = false;
    invalidatePushedContext();
    return;
  }
  surroundingText_.assign(text);
  surroundingCursor_ = cursorBytes;
  surroundingAnchor_ = anchorBytes;
  hasSurrounding_ = true;
}

void WaylandImSession::onContentType(uint32_t hint, uint32_t purpose) {
  contentHint_ = hint;
  contentPurpose_ = purpose;
}

void WaylandImSession::onCommitState(uint32_t serial) {
  serial_ = serial;
  applyContentPolicy();
  forwardSurroundingContext();
}

void WaylandImSession::applyScope() {
  if (!app_) return;
  // Never reuse a previous session's appId for RecentContext until the window observer has
  // confirmed the active window for this session (appIdSettledInSession_, #815).
  const bool named = appIdSettledInSession_ && !activeAppId_.empty() && activeAppId_ != "wayland-unknown";
  app_->core().setScope(activeAppId_, named);
}

void WaylandImSession::invalidatePushedContext() {
  hasPushedContext_ = false;
  lastContext_ = {};
}

void WaylandImSession::forwardSurroundingContext(bool allowStart) {
  if (!active_ || !app_ || !hasSurrounding_) return;
  if (policy_.bypassIme || policy_.field == Field::Password) return;
  if (app_->core().field() == Field::Password) return;
  const Lang lang = app_->core().language();
  Engine *e = app_->core().running(lang);
  if (!e) {
    // Do not cold-start a stopped engine on focus/surrounding_text; wait until a typing key arrives.
    if (!allowStart || lang == Lang::English) return;
  } else if (e->composing()) {
    return;
  }

  const SurroundingContext next =
      extractSurroundingContext(surroundingText_, surroundingCursor_, surroundingAnchor_);
  if (hasPushedContext_ && lang == lastContextLang_ && next == lastContext_) return;
  hasPushedContext_ = true;
  lastContextLang_ = lang;
  lastContext_ = next;
  ++contextPushCount_;
  app_->core().setContext(next.before, next.after, next.selection);
}

void WaylandImSession::applyContentPolicy() {
  const wayland::ContentPolicy next = wayland::contentPolicyFromTextInput(contentHint_, contentPurpose_);
  const bool changed = (next != policy_);
  policy_ = next;
  if (policy_.bypassIme || policy_.field == Field::Password) {
    surroundingText_.clear();
    surroundingCursor_ = 0;
    surroundingAnchor_ = 0;
    hasSurrounding_ = false;
    invalidatePushedContext();
  }
  if (!active_ || !app_) return;
  app_->core().setField(policy_.field, policy_.learning);
  if (policy_.bypassIme && changed) {
    cancelRepeat();
    unsettledShiftSym_ = 0;
    pendingUnsettledShiftTapSym_ = 0;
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
  const bool repeated = (state == wayland::kKeyStateRepeated);
  const bool released = (state == wayland::kKeyStateReleased);
  if (!pressed && !repeated && !released) return;

  if (repeated && repeatRate_ > 0) {
    // IME-driven repeat is active (< v10 client with non-zero repeat_info): ignore compositor
    // REPEATED events (which KWin 6.7+ may still emit on the v10 grab) so the local sd-event
    // repeat timer and client-side repeat do not double-fire or forward REPEATED states that
    // KWin drops for < v10 clients.
    return;
  }

  if (policy_.bypassIme) {
    cancelRepeat();
    uint32_t forwardState = state;
    if (pressed || repeated) {
      const bool wasSwallowed = (swallowedKeys_.erase(keycode) > 0);
      forwardedKeys_.insert(keycode);
      if (repeated && wasSwallowed) {
        forwardState = wayland::kKeyStatePressed;
      }
    } else {
      forwardedKeys_.erase(keycode);
      swallowedKeys_.erase(keycode);
    }
    sink_->sendForwardKey(serial_, time, keycode, forwardState);
    return;
  }

  auto modeSnapshot = [this]() {
    const Lang lang = app_->core().language();
    // Core::key() starts the active language's engine immediately, so querying core().latin()
    // and core().alternate() before and after compares the same initialized engine instance
    // (avoiding false transitions when e.g. Traditional Chinese or Caps Lock is active on start).
    const bool latin = app_->core().latin();
    const bool alt = app_->core().alternate();
    Engine *e = app_->core().running(lang);
    return std::tuple{lang, latin, alt, e && e->composing()};
  };

  if (pressed || repeated) {
    if (pressed) {
      cancelRepeat();
    }
    if (isShiftSym(sym)) {
      if (mods & kCancelShiftMods) {
        unsettledShiftSym_ = 0;
      } else if (unsettledShiftSym_ == sym) {
        // Auto-repeat of held Shift: preserve unsettledShiftAt_.
      } else if (unsettledShiftSym_ != 0) {
        unsettledShiftSym_ = 0;  // both Shift keys pressed together
      } else {
        unsettledShiftSym_ = sym;
        unsettledShiftAt_ = clock_();
      }
    } else {
      unsettledShiftSym_ = 0;
    }
    if (sym == XKB_KEY_BackSpace && (mods & mod::Ctrl) && !surroundingText_.empty()) {
      const size_t clamped = std::min<size_t>(surroundingCursor_, surroundingText_.size());
      invalidatePushedContext();
      app_->core().setContext(surroundingText_.substr(0, clamped), {}, surroundingAnchor_ != surroundingCursor_);
    }

    const auto before = modeSnapshot();
    const bool capsBefore = app_->core().capsLock();
    Key k{sym, mods, /*release=*/false};
    k.repeat = repeated;
    if (typesText(k) && hasSurrounding_ && !hasPushedContext_) {
      forwardSurroundingContext(/*allowStart=*/true);
    }
    if (!isModifier(sym)) invalidatePushedContext();
    const bool taken = app_->processKey(k, this);
    const auto after = modeSnapshot();
    if (std::get<0>(after) != std::get<0>(before)) {
      invalidatePushedContext();
      forwardSurroundingContext();
    } else if (!isModifier(sym) && sym != XKB_KEY_Caps_Lock && !taken) {
      surroundingText_.clear();
      surroundingCursor_ = 0;
      surroundingAnchor_ = 0;
      hasSurrounding_ = false;
    }
    if (std::get<0>(after) != std::get<0>(before) || std::get<1>(after) != std::get<1>(before) ||
        std::get<2>(after) != std::get<2>(before) || std::get<3>(after) ||
        (sym == XKB_KEY_Caps_Lock && app_->core().capsLock() != capsBefore)) {
      sessionUserOverride_ = true;
      pendingUnsettledShiftTapSym_ = 0;
    }
    if (taken) {
      if (pressed) {
        forwardedKeys_.erase(keycode);
        swallowedKeys_.insert(keycode);
        if (repeatRate_ > 0 && keyRepeats) {
          repeatingKey_ = keycode;
          repeatSym_ = sym;
          repeatMods_ = mods;
          repeatTime_ = time;
          repeatPendingDelayMs_ = static_cast<uint32_t>(std::max<int32_t>(1, repeatDelay_));
          sink_->armRepeatTimer(repeatPendingDelayMs_);
        }
      }
      // On REPEATED when taken, preserve existing forwardedKeys_/swallowedKeys_ membership so:
      // - a key swallowed on press stays in swallowedKeys_ (release swallowed),
      // - a key previously forwarded stays in forwardedKeys_ (release still forwarded),
      // - a key pressed before focus entered stays in neither (release still forwarded).
    } else {
      const bool wasSwallowed = (swallowedKeys_.erase(keycode) > 0);
      forwardedKeys_.insert(keycode);
      // When handing off a key whose initial press was swallowed by the IME, emit PRESSED
      // first (then REPEATED on subsequent ticks) to satisfy wl_keyboard v10 ordering and
      // avoid KWin 6.6.x dropping an orphan REPEATED.
      const uint32_t forwardState = (repeated && wasSwallowed) ? wayland::kKeyStatePressed : state;
      sink_->sendForwardKey(serial_, time, keycode, forwardState);
    }
    return;
  }

  // Key release.
  if (repeatingKey_.has_value() && *repeatingKey_ == keycode) {
    cancelRepeat();
  }

  const auto before = modeSnapshot();
  const Key k{sym, mods, /*release=*/true};
  (void)app_->processKey(k, this);
  const auto after = modeSnapshot();
  if (std::get<0>(after) != std::get<0>(before) || std::get<1>(after) != std::get<1>(before) ||
      std::get<2>(after) != std::get<2>(before)) {
    sessionUserOverride_ = true;
    pendingUnsettledShiftTapSym_ = 0;
  }
  if (isShiftSym(sym)) {
    const uint32_t armed = std::exchange(unsettledShiftSym_, 0);
    const auto now = clock_();
    if (armed == sym && !appIdSettledInSession_ && !sessionUserOverride_ &&
        (now - activatedAt_) <= kLateAppIdGrace && app_->core().language() == Lang::English &&
        !(mods & kCancelShiftMods) && !(mods & mod::Lock) && !app_->core().capsLock() &&
        (now - unsettledShiftAt_) <= kShiftTapWindow) {
      pendingUnsettledShiftTapSym_ = pendingUnsettledShiftTapSym_ ? 0u : sym;
    }
  }

  // Critical invariant: if press (or any repeat) was forwarded to the client, ALWAYS forward the matching
  // release even when Core::key(release) returned true (e.g. bare Shift tap!), so keys never get stuck.
  if (forwardedKeys_.erase(keycode) > 0) {
    sink_->sendForwardKey(serial_, time, keycode, wayland::kKeyStateReleased);
  } else if (swallowedKeys_.erase(keycode) > 0) {
    // Swallowed on press (and never forwarded on repeat) -> swallow matching release.
  } else {
    // Key pressed before focus entered this context -> forward release to avoid stuck keys.
    sink_->sendForwardKey(serial_, time, keycode, wayland::kKeyStateReleased);
  }
}

void WaylandImSession::onRepeatTimerTick() {
  if (!active_ || policy_.bypassIme || !repeatingKey_.has_value() || !app_ || !sink_ || repeatRate_ <= 0) {
    cancelRepeat();
    return;
  }

  const uint32_t keycode = *repeatingKey_;
  const uint32_t sym = repeatSym_;
  const uint32_t mods = repeatMods_;

  if (sym == XKB_KEY_BackSpace && (mods & mod::Ctrl) && !surroundingText_.empty()) {
    const size_t clamped = std::min<size_t>(surroundingCursor_, surroundingText_.size());
    app_->core().setContext(surroundingText_.substr(0, clamped), {}, surroundingAnchor_ != surroundingCursor_);
  }

  Key k{sym, mods, /*release=*/false};
  k.repeat = true;
  const bool taken = app_->processKey(k, this);
  if (!active_ || policy_.bypassIme || !repeatingKey_.has_value() || *repeatingKey_ != keycode || repeatRate_ <= 0) {
    cancelRepeat();
    return;
  }

  repeatTime_ += repeatPendingDelayMs_;
  if (!taken) {
    if (!isModifier(sym) && sym != XKB_KEY_Caps_Lock) {
      surroundingText_.clear();
      surroundingCursor_ = 0;
      surroundingAnchor_ = 0;
      hasSurrounding_ = false;
      invalidatePushedContext();
    }
    // On < v10 clients where sebtype-im drives key repeat for initially swallowed keys,
    // preedit may empty while the key is still held (e.g. holding BackSpace). Emit a
    // balanced press+release pulse on each tick so the client repeats seamlessly without
    // starting a rival client-side repeat timer or leaving the key stuck on focus loss.
    sink_->sendForwardKey(serial_, repeatTime_, keycode, wayland::kKeyStatePressed);
    sink_->sendForwardKey(serial_, repeatTime_, keycode, wayland::kKeyStateReleased);
  }

  const uint32_t intervalMs = static_cast<uint32_t>(std::max<int32_t>(1, 1000 / repeatRate_));
  repeatPendingDelayMs_ = intervalMs;
  sink_->armRepeatTimer(intervalMs);
}

void WaylandImSession::cancelRepeat() {
  if (repeatingKey_.has_value()) {
    repeatingKey_.reset();
    repeatTime_ = 0;
    repeatPendingDelayMs_ = 0;
    if (sink_) sink_->disarmRepeatTimer();
  }
}

void WaylandImSession::clearClientPreedit() {
  if (!clientPreeditVisible_ && lastClientPreedit_.text.empty()) return;
  clientPreeditVisible_ = false;
  lastClientPreedit_ = {};
  if (sink_) {
    sink_->sendPreeditString(serial_, "", "");
  }
}

bool WaylandImSession::wantsPreeditInPanel(Lang, bool) const {
  // Always use inline preedit on Wayland: zwp_text_input_v3 clients (GTK3/Firefox,
  // Chromium/Electron) need an active inline preedit to flush updated cursor rectangles
  // to the compositor on the popup's first appearance (#834).
  return false;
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
    surroundingText_.clear();
    surroundingCursor_ = 0;
    surroundingAnchor_ = 0;
    hasSurrounding_ = false;
    invalidatePushedContext();
  }

  if (u.preeditInPanel) {
    if (clientPreeditVisible_) clearClientPreedit();
  } else {
    const wayland::PreeditPayload payload = wayland::buildPreeditPayload(u.preedit, u.unfinished);
    if (payload.text.empty()) {
      clearClientPreedit();
    } else if (!clientPreeditVisible_ || payload != lastClientPreedit_) {
      for (const auto &span : payload.styles) {
        sink_->sendPreeditStyling(span.index, span.length, span.style);
      }
      sink_->sendPreeditCursor(payload.cursorBytes);
      sink_->sendPreeditString(serial_, payload.text, payload.commitText);
      clientPreeditVisible_ = true;
      lastClientPreedit_ = payload;
    }
  }

  if (!u.holdPanel) {
    PanelUpdate popupUpdate = u;
    // Keep sending inline preedit above (#834), while still honoring the popup's pinyin row
    // setting when rendering the Wayland candidate window.
    popupUpdate.preeditInPanel =
        (app_ && app_->core().language() == Lang::Chinese && app_->core().settings().pinyinRow);
    sink_->onPopupUpdate(popupUpdate);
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

  if (!primaryLoop_.attach(event_, display_, [this] { handlePrimaryDisconnect(); })) {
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
  cleanupContext(/*allowCommit=*/false);

  if (popupController_ && popup_) {
    popupController_->setWaylandPopup(nullptr);
  }
  popup_.reset();

  if (repeatTimer_) {
    sd_event_source_unref(repeatTimer_);
    repeatTimer_ = nullptr;
  }

  // Destroy observer-owned windows before disconnecting observerDisplay_, then primary windows before display_.
  stopObserverDisplay();

  for (auto &w : windows_) {
    if (w && w->proxy) org_kde_plasma_window_destroy(w->proxy);
  }
  windows_.clear();

  for (auto &o : outputs_) {
    if (o && o->proxy) {
      if (wl_proxy_get_version(reinterpret_cast<wl_proxy *>(o->proxy)) >= WL_OUTPUT_RELEASE_SINCE_VERSION) {
        wl_output_release(o->proxy);
      } else {
        wl_output_destroy(o->proxy);
      }
    }
  }
  outputs_.clear();

  primaryLoop_.detach();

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

void WaylandIm::cleanupContext(bool allowCommit) {
  if (!allowCommit) {
    // Disconnected or shutting down: destroy proxies first so session_.onDeactivate() won't write to a dead socket.
    if (grab_) {
      wl_keyboard_destroy(grab_);
      grab_ = nullptr;
    }
    if (ctx_) {
      zwp_input_method_context_v1_destroy(ctx_);
      ctx_ = nullptr;
    }
    session_.onDeactivate();
    return;
  }
  session_.onDeactivate();
  if (display_ && wl_display_get_error(display_) == 0) {
    wl_display_flush(display_);
  }
  if (grab_) {
    wl_keyboard_destroy(grab_);
    grab_ = nullptr;
  }
  if (ctx_) {
    zwp_input_method_context_v1_destroy(ctx_);
    ctx_ = nullptr;
  }
}

void WaylandIm::handlePrimaryDisconnect() {
  primaryLoop_.detach();
  cleanupContext(/*allowCommit=*/false);
  // Always detach WaylandPopup so PopupController never holds a pointer into a disconnected display.
  if (popupController_ && popup_) {
    popupController_->setWaylandPopup(nullptr);
  }
  popup_.reset();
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
  if (!observerLoop_.attach(event_, observerDisplay_, [this] { stopObserverDisplay(); })) {
    stopObserverDisplay();
  }
}

void WaylandIm::stopObserverDisplay() {
  observerLoop_.detach();
  // Destroy all observer-owned org_kde_plasma_window proxies BEFORE disconnecting observerDisplay_.
  for (auto &w : windows_) {
    if (w && w->fromObserver && w->proxy) {
      org_kde_plasma_window_destroy(w->proxy);
      w->proxy = nullptr;
    }
  }
  std::erase_if(windows_, [](const auto &w) { return !w || w->fromObserver; });
  focusTracker_.removeObserverWindows();
  syncSessionActiveApp();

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

bool WaylandIm::syncObserverDisplay() {
  if (!observerDisplay_ || !observerLoop_.attached()) return false;
  return observerLoop_.sync(/*timeoutMs=*/15);
}

void WaylandIm::maybeCreatePopup() {
  if (popup_ || !display_ || !compositor_ || !shm_ || !inputPanel_) return;
  popup_ = std::make_unique<ui::WaylandPopup>(display_, compositor_, shm_, inputPanel_, viewporter_,
                                              fractionalScaleMgr_, seat_);
  for (auto &o : outputs_) {
    if (o) updateOutputWidth(o.get());
  }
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
  } else if (std::strcmp(iface, wl_output_interface.name) == 0) {
    auto out = std::make_unique<TrackedOutput>();
    out->owner = self;
    out->globalName = name;
    out->proxy = static_cast<wl_output *>(
        wl_registry_bind(reg, name, &wl_output_interface, std::min<uint32_t>(version, 4u)));
    static const wl_output_listener kOutListener = {
        &WaylandIm::onOutputGeometry,
        &WaylandIm::onOutputMode,
        &WaylandIm::onOutputDone,
        &WaylandIm::onOutputScale,
        &WaylandIm::onOutputName,
        &WaylandIm::onOutputDescription,
    };
    wl_output_add_listener(out->proxy, &kOutListener, out.get());
    self->outputs_.push_back(std::move(out));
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

void WaylandIm::onPrimaryGlobalRemove(void *data, wl_registry *, uint32_t name) {
  auto *self = static_cast<WaylandIm *>(data);
  auto it = std::ranges::find_if(self->outputs_, [name](const auto &o) { return o && o->globalName == name; });
  if (it != self->outputs_.end()) {
    if (self->popup_) self->popup_->removeOutput((*it)->proxy);
    if ((*it)->proxy) {
      if (wl_proxy_get_version(reinterpret_cast<wl_proxy *>((*it)->proxy)) >= WL_OUTPUT_RELEASE_SINCE_VERSION) {
        wl_output_release((*it)->proxy);
      } else {
        wl_output_destroy((*it)->proxy);
      }
    }
    self->outputs_.erase(it);
  }
}

void WaylandIm::onOutputGeometry(void *data, wl_output *, int32_t, int32_t, int32_t, int32_t, int32_t, const char *,
                                 const char *, int32_t transform) {
  auto *out = static_cast<TrackedOutput *>(data);
  out->transform = transform;
  out->owner->updateOutputWidth(out);
}

void WaylandIm::onOutputMode(void *data, wl_output *, uint32_t flags, int32_t width, int32_t height, int32_t) {
  auto *out = static_cast<TrackedOutput *>(data);
  if (flags & WL_OUTPUT_MODE_CURRENT) {
    out->modeWidth = width;
    out->modeHeight = height;
    out->owner->updateOutputWidth(out);
  }
}

void WaylandIm::onOutputDone(void *data, wl_output *) {
  auto *out = static_cast<TrackedOutput *>(data);
  out->owner->updateOutputWidth(out);
}

void WaylandIm::onOutputScale(void *data, wl_output *, int32_t factor) {
  auto *out = static_cast<TrackedOutput *>(data);
  out->scale = std::max<int32_t>(1, factor);
  out->owner->updateOutputWidth(out);
}

void WaylandIm::onOutputName(void *, wl_output *, const char *) {}
void WaylandIm::onOutputDescription(void *, wl_output *, const char *) {}

void WaylandIm::updateOutputWidth(TrackedOutput *out) {
  if (!out || !popup_) return;
  const float logicalW = wayland::outputLogicalWidth(out->modeWidth, out->modeHeight, out->transform, out->scale);
  if (logicalW > 0.0f) {
    popup_->setOutputLogicalWidth(out->proxy, logicalW);
  }
}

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
  self->cleanupContext(/*allowCommit=*/true);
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
    if (self->grabVersion_ < WL_KEYBOARD_REPEAT_INFO_SINCE_VERSION) {
      self->session_.setRepeatInfo(/*rate=*/25, /*delay=*/600);
    } else {
      self->session_.setRepeatInfo(/*rate=*/0, /*delay=*/600);
    }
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

  // Flush modifiers_map and grab_keyboard to the compositor before waiting on observerDisplay_
  // so an immediate Shift/Win+Space press cannot escape the keyboard grab during the sync wait.
  if (self->display_) {
    while (wl_display_flush(self->display_) < 0) {
      if (errno == EINTR) continue;
      break;  // EAGAIN or disconnect is handled asynchronously by primaryLoop_
    }
  }

  // Reconcile pending active-window updates from the secondary observer connection before
  // activating the session so onActivate() focuses the newly clicked app rather than a stale one.
  const bool appIdSynced = self->syncObserverDisplay() && self->focusTracker_.hasActiveWindow();
  self->session_.onActivate(appIdSynced);
}

void WaylandIm::onImDeactivate(void *data, zwp_input_method_v1 *, zwp_input_method_context_v1 *ctx) {
  auto *self = static_cast<WaylandIm *>(data);
  if (self->ctx_ == ctx) {
    self->cleanupContext(/*allowCommit=*/true);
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
  if (win) self->registerPlasmaWindow(win, /*fromObserver=*/(mgr == self->observerPwm_));
}

void WaylandIm::onPwmWindowWithUuid(void *data, org_kde_plasma_window_management *mgr, uint32_t, const char *uuid) {
  auto *self = static_cast<WaylandIm *>(data);
  if (!uuid || !*uuid) return;
  org_kde_plasma_window *win = org_kde_plasma_window_management_get_window_by_uuid(mgr, uuid);
  if (win) self->registerPlasmaWindow(win, /*fromObserver=*/(mgr == self->observerPwm_));
}

void WaylandIm::registerPlasmaWindow(org_kde_plasma_window *win, bool fromObserver) {
  auto tw = std::make_unique<TrackedWindow>();
  tw->owner = this;
  tw->id = nextWindowId_++;
  tw->fromObserver = fromObserver;
  tw->proxy = win;
  TrackedWindow *raw = tw.get();
  focusTracker_.addWindow(tw->id, fromObserver);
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

void WaylandIm::syncSessionActiveApp() {
  if (focusTracker_.hasActiveWindow()) {
    session_.setActiveAppId(focusTracker_.activeAppId());
  } else {
    session_.clearActiveAppScope();
  }
}

void WaylandIm::removePlasmaWindow(TrackedWindow *tw) {
  auto it = std::ranges::find_if(windows_, [tw](const auto &p) { return p.get() == tw; });
  if (it != windows_.end()) {
    const uint64_t id = (*it)->id;
    if ((*it)->proxy) org_kde_plasma_window_destroy((*it)->proxy);
    windows_.erase(it);
    focusTracker_.removeWindow(id);
    syncSessionActiveApp();
  }
}

void WaylandIm::onWinAppIdChanged(void *data, org_kde_plasma_window *, const char *appId) {
  auto *tw = static_cast<TrackedWindow *>(data);
  tw->owner->focusTracker_.setAppId(tw->id, appId ? appId : "");
  tw->owner->syncSessionActiveApp();
}

void WaylandIm::onWinResourceNameChanged(void *data, org_kde_plasma_window *, const char *resourceName) {
  auto *tw = static_cast<TrackedWindow *>(data);
  tw->owner->focusTracker_.setResourceName(tw->id, resourceName ? resourceName : "");
  tw->owner->syncSessionActiveApp();
}

void WaylandIm::onWinStateChanged(void *data, org_kde_plasma_window *, uint32_t flags) {
  auto *tw = static_cast<TrackedWindow *>(data);
  tw->owner->focusTracker_.setState(tw->id, flags, ORG_KDE_PLASMA_WINDOW_MANAGEMENT_STATE_ACTIVE);
  tw->owner->syncSessionActiveApp();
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
