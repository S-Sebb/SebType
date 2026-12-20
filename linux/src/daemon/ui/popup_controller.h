// SebType Apache-2.0 popup controller unifying CandidateRenderer, WaylandPopup, X11Popup, and notice timer.
// Written from scratch for SebType. Apache-2.0, SebType.
#pragma once

#include "candidate_renderer.h"
#include "wayland_popup.h"
#include "x11_popup.h"

#include <systemd/sd-bus.h>
#include <systemd/sd-event.h>

#include <memory>
#include <string>

namespace sebtype::daemon {
class SebTypeApp;
struct PanelUpdate;
}  // namespace sebtype::daemon

namespace sebtype::daemon::ui {

enum class PopupBackend { Wayland, X11 };

class PopupController {
 public:
  PopupController(SebTypeApp *app, sd_event *event, sd_bus *bus = nullptr);
  ~PopupController();

  PopupController(const PopupController &) = delete;
  PopupController &operator=(const PopupController &) = delete;

  void start();
  void stop();

  void setWaylandPopup(WaylandPopup *popup);
  void reconnectX11();
  bool hasX11Popup() const { return x11Popup_ && x11Popup_->connected(); }
  bool hasWaylandPopup() const { return waylandPopup_ && waylandPopup_->isReady(); }
  const CandidateConfig &config() const { return renderer_.config(); }
  CandidateRenderer &renderer() { return renderer_; }

  void reloadConfig();

  void showUpdate(PopupBackend backend, const PanelUpdate &update, Lang lang, Lang uiLang, bool traditional,
                  const std::string &icon, const CaretRect &caret = {});
  void repositionX11(const CaretRect &caret);
  void hide(bool immediate = true);
  void hideNotice();

  bool isExpanded() const { return expanded_.active(); }
  void collapse(bool clearSwallow = false);
  // Handles navigation/selection/collapse keys while expanded; returns true when consumed.
  bool handleKey(const Key &key);
  void handleClick(float logicalX, float logicalY);
  void handleScroll(bool nextPage);

 private:
  void hidePopup(bool clearSwallow);
  void enterExpanded();
  void refreshExpanded(bool preserveWindow = false);
  void presentBuffer(const RenderedBuffer &buf);
  void handleScaleChanged(float newScale);
  void armNoticeTimer();
  void disarmNoticeTimer();

  static int onNoticeTimeout(sd_event_source *src, uint64_t usec, void *userdata);
  static int onPortalSettingChanged(sd_bus_message *m, void *userdata, sd_bus_error *err);

  SebTypeApp *app_ = nullptr;
  sd_event *event_ = nullptr;
  sd_bus *bus_ = nullptr;
  sd_bus_slot *portalSettingsSlot_ = nullptr;
  sd_event_source *noticeTimer_ = nullptr;

  CandidateRenderer renderer_;
  WaylandPopup *waylandPopup_ = nullptr;  // Non-owning (owned by WaylandIm)
  std::unique_ptr<X11Popup> x11Popup_;

  bool showingNotice_ = false;
  PopupBackend activeBackend_ = PopupBackend::Wayland;
  std::string pageWord_;
  float keepWidth_ = 0.0f;
  ExpandedGridState expanded_;
  std::vector<Candidate> expandedItems_;
  bool expandedHasMore_ = false;

  // Cached last render payload so fractional scale changes and expanded mode can re-render immediately.
  bool hasLastCandidates_ = false;
  RenderState lastRenderState_{};
  PillState lastPillState_{};
  CaretRect lastCaret_{};
};

}  // namespace sebtype::daemon::ui
