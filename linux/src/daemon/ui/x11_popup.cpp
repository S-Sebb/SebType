// SebType Apache-2.0 X11 32-bit ARGB override-redirect popup (for IBus/XIM on XWayland).
// Written from scratch for SebType. Apache-2.0, SebType.
#include "x11_popup.h"

#include <xcb/randr.h>

#include <algorithm>
#include <cctype>
#include <cmath>
#include <cstdlib>
#include <cstring>
#include <sstream>
#include <string>

namespace sebtype::daemon::ui {

namespace {

constexpr int32_t kCaretGapPx = 4;
constexpr float kMonitorMarginLogical = 24.0f;
constexpr float kMinMaxWidthLogical = 240.0f;

std::string_view trimView(std::string_view s) {
  while (!s.empty() && std::isspace(static_cast<unsigned char>(s.front()))) s.remove_prefix(1);
  while (!s.empty() && std::isspace(static_cast<unsigned char>(s.back()))) s.remove_suffix(1);
  return s;
}

}  // namespace

float parseXftDpi(std::string_view resourceManager) {
  std::istringstream in{std::string(resourceManager)};
  std::string line;
  while (std::getline(in, line)) {
    const std::string_view t = trimView(line);
    if (!t.starts_with("Xft.dpi")) continue;
    const size_t colon = t.find(':');
    if (colon == std::string_view::npos) continue;
    if (trimView(t.substr(0, colon)) != "Xft.dpi") continue;
    const std::string val(trimView(t.substr(colon + 1)));
    char *end = nullptr;
    const float dpi = std::strtof(val.c_str(), &end);
    if (end && end != val.c_str() && dpi >= 48.0f && dpi <= 480.0f) {
      return dpi;
    }
  }
  return 96.0f;
}

std::pair<int32_t, int32_t> placePopupRect(const CaretRect &caret, int32_t popupW, int32_t popupH,
                                           const std::vector<MonitorRect> &monitors, int32_t screenW,
                                           int32_t screenH) {
  MonitorRect mon{0, 0, std::max<int32_t>(1, screenW), std::max<int32_t>(1, screenH)};
  if (!monitors.empty()) {
    mon = monitors.front();
    if (caret.valid) {
      for (const auto &m : monitors) {
        if (m.contains(caret.x, caret.y)) {
          mon = m;
          break;
        }
      }
    }
  }

  int32_t x = caret.valid ? caret.x : mon.left + 24;
  int32_t y = caret.valid ? (caret.y + std::max<int32_t>(0, caret.h) + kCaretGapPx) : mon.top + 24;

  // Flip above caret if placing below would overflow the monitor bottom.
  if (caret.valid && y + popupH > mon.bottom) {
    const int32_t aboveY = caret.y - popupH - kCaretGapPx;
    if (aboveY >= mon.top) {
      y = aboveY;
    }
  }

  const int32_t maxX = std::max(mon.left, mon.right - popupW);
  const int32_t maxY = std::max(mon.top, mon.bottom - popupH);
  x = std::clamp(x, mon.left, maxX);
  y = std::clamp(y, mon.top, maxY);
  return {x, y};
}

float monitorLogicalWidthForCaret(const CaretRect &caret, const std::vector<MonitorRect> &monitors,
                                  int32_t screenW, float scale) {
  int32_t physW = std::max<int32_t>(1, screenW);
  if (!monitors.empty()) {
    const MonitorRect *chosen = &monitors.front();
    if (caret.valid) {
      for (const auto &m : monitors) {
        if (m.contains(caret.x, caret.y)) {
          chosen = &m;
          break;
        }
      }
    }
    physW = std::max<int32_t>(1, chosen->right - chosen->left);
  }
  const float logicalW = static_cast<float>(physW) / std::max(0.5f, scale);
  return std::max(kMinMaxWidthLogical, logicalW - kMonitorMarginLogical);
}

X11Popup::X11Popup(sd_event *event) : event_(event) {}

X11Popup::~X11Popup() { stop(); }

bool X11Popup::start() {
  if (!event_) return false;
  const char *disp = std::getenv("DISPLAY");
  if (!disp || !*disp) return false;

  int screenNum = 0;
  conn_ = xcb_connect(nullptr, &screenNum);
  if (!conn_ || xcb_connection_has_error(conn_)) {
    stop();
    return false;
  }

  const xcb_setup_t *setup = xcb_get_setup(conn_);
  xcb_screen_iterator_t iter = xcb_setup_roots_iterator(setup);
  for (int i = 0; i < screenNum && iter.rem > 0; ++i) {
    xcb_screen_next(&iter);
  }
  screen_ = iter.data;
  if (!screen_) {
    stop();
    return false;
  }

  // Locate a 32-bit TrueColor visual for alpha-blended rounded corners & shadows.
  visual_ = XCB_NONE;
  depth_ = 32;
  for (xcb_depth_iterator_t dIt = xcb_screen_allowed_depths_iterator(screen_); dIt.rem; xcb_depth_next(&dIt)) {
    if (dIt.data->depth != 32) continue;
    for (xcb_visualtype_iterator_t vIt = xcb_depth_visuals_iterator(dIt.data); vIt.rem; xcb_visualtype_next(&vIt)) {
      if (vIt.data->_class == XCB_VISUAL_CLASS_TRUE_COLOR) {
        visual_ = vIt.data->visual_id;
        break;
      }
    }
    if (visual_ != XCB_NONE) break;
  }
  if (visual_ == XCB_NONE) {
    depth_ = screen_->root_depth;
    visual_ = screen_->root_visual;
  }

  colormap_ = xcb_generate_id(conn_);
  xcb_create_colormap(conn_, XCB_COLORMAP_ALLOC_NONE, colormap_, screen_->root, visual_);

  window_ = xcb_generate_id(conn_);
  const uint32_t mask = XCB_CW_BACK_PIXEL | XCB_CW_BORDER_PIXEL | XCB_CW_OVERRIDE_REDIRECT | XCB_CW_EVENT_MASK |
                        XCB_CW_COLORMAP;
  const uint32_t values[] = {
      0u,  // transparent background pixel
      0u,  // transparent border pixel
      1u,  // override_redirect = true (never steals keyboard focus)
      XCB_EVENT_MASK_BUTTON_PRESS | XCB_EVENT_MASK_BUTTON_RELEASE | XCB_EVENT_MASK_EXPOSURE,
      colormap_,
  };
  xcb_create_window(conn_, depth_, window_, screen_->root, 0, 0, 1, 1, 0, XCB_WINDOW_CLASS_INPUT_OUTPUT, visual_,
                    mask, values);

  gc_ = xcb_generate_id(conn_);
  xcb_create_gc(conn_, gc_, window_, 0, nullptr);

  setupWindowHints();

  // Subscribe to RandR screen/CRTC changes so monitor geometry stays cached across keystrokes.
  const xcb_query_extension_reply_t *randrExt = xcb_get_extension_data(conn_, &xcb_randr_id);
  if (randrExt && randrExt->present) {
    hasRandr_ = true;
    randrEventBase_ = randrExt->first_event;
    xcb_randr_select_input(conn_, screen_->root,
                           XCB_RANDR_NOTIFY_MASK_SCREEN_CHANGE | XCB_RANDR_NOTIFY_MASK_CRTC_CHANGE |
                               XCB_RANDR_NOTIFY_MASK_OUTPUT_CHANGE);
  }
  monitorsDirty_ = true;

  refreshScale();
  (void)ensureMonitors();
  xcb_flush(conn_);

  const int fd = xcb_get_file_descriptor(conn_);
  if (fd >= 0) {
    sd_event_add_io(event_, &ioSource_, fd, EPOLLIN | EPOLLHUP | EPOLLERR, &X11Popup::onXcbIo, this);
  }
  return true;
}

void X11Popup::stop() {
  if (drainDefer_) {
    sd_event_source_unref(drainDefer_);
    drainDefer_ = nullptr;
  }
  if (ioSource_) {
    sd_event_source_unref(ioSource_);
    ioSource_ = nullptr;
  }
  if (conn_) {
    if (gc_ != XCB_NONE) {
      xcb_free_gc(conn_, gc_);
      gc_ = XCB_NONE;
    }
    if (window_ != XCB_NONE) {
      xcb_destroy_window(conn_, window_);
      window_ = XCB_NONE;
    }
    if (colormap_ != XCB_NONE) {
      xcb_free_colormap(conn_, colormap_);
      colormap_ = XCB_NONE;
    }
    xcb_flush(conn_);
    xcb_disconnect(conn_);
    conn_ = nullptr;
  }
  screen_ = nullptr;
  hasRandr_ = false;
  randrEventBase_ = 0;
  cachedMonitors_.clear();
  monitorsDirty_ = true;
  mapped_ = false;
  lastBuffer_ = {};
}

xcb_atom_t X11Popup::internAtom(const char *name) {
  if (!conn_ || !name) return XCB_ATOM_NONE;
  auto cookie = xcb_intern_atom(conn_, 0, static_cast<uint16_t>(std::strlen(name)), name);
  auto *reply = xcb_intern_atom_reply(conn_, cookie, nullptr);
  if (!reply) return XCB_ATOM_NONE;
  const xcb_atom_t atom = reply->atom;
  std::free(reply);
  scheduleDrainQueuedEvents();
  return atom;
}

void X11Popup::setupWindowHints() {
  const xcb_atom_t wmType = internAtom("_NET_WM_WINDOW_TYPE");
  const xcb_atom_t typePopup = internAtom("_NET_WM_WINDOW_TYPE_POPUP_MENU");
  if (wmType != XCB_ATOM_NONE && typePopup != XCB_ATOM_NONE) {
    xcb_change_property(conn_, XCB_PROP_MODE_REPLACE, window_, wmType, XCB_ATOM_ATOM, 32, 1, &typePopup);
  }

  const xcb_atom_t wmState = internAtom("_NET_WM_STATE");
  const xcb_atom_t states[] = {
      internAtom("_NET_WM_STATE_ABOVE"),
      internAtom("_NET_WM_STATE_SKIP_TASKBAR"),
      internAtom("_NET_WM_STATE_SKIP_PAGER"),
  };
  if (wmState != XCB_ATOM_NONE) {
    xcb_change_property(conn_, XCB_PROP_MODE_REPLACE, window_, wmState, XCB_ATOM_ATOM, 32, 3, states);
  }

  static constexpr char kWmClass[] = "sebtype-im\0SebType";
  xcb_change_property(conn_, XCB_PROP_MODE_REPLACE, window_, XCB_ATOM_WM_CLASS, XCB_ATOM_STRING, 8, sizeof(kWmClass),
                      kWmClass);
}

void X11Popup::refreshScale() {
  if (!conn_ || !screen_) return;
  auto cookie = xcb_get_property(conn_, 0, screen_->root, XCB_ATOM_RESOURCE_MANAGER, XCB_ATOM_STRING, 0, 16384);
  auto *reply = xcb_get_property_reply(conn_, cookie, nullptr);
  if (!reply) return;
  const int len = xcb_get_property_value_length(reply);
  if (len > 0) {
    const char *val = static_cast<const char *>(xcb_get_property_value(reply));
    const float dpi = parseXftDpi(std::string_view(val, static_cast<size_t>(len)));
    scale_ = std::clamp(dpi / 96.0f, 1.0f, 4.0f);
  }
  std::free(reply);
  scheduleDrainQueuedEvents();
}

const std::vector<MonitorRect> &X11Popup::ensureMonitors() {
  if (!monitorsDirty_) return cachedMonitors_;
  cachedMonitors_.clear();
  monitorsDirty_ = false;
  if (!conn_ || !screen_ || !hasRandr_) return cachedMonitors_;

  auto resCookie = xcb_randr_get_screen_resources_current(conn_, screen_->root);
  auto *res = xcb_randr_get_screen_resources_current_reply(conn_, resCookie, nullptr);
  if (!res) {
    scheduleDrainQueuedEvents();
    return cachedMonitors_;
  }

  const int nCrtc = xcb_randr_get_screen_resources_current_crtcs_length(res);
  xcb_randr_crtc_t *crtcs = xcb_randr_get_screen_resources_current_crtcs(res);
  const xcb_timestamp_t ts = res->config_timestamp;

  for (int i = 0; i < nCrtc; ++i) {
    auto cCookie = xcb_randr_get_crtc_info(conn_, crtcs[i], ts);
    auto *ci = xcb_randr_get_crtc_info_reply(conn_, cCookie, nullptr);
    if (ci) {
      if (ci->width > 0 && ci->height > 0) {
        cachedMonitors_.push_back({ci->x, ci->y, static_cast<int32_t>(ci->x) + static_cast<int32_t>(ci->width),
                                   static_cast<int32_t>(ci->y) + static_cast<int32_t>(ci->height)});
      }
      std::free(ci);
    }
  }
  std::free(res);
  scheduleDrainQueuedEvents();
  return cachedMonitors_;
}

float X11Popup::monitorLogicalWidth(const CaretRect &caret) {
  if (!connected() || !screen_) return 1200.0f;
  const auto &monitors = ensureMonitors();
  return monitorLogicalWidthForCaret(caret, monitors, screen_->width_in_pixels, scale_);
}

bool X11Popup::present(const RenderedBuffer &buffer, const CaretRect &caret) {
  if (!connected() || buffer.empty()) return false;
  if (xcb_connection_has_error(conn_)) {
    stop();
    return false;
  }

  lastBuffer_ = buffer;
  curW_ = buffer.physWidth;
  curH_ = buffer.physHeight;

  const auto &monitors = ensureMonitors();
  const auto [x, y] =
      placePopupRect(caret, curW_, curH_, monitors, screen_->width_in_pixels, screen_->height_in_pixels);

  const uint32_t cfgVals[] = {
      static_cast<uint32_t>(x),
      static_cast<uint32_t>(y),
      static_cast<uint32_t>(curW_),
      static_cast<uint32_t>(curH_),
      XCB_STACK_MODE_ABOVE,
  };
  xcb_configure_window(conn_, window_,
                       XCB_CONFIG_WINDOW_X | XCB_CONFIG_WINDOW_Y | XCB_CONFIG_WINDOW_WIDTH | XCB_CONFIG_WINDOW_HEIGHT |
                           XCB_CONFIG_WINDOW_STACK_MODE,
                       cfgVals);
  if (!mapped_) {
    xcb_map_window(conn_, window_);
    mapped_ = true;
  }
  blitLastBuffer();
  xcb_flush(conn_);
  return true;
}

void X11Popup::reposition(const CaretRect &caret) {
  if (!connected() || !mapped_) return;
  const auto &monitors = ensureMonitors();
  const auto [x, y] =
      placePopupRect(caret, curW_, curH_, monitors, screen_->width_in_pixels, screen_->height_in_pixels);
  const uint32_t cfgVals[] = {static_cast<uint32_t>(x), static_cast<uint32_t>(y)};
  xcb_configure_window(conn_, window_, XCB_CONFIG_WINDOW_X | XCB_CONFIG_WINDOW_Y, cfgVals);
  xcb_flush(conn_);
}

void X11Popup::blitLastBuffer() {
  if (!connected() || lastBuffer_.empty()) return;
  // xcb_put_image expects tightly packed rows (stride == physWidth * 4 for 32-bit ZPixmap).
  const size_t rowBytes = static_cast<size_t>(lastBuffer_.physWidth) * 4u;
  if (static_cast<size_t>(lastBuffer_.stride) == rowBytes) {
    xcb_put_image(conn_, XCB_IMAGE_FORMAT_Z_PIXMAP, window_, gc_, static_cast<uint16_t>(lastBuffer_.physWidth),
                  static_cast<uint16_t>(lastBuffer_.physHeight), 0, 0, 0, depth_,
                  static_cast<uint32_t>(lastBuffer_.argb32.size()), lastBuffer_.argb32.data());
  } else {
    std::vector<uint8_t> packed(rowBytes * static_cast<size_t>(lastBuffer_.physHeight));
    for (int y = 0; y < lastBuffer_.physHeight; ++y) {
      std::memcpy(packed.data() + static_cast<size_t>(y) * rowBytes,
                  lastBuffer_.argb32.data() + static_cast<size_t>(y) * static_cast<size_t>(lastBuffer_.stride),
                  rowBytes);
    }
    xcb_put_image(conn_, XCB_IMAGE_FORMAT_Z_PIXMAP, window_, gc_, static_cast<uint16_t>(lastBuffer_.physWidth),
                  static_cast<uint16_t>(lastBuffer_.physHeight), 0, 0, 0, depth_, static_cast<uint32_t>(packed.size()),
                  packed.data());
  }
}

void X11Popup::hide() {
  if (!connected() || !mapped_) return;
  xcb_unmap_window(conn_, window_);
  xcb_flush(conn_);
  mapped_ = false;
}

void X11Popup::dispatchEvent(xcb_generic_event_t *ev) {
  const uint8_t type = ev->response_type & ~0x80u;
  if (hasRandr_ &&
      (type == randrEventBase_ + XCB_RANDR_SCREEN_CHANGE_NOTIFY || type == randrEventBase_ + XCB_RANDR_NOTIFY)) {
    monitorsDirty_ = true;
    return;
  }
  switch (type) {
    case XCB_EXPOSE: {
      auto *ex = reinterpret_cast<xcb_expose_event_t *>(ev);
      if (ex->count == 0 && mapped_) {
        blitLastBuffer();
        xcb_flush(conn_);
      }
      break;
    }
    case XCB_BUTTON_PRESS: {
      auto *bp = reinterpret_cast<xcb_button_press_event_t *>(ev);
      if (bp->detail == 4 && onScroll_) {
        onScroll_(/*nextPage=*/false);
      } else if (bp->detail == 5 && onScroll_) {
        onScroll_(/*nextPage=*/true);
      }
      break;
    }
    case XCB_BUTTON_RELEASE: {
      auto *br = reinterpret_cast<xcb_button_release_event_t *>(ev);
      if (br->detail == 1 && onClick_) {
        onClick_(static_cast<float>(br->event_x) / scale_, static_cast<float>(br->event_y) / scale_);
      }
      break;
    }
    default: break;
  }
}

void X11Popup::scheduleDrainQueuedEvents() {
  if (!event_ || !conn_) return;
  if (!drainDefer_) {
    sd_event_add_defer(event_, &drainDefer_, &X11Popup::onDrainDefer, this);
  } else {
    sd_event_source_set_enabled(drainDefer_, SD_EVENT_ONESHOT);
  }
}

int X11Popup::onDrainDefer(sd_event_source *, void *userdata) {
  auto *self = static_cast<X11Popup *>(userdata);
  self->drainQueuedEvents();
  if (self->conn_ && xcb_connection_has_error(self->conn_)) {
    self->stop();
  }
  return 0;
}

void X11Popup::drainQueuedEvents() {
  if (!conn_) return;
  while (xcb_generic_event_t *ev = xcb_poll_for_queued_event(conn_)) {
    dispatchEvent(ev);
    std::free(ev);
  }
}

void X11Popup::handleXcbEvents() {
  if (!conn_) return;
  while (xcb_generic_event_t *ev = xcb_poll_for_event(conn_)) {
    dispatchEvent(ev);
    std::free(ev);
  }
  if (xcb_connection_has_error(conn_)) {
    stop();
  }
}

int X11Popup::onXcbIo(sd_event_source *, int, uint32_t revents, void *userdata) {
  auto *self = static_cast<X11Popup *>(userdata);
  if (revents & (EPOLLHUP | EPOLLERR)) {
    self->stop();
    return 0;
  }
  self->handleXcbEvents();
  return 0;
}

}  // namespace sebtype::daemon::ui
