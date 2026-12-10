// SebType Apache-2.0 Wayland overlay popup surface (zwp_input_panel_surface_v1 + wl_shm + fractional scale).
// Written from scratch for SebType. Apache-2.0, SebType.
#include "wayland_popup.h"

#include "fractional-scale-v1-client-protocol.h"
#include "input-method-unstable-v1-client-protocol.h"
#include "viewporter-client-protocol.h"

#include <linux/input-event-codes.h>
#include <sys/mman.h>
#include <unistd.h>

#include <algorithm>
#include <cmath>
#include <cstring>

namespace sebtype::daemon::ui {

namespace {
constexpr double kAxisStepThreshold = 15.0;
constexpr float kPopupMarginLogical = 24.0f;
constexpr float kMinMaxWidthLogical = 240.0f;
constexpr float kDefaultMonitorWidthPx = 1920.0f;
}  // namespace

void WaylandPopup::setOutputLogicalWidth(wl_output *output, float logicalWidth) {
  if (!output || logicalWidth <= 0.0f) return;
  outputWidths_[output] = logicalWidth;
}

void WaylandPopup::removeOutput(wl_output *output) {
  outputWidths_.erase(output);
  std::erase(enteredOutputs_, output);
}

float WaylandPopup::maxLogicalWidth() const {
  float best = 0.0f;
  for (wl_output *out : enteredOutputs_) {
    if (auto it = outputWidths_.find(out); it != outputWidths_.end() && it->second > 0.0f) {
      best = (best == 0.0f) ? it->second : std::min(best, it->second);
    }
  }
  if (best == 0.0f) {
    for (const auto &[_, w] : outputWidths_) {
      if (w > 0.0f) best = (best == 0.0f) ? w : std::min(best, w);
    }
  }
  if (best == 0.0f) {
    best = kDefaultMonitorWidthPx / std::max(1.0f, scale_);
  }
  return std::max(kMinMaxWidthLogical, best - kPopupMarginLogical);
}

WaylandPopup::WaylandPopup(wl_display *display, wl_compositor *compositor, wl_shm *shm,
                           zwp_input_panel_v1 *inputPanel, wp_viewporter *viewporter,
                           wp_fractional_scale_manager_v1 *fractionalScaleMgr, wl_seat *seat)
    : display_(display),
      compositor_(compositor),
      shm_(shm),
      inputPanel_(inputPanel),
      viewporter_(viewporter),
      fractionalScaleMgr_(fractionalScaleMgr),
      seat_(seat) {
  buffers_[0].owner = this;
  buffers_[1].owner = this;

  if (!display_ || !compositor_ || !shm_ || !inputPanel_) return;

  surface_ = wl_compositor_create_surface(compositor_);
  if (!surface_) return;

  static const wl_surface_listener kSurfaceListener = {
      &WaylandPopup::onSurfaceEnter,
      &WaylandPopup::onSurfaceLeave,
      &WaylandPopup::onSurfacePreferredScale,
      &WaylandPopup::onSurfacePreferredTransform,
  };
  wl_surface_add_listener(surface_, &kSurfaceListener, this);

  panelSurface_ = zwp_input_panel_v1_get_input_panel_surface(inputPanel_, surface_);
  if (panelSurface_) {
    zwp_input_panel_surface_v1_set_overlay_panel(panelSurface_);
  }

  if (viewporter_) {
    viewport_ = wp_viewporter_get_viewport(viewporter_, surface_);
  }

  if (fractionalScaleMgr_) {
    fractionalScale_ = wp_fractional_scale_manager_v1_get_fractional_scale(fractionalScaleMgr_, surface_);
    if (fractionalScale_) {
      static const wp_fractional_scale_v1_listener kFsListener = {
          &WaylandPopup::onFractionalScale,
      };
      wp_fractional_scale_v1_add_listener(fractionalScale_, &kFsListener, this);
    }
  }

  if (seat_) {
    static const wl_seat_listener kSeatListener = {
        &WaylandPopup::onSeatCapabilities,
        &WaylandPopup::onSeatName,
    };
    wl_seat_add_listener(seat_, &kSeatListener, this);
  }
}

WaylandPopup::~WaylandPopup() {
  hide();
  destroyPointer();
  destroySlot(buffers_[0]);
  destroySlot(buffers_[1]);
  if (fractionalScale_) {
    wp_fractional_scale_v1_destroy(fractionalScale_);
    fractionalScale_ = nullptr;
  }
  if (viewport_) {
    wp_viewport_destroy(viewport_);
    viewport_ = nullptr;
  }
  if (panelSurface_) {
    zwp_input_panel_surface_v1_destroy(panelSurface_);
    panelSurface_ = nullptr;
  }
  if (surface_) {
    wl_surface_destroy(surface_);
    surface_ = nullptr;
  }
}

bool WaylandPopup::ensureSlot(BufferSlot &slot, int width, int height) {
  if (slot.buffer && slot.width == width && slot.height == height) return true;
  destroySlot(slot);

  const int stride = width * 4;
  const size_t byteSize = static_cast<size_t>(stride) * static_cast<size_t>(height);
  const int fd = ::memfd_create("sebtype-popup", MFD_CLOEXEC);
  if (fd < 0) return false;
  if (::ftruncate(fd, static_cast<off_t>(byteSize)) < 0) {
    ::close(fd);
    return false;
  }

  void *mapped = ::mmap(nullptr, byteSize, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
  if (mapped == MAP_FAILED) {
    ::close(fd);
    return false;
  }

  wl_shm_pool *pool = wl_shm_create_pool(shm_, fd, static_cast<int32_t>(byteSize));
  ::close(fd);
  if (!pool) {
    ::munmap(mapped, byteSize);
    return false;
  }

  wl_buffer *buf = wl_shm_pool_create_buffer(pool, 0, width, height, stride, WL_SHM_FORMAT_ARGB8888);
  wl_shm_pool_destroy(pool);
  if (!buf) {
    ::munmap(mapped, byteSize);
    return false;
  }

  static const wl_buffer_listener kBufListener = {
      &WaylandPopup::onBufferRelease,
  };
  wl_buffer_add_listener(buf, &kBufListener, &slot);

  slot.buffer = buf;
  slot.data = mapped;
  slot.byteSize = byteSize;
  slot.width = width;
  slot.height = height;
  slot.stride = stride;
  slot.busy = false;
  return true;
}

void WaylandPopup::destroySlot(BufferSlot &slot) {
  if (slot.buffer) {
    wl_buffer_destroy(slot.buffer);
    slot.buffer = nullptr;
  }
  if (slot.data) {
    ::munmap(slot.data, slot.byteSize);
    slot.data = nullptr;
  }
  slot.byteSize = 0;
  slot.width = 0;
  slot.height = 0;
  slot.stride = 0;
  slot.busy = false;
}

bool WaylandPopup::present(const RenderedBuffer &buffer) {
  if (!isReady() || buffer.empty()) return false;

  int idx = nextSlot_;
  if (buffers_[idx].busy && !buffers_[1 - idx].busy) {
    idx = 1 - idx;
  }
  BufferSlot &slot = buffers_[idx];
  if (slot.busy) {
    // Both buffers are currently busy; recreate this slot cleanly so we never mutate an in-flight buffer.
    destroySlot(slot);
  }
  if (!ensureSlot(slot, buffer.physWidth, buffer.physHeight)) return false;

  const int copyBytes = std::min(slot.stride, buffer.stride);
  auto *dst = static_cast<uint8_t *>(slot.data);
  for (int y = 0; y < buffer.physHeight; ++y) {
    std::memcpy(dst + static_cast<size_t>(y) * static_cast<size_t>(slot.stride),
                buffer.argb32.data() + static_cast<size_t>(y) * static_cast<size_t>(buffer.stride),
                static_cast<size_t>(copyBytes));
  }

  slot.busy = true;
  nextSlot_ = 1 - idx;

  wl_surface_attach(surface_, slot.buffer, 0, 0);
  if (viewport_) {
    wp_viewport_set_destination(viewport_, buffer.logicalWidth, buffer.logicalHeight);
  } else {
    wl_surface_set_buffer_scale(surface_, std::max(1, static_cast<int>(std::lround(buffer.scale))));
  }
  wl_surface_damage_buffer(surface_, 0, 0, buffer.physWidth, buffer.physHeight);
  wl_surface_commit(surface_);
  wl_display_flush(display_);
  mapped_ = true;
  return true;
}

void WaylandPopup::hide() {
  if (!mapped_ || !surface_ || !display_) return;
  wl_surface_attach(surface_, nullptr, 0, 0);
  wl_surface_commit(surface_);
  wl_display_flush(display_);
  mapped_ = false;
  pointerOnSurface_ = false;
  axisAccum_ = 0.0;
  axis120Accum_ = 0;
}

void WaylandPopup::bindPointer() {
  if (pointer_ || !seat_) return;
  pointer_ = wl_seat_get_pointer(seat_);
  if (!pointer_) return;
  static const wl_pointer_listener kPtrListener = {
      &WaylandPopup::onPointerEnter,
      &WaylandPopup::onPointerLeave,
      &WaylandPopup::onPointerMotion,
      &WaylandPopup::onPointerButton,
      &WaylandPopup::onPointerAxis,
      &WaylandPopup::onPointerFrame,
      &WaylandPopup::onPointerAxisSource,
      &WaylandPopup::onPointerAxisStop,
      &WaylandPopup::onPointerAxisDiscrete,
      &WaylandPopup::onPointerAxisValue120,
      &WaylandPopup::onPointerAxisRelativeDir,
#ifdef WL_POINTER_WARP_SINCE_VERSION
      &WaylandPopup::onPointerWarp,
#endif
  };
  wl_pointer_add_listener(pointer_, &kPtrListener, this);
}

void WaylandPopup::destroyPointer() {
  if (!pointer_) return;
  if (wl_proxy_get_version(reinterpret_cast<wl_proxy *>(pointer_)) >= WL_POINTER_RELEASE_SINCE_VERSION) {
    wl_pointer_release(pointer_);
  } else {
    wl_pointer_destroy(pointer_);
  }
  pointer_ = nullptr;
  pointerOnSurface_ = false;
}

void WaylandPopup::onBufferRelease(void *data, wl_buffer *) {
  auto *slot = static_cast<BufferSlot *>(data);
  slot->busy = false;
}

void WaylandPopup::onSurfaceEnter(void *data, wl_surface *, wl_output *out) {
  auto *self = static_cast<WaylandPopup *>(data);
  if (out && std::ranges::find(self->enteredOutputs_, out) == self->enteredOutputs_.end()) {
    self->enteredOutputs_.push_back(out);
  }
}

void WaylandPopup::onSurfaceLeave(void *data, wl_surface *, wl_output *out) {
  auto *self = static_cast<WaylandPopup *>(data);
  std::erase(self->enteredOutputs_, out);
}

void WaylandPopup::onSurfacePreferredScale(void *data, wl_surface *, int32_t factor) {
  auto *self = static_cast<WaylandPopup *>(data);
  if (self->hasFractionalScale_ || factor <= 0) return;
  const float next = std::clamp(static_cast<float>(factor), 1.0f, 4.0f);
  if (std::abs(next - self->scale_) > 1e-3f) {
    self->scale_ = next;
    if (self->mapped_ && self->onScaleChanged_) self->onScaleChanged_(self->scale_);
  }
}

void WaylandPopup::onSurfacePreferredTransform(void *, wl_surface *, uint32_t) {}

void WaylandPopup::onFractionalScale(void *data, wp_fractional_scale_v1 *, uint32_t scale120) {
  auto *self = static_cast<WaylandPopup *>(data);
  if (scale120 == 0) return;
  self->hasFractionalScale_ = true;
  const float next = std::clamp(static_cast<float>(scale120) / 120.0f, 0.5f, 4.0f);
  if (std::abs(next - self->scale_) > 1e-3f) {
    self->scale_ = next;
    if (self->mapped_ && self->onScaleChanged_) self->onScaleChanged_(self->scale_);
  }
}

void WaylandPopup::onSeatCapabilities(void *data, wl_seat *, uint32_t caps) {
  auto *self = static_cast<WaylandPopup *>(data);
  if (caps & WL_SEAT_CAPABILITY_POINTER) {
    self->bindPointer();
  } else {
    self->destroyPointer();
  }
}

void WaylandPopup::onSeatName(void *, wl_seat *, const char *) {}

void WaylandPopup::onPointerEnter(void *data, wl_pointer *, uint32_t, wl_surface *surf, wl_fixed_t sx, wl_fixed_t sy) {
  auto *self = static_cast<WaylandPopup *>(data);
  self->pointerOnSurface_ = (surf == self->surface_);
  if (self->pointerOnSurface_) {
    self->pointerX_ = static_cast<float>(wl_fixed_to_double(sx));
    self->pointerY_ = static_cast<float>(wl_fixed_to_double(sy));
  }
}

void WaylandPopup::onPointerLeave(void *data, wl_pointer *, uint32_t, wl_surface *surf) {
  auto *self = static_cast<WaylandPopup *>(data);
  if (surf == self->surface_) {
    self->pointerOnSurface_ = false;
    self->axisAccum_ = 0.0;
    self->axis120Accum_ = 0;
  }
}

void WaylandPopup::onPointerMotion(void *data, wl_pointer *, uint32_t, wl_fixed_t sx, wl_fixed_t sy) {
  auto *self = static_cast<WaylandPopup *>(data);
  if (!self->pointerOnSurface_) return;
  self->pointerX_ = static_cast<float>(wl_fixed_to_double(sx));
  self->pointerY_ = static_cast<float>(wl_fixed_to_double(sy));
}

void WaylandPopup::onPointerButton(void *data, wl_pointer *, uint32_t, uint32_t, uint32_t button, uint32_t state) {
  auto *self = static_cast<WaylandPopup *>(data);
  if (!self->pointerOnSurface_ || !self->mapped_) return;
  if (button == BTN_LEFT && state == WL_POINTER_BUTTON_STATE_RELEASED && self->onClick_) {
    self->onClick_(self->pointerX_, self->pointerY_);
  }
}

void WaylandPopup::onPointerAxis(void *data, wl_pointer *, uint32_t, uint32_t axis, wl_fixed_t value) {
  auto *self = static_cast<WaylandPopup *>(data);
  if (!self->pointerOnSurface_ || !self->mapped_ || axis != WL_POINTER_AXIS_VERTICAL_SCROLL) return;
  if (self->gotAxis120ThisFrame_) return;
  self->axisAccum_ += wl_fixed_to_double(value);
  while (self->axisAccum_ >= kAxisStepThreshold) {
    self->axisAccum_ -= kAxisStepThreshold;
    if (self->onScroll_) self->onScroll_(/*nextPage=*/true);
  }
  while (self->axisAccum_ <= -kAxisStepThreshold) {
    self->axisAccum_ += kAxisStepThreshold;
    if (self->onScroll_) self->onScroll_(/*nextPage=*/false);
  }
}

void WaylandPopup::onPointerFrame(void *data, wl_pointer *) {
  auto *self = static_cast<WaylandPopup *>(data);
  self->gotAxis120ThisFrame_ = false;
}

void WaylandPopup::onPointerAxisSource(void *, wl_pointer *, uint32_t) {}
void WaylandPopup::onPointerAxisStop(void *, wl_pointer *, uint32_t, uint32_t) {}
void WaylandPopup::onPointerAxisDiscrete(void *, wl_pointer *, uint32_t, int32_t) {}

void WaylandPopup::onPointerAxisValue120(void *data, wl_pointer *, uint32_t axis, int32_t value120) {
  auto *self = static_cast<WaylandPopup *>(data);
  if (!self->pointerOnSurface_ || !self->mapped_ || axis != WL_POINTER_AXIS_VERTICAL_SCROLL) return;
  self->gotAxis120ThisFrame_ = true;
  self->axisAccum_ = 0.0;
  self->axis120Accum_ += value120;
  while (self->axis120Accum_ >= 120) {
    self->axis120Accum_ -= 120;
    if (self->onScroll_) self->onScroll_(/*nextPage=*/true);
  }
  while (self->axis120Accum_ <= -120) {
    self->axis120Accum_ += 120;
    if (self->onScroll_) self->onScroll_(/*nextPage=*/false);
  }
}

void WaylandPopup::onPointerAxisRelativeDir(void *, wl_pointer *, uint32_t, uint32_t) {}

#ifdef WL_POINTER_WARP_SINCE_VERSION
void WaylandPopup::onPointerWarp(void *data, wl_pointer *, wl_fixed_t sx, wl_fixed_t sy) {
  auto *self = static_cast<WaylandPopup *>(data);
  if (!self->pointerOnSurface_) return;
  self->pointerX_ = static_cast<float>(wl_fixed_to_double(sx));
  self->pointerY_ = static_cast<float>(wl_fixed_to_double(sy));
}
#endif

}  // namespace sebtype::daemon::ui
