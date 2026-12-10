// SebType Apache-2.0 X11 32-bit ARGB override-redirect popup (for IBus/XIM on XWayland).
// Written from scratch for SebType. Apache-2.0, SebType.
#pragma once

#include "candidate_renderer.h"

#include <systemd/sd-event.h>
#include <xcb/xcb.h>

#include <cstdint>
#include <functional>
#include <string_view>
#include <utility>
#include <vector>

namespace sebtype::daemon::ui {

struct CaretRect {
  int32_t x = 0;
  int32_t y = 0;
  int32_t w = 0;
  int32_t h = 0;
  bool valid = false;
};

struct MonitorRect {
  int32_t left = 0;
  int32_t top = 0;
  int32_t right = 0;
  int32_t bottom = 0;

  bool contains(int32_t x, int32_t y) const { return x >= left && x < right && y >= top && y < bottom; }
};

// Pure helpers (unit-tested without an X11 server).
float parseXftDpi(std::string_view resourceManager);
std::pair<int32_t, int32_t> placePopupRect(const CaretRect &caret, int32_t popupW, int32_t popupH,
                                           const std::vector<MonitorRect> &monitors, int32_t screenW,
                                           int32_t screenH);
float monitorLogicalWidthForCaret(const CaretRect &caret, const std::vector<MonitorRect> &monitors,
                                  int32_t screenW, float scale);

class X11Popup {
 public:
  using ClickCallback = std::function<void(float logicalX, float logicalY)>;
  using ScrollCallback = std::function<void(bool nextPage)>;

  explicit X11Popup(sd_event *event);
  ~X11Popup();

  X11Popup(const X11Popup &) = delete;
  X11Popup &operator=(const X11Popup &) = delete;

  // Connects to $DISPLAY if available (returns false cleanly when absent).
  bool start();
  void stop();

  bool connected() const { return conn_ != nullptr && window_ != XCB_NONE; }
  bool isMapped() const { return mapped_; }
  float scale() const { return scale_; }
  float monitorLogicalWidth(const CaretRect &caret);
  void refreshScale();

  void setClickCallback(ClickCallback cb) { onClick_ = std::move(cb); }
  void setScrollCallback(ScrollCallback cb) { onScroll_ = std::move(cb); }

  bool present(const RenderedBuffer &buffer, const CaretRect &caret);
  void reposition(const CaretRect &caret);
  void hide();

 private:
  xcb_atom_t internAtom(const char *name);
  void setupWindowHints();
  const std::vector<MonitorRect> &ensureMonitors();
  void blitLastBuffer();
  void dispatchEvent(xcb_generic_event_t *ev);
  void scheduleDrainQueuedEvents();
  void drainQueuedEvents();
  void handleXcbEvents();

  static int onXcbIo(sd_event_source *src, int fd, uint32_t revents, void *userdata);
  static int onDrainDefer(sd_event_source *src, void *userdata);

  sd_event *event_ = nullptr;
  xcb_connection_t *conn_ = nullptr;
  xcb_screen_t *screen_ = nullptr;
  sd_event_source *ioSource_ = nullptr;
  sd_event_source *drainDefer_ = nullptr;

  uint8_t depth_ = 32;
  xcb_visualid_t visual_ = XCB_NONE;
  xcb_colormap_t colormap_ = XCB_NONE;
  xcb_window_t window_ = XCB_NONE;
  xcb_gcontext_t gc_ = XCB_NONE;

  bool hasRandr_ = false;
  uint8_t randrEventBase_ = 0;
  std::vector<MonitorRect> cachedMonitors_;
  bool monitorsDirty_ = true;

  bool mapped_ = false;
  float scale_ = 1.0f;
  int32_t curW_ = 1;
  int32_t curH_ = 1;
  RenderedBuffer lastBuffer_;

  ClickCallback onClick_;
  ScrollCallback onScroll_;
};

}  // namespace sebtype::daemon::ui
