// SebType Apache-2.0 Wayland overlay popup surface (zwp_input_panel_surface_v1 + wl_shm + fractional scale).
// Written from scratch for SebType. Apache-2.0, SebType.
#pragma once

#include "candidate_renderer.h"

#include <wayland-client.h>

#include <cstddef>
#include <cstdint>
#include <functional>
#include <unordered_map>
#include <vector>

struct zwp_input_panel_v1;
struct zwp_input_panel_surface_v1;
struct wp_viewporter;
struct wp_viewport;
struct wp_fractional_scale_manager_v1;
struct wp_fractional_scale_v1;

namespace sebtype::daemon::ui {

class WaylandPopup {
 public:
  using ClickCallback = std::function<void(float logicalX, float logicalY)>;
  using ScrollCallback = std::function<void(bool nextPage)>;
  using ScaleCallback = std::function<void(float scale)>;

  WaylandPopup(wl_display *display, wl_compositor *compositor, wl_shm *shm, zwp_input_panel_v1 *inputPanel,
               wp_viewporter *viewporter, wp_fractional_scale_manager_v1 *fractionalScaleMgr, wl_seat *seat);
  ~WaylandPopup();

  WaylandPopup(const WaylandPopup &) = delete;
  WaylandPopup &operator=(const WaylandPopup &) = delete;

  bool isReady() const {
    return display_ != nullptr && compositor_ != nullptr && shm_ != nullptr && inputPanel_ != nullptr;
  }
  bool isMapped() const { return mapped_; }
  float scale() const { return scale_; }
  float maxLogicalWidth() const;

  void setOutputLogicalWidth(wl_output *output, float logicalWidth);
  void setOutputScale(wl_output *output, int32_t integerScale);
  void removeOutput(wl_output *output);

  void setClickCallback(ClickCallback cb) { onClick_ = std::move(cb); }
  void setScrollCallback(ScrollCallback cb) { onScroll_ = std::move(cb); }
  void setScaleCallback(ScaleCallback cb) { onScaleChanged_ = std::move(cb); }

  bool present(const RenderedBuffer &buffer);
  // Destroys panelSurface_ + wl_surface on hide so KWin tears down InputPanelV1Window cleanly
  // (avoiding wasUnmapped()/stale geometry across hides & focus changes, #834), while preserving
  // the cached fractional scale so reopened popups render crisply on frame 1.
  void hide();

 private:
  struct BufferSlot {
    WaylandPopup *owner = nullptr;
    wl_buffer *buffer = nullptr;
    void *data = nullptr;
    size_t byteSize = 0;
    int width = 0;
    int height = 0;
    int stride = 0;
    bool busy = false;
  };

  bool ensureSurface();
  void destroySurface(bool flush);
  bool ensureSlot(BufferSlot &slot, int width, int height);
  void destroySlot(BufferSlot &slot);
  void bindPointer();
  void destroyPointer();

  static void onBufferRelease(void *data, wl_buffer *buf);
  static void onSurfaceEnter(void *data, wl_surface *surf, wl_output *out);
  static void onSurfaceLeave(void *data, wl_surface *surf, wl_output *out);
  static void onSurfacePreferredScale(void *data, wl_surface *surf, int32_t factor);
  static void onSurfacePreferredTransform(void *data, wl_surface *surf, uint32_t transform);
  static void onFractionalScale(void *data, wp_fractional_scale_v1 *fs, uint32_t scale120);
  static void onSeatCapabilities(void *data, wl_seat *seat, uint32_t caps);
  static void onSeatName(void *data, wl_seat *seat, const char *name);

  static void onPointerEnter(void *data, wl_pointer *ptr, uint32_t serial, wl_surface *surf, wl_fixed_t sx,
                             wl_fixed_t sy);
  static void onPointerLeave(void *data, wl_pointer *ptr, uint32_t serial, wl_surface *surf);
  static void onPointerMotion(void *data, wl_pointer *ptr, uint32_t time, wl_fixed_t sx, wl_fixed_t sy);
  static void onPointerButton(void *data, wl_pointer *ptr, uint32_t serial, uint32_t time, uint32_t button,
                              uint32_t state);
  static void onPointerAxis(void *data, wl_pointer *ptr, uint32_t time, uint32_t axis, wl_fixed_t value);
  static void onPointerFrame(void *data, wl_pointer *ptr);
  static void onPointerAxisSource(void *data, wl_pointer *ptr, uint32_t source);
  static void onPointerAxisStop(void *data, wl_pointer *ptr, uint32_t time, uint32_t axis);
  static void onPointerAxisDiscrete(void *data, wl_pointer *ptr, uint32_t axis, int32_t discrete);
  static void onPointerAxisValue120(void *data, wl_pointer *ptr, uint32_t axis, int32_t value120);
  static void onPointerAxisRelativeDir(void *data, wl_pointer *ptr, uint32_t axis, uint32_t dir);
#ifdef WL_POINTER_WARP_SINCE_VERSION
  static void onPointerWarp(void *data, wl_pointer *ptr, wl_fixed_t sx, wl_fixed_t sy);
#endif

  wl_display *display_ = nullptr;
  wl_compositor *compositor_ = nullptr;
  wl_shm *shm_ = nullptr;
  zwp_input_panel_v1 *inputPanel_ = nullptr;
  wp_viewporter *viewporter_ = nullptr;
  wp_fractional_scale_manager_v1 *fractionalScaleMgr_ = nullptr;
  wl_seat *seat_ = nullptr;

  wl_surface *surface_ = nullptr;
  zwp_input_panel_surface_v1 *panelSurface_ = nullptr;
  wp_viewport *viewport_ = nullptr;
  wp_fractional_scale_v1 *fractionalScale_ = nullptr;
  wl_pointer *pointer_ = nullptr;

  BufferSlot buffers_[2];
  int nextSlot_ = 0;
  bool mapped_ = false;
  bool hasFractionalScale_ = false;
  bool receivedScaleForSurface_ = false;
  float scale_ = 1.0f;

  bool pointerOnSurface_ = false;
  float pointerX_ = 0.0f;
  float pointerY_ = 0.0f;
  double axisAccum_ = 0.0;
  int32_t axis120Accum_ = 0;
  bool gotAxis120ThisFrame_ = false;

  std::unordered_map<wl_output *, float> outputWidths_;
  std::unordered_map<wl_output *, int32_t> outputScales_;
  std::vector<wl_output *> enteredOutputs_;

  ClickCallback onClick_;
  ScrollCallback onScroll_;
  ScaleCallback onScaleChanged_;
};

}  // namespace sebtype::daemon::ui
