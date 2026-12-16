// SebType Apache-2.0 popup controller unifying CandidateRenderer, WaylandPopup, X11Popup, and notice timer.
// Written from scratch for SebType. Apache-2.0, SebType.
#include "popup_controller.h"

#include "../app.h"

#include <cstring>
#include <fstream>
#include <sstream>

namespace sebtype::daemon::ui {

namespace {

constexpr uint64_t kNoticeDurationUs = 1000000;  // 1000 ms auto-hide for language indicator pill

std::string readTextFile(const std::filesystem::path &path) {
  std::ifstream f(path);
  if (!f) return {};
  std::ostringstream ss;
  ss << f.rdbuf();
  return ss.str();
}

}  // namespace

PopupController::PopupController(SebTypeApp *app, sd_event *event, sd_bus *bus)
    : app_(app), event_(event), bus_(bus) {}

PopupController::~PopupController() { stop(); }

void PopupController::start() {
  reloadConfig();

  if (app_) {
    const std::string pigPath = app_->locateAsset("picnic-pig.png");
    if (!pigPath.empty()) {
      renderer_.loadPigPng(pigPath);
    }

    app_->addConfigReloadListener([this] { reloadConfig(); });
    app_->addRestartListener([this] {
      hide(/*immediate=*/true);
      reloadConfig();
    });
    app_->addDebugInfoContributor([this](std::ostringstream &out) {
      out << "popup_wayland=" << (hasWaylandPopup() ? "true" : "false") << "\n"
          << "popup_x11=" << (hasX11Popup() ? "true" : "false") << "\n"
          << "popup_picnic=" << (renderer_.config().picnic ? "true" : "false") << "\n"
          << "popup_vertical=" << (renderer_.config().vertical ? "true" : "false") << "\n"
          << "popup_font_size=" << renderer_.config().fontSize << "\n";
    });
  }

  if (app_ && !app_->options().headless && event_) {
    reconnectX11();
  }

  // Subscribe to XDG Desktop Portal theme changes for instant Breeze Light/Dark switching.
  if (bus_) {
    sd_bus_match_signal(bus_, &portalSettingsSlot_, "org.freedesktop.portal.Desktop",
                        "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings", "SettingChanged",
                        &PopupController::onPortalSettingChanged, this);
  }
}

void PopupController::stop() {
  disarmNoticeTimer();
  if (noticeTimer_) {
    sd_event_source_unref(noticeTimer_);
    noticeTimer_ = nullptr;
  }
  if (portalSettingsSlot_) {
    sd_bus_slot_unref(portalSettingsSlot_);
    portalSettingsSlot_ = nullptr;
  }
  if (waylandPopup_) {
    waylandPopup_->hide();
    waylandPopup_ = nullptr;
  }
  if (x11Popup_) {
    x11Popup_->stop();
    x11Popup_.reset();
  }
}

void PopupController::setWaylandPopup(WaylandPopup *popup) {
  waylandPopup_ = popup;
  if (waylandPopup_) {
    waylandPopup_->setClickCallback([this](float x, float y) { handleClick(x, y); });
    waylandPopup_->setScrollCallback([this](bool next) { handleScroll(next); });
    waylandPopup_->setScaleCallback([this](float s) { handleScaleChanged(s); });
  }
}

void PopupController::reconnectX11() {
  if (!app_ || app_->options().headless || !event_ || hasX11Popup()) return;
  auto next = std::make_unique<X11Popup>(event_);
  if (next->start()) {
    next->setClickCallback([this](float x, float y) { handleClick(x, y); });
    next->setScrollCallback([this](bool nextPage) { handleScroll(nextPage); });
    x11Popup_ = std::move(next);
  }
}

void PopupController::reloadConfig() {
  if (app_) {
    renderer_.setConfig(CandidateConfig::parse(readTextFile(app_->settingsPath())));
  }
  renderer_.loadKdeColorsFromDisk();
  if (x11Popup_ && x11Popup_->connected()) {
    x11Popup_->refreshScale();
  }
}

void PopupController::showUpdate(PopupBackend backend, const PanelUpdate &update, Lang lang, Lang uiLang,
                                 bool traditional, const std::string &icon, const CaretRect &caret) {
  const bool hasCandidates = !update.page.empty() || (update.preeditInPanel && !update.preedit.empty()) ||
                             !update.aux.empty();
  const bool hasNotice = !update.notice.empty();

  if (!hasCandidates && !hasNotice) {
    if (!showingNotice_) {
      hide(/*immediate=*/true);
    }
    return;
  }

  activeBackend_ = backend;
  lastCaret_ = caret;

  const float scale = (backend == PopupBackend::Wayland && waylandPopup_) ? waylandPopup_->scale()
                      : (backend == PopupBackend::X11 && x11Popup_)       ? x11Popup_->scale()
                                                                          : 1.0f;

  const bool wasShowingNotice = showingNotice_;
  const bool wasShowingCandidates = hasLastCandidates_;

  RenderedBuffer buf;
  if (hasCandidates) {
    disarmNoticeTimer();
    showingNotice_ = false;

    std::vector<std::string> segs;
    int hi = -1;
    for (const auto &seg : update.preedit.segments) {
      if (seg.highlight) hi = static_cast<int>(segs.size());
      segs.push_back(seg.text);
    }
    const std::string word = pageWord(segs, hi, lang == Lang::Chinese);
    const bool alreadyVisible = (backend == PopupBackend::Wayland && waylandPopup_ && waylandPopup_->isMapped()) ||
                                (backend == PopupBackend::X11 && x11Popup_ && x11Popup_->isMapped());
    const float keepW = (alreadyVisible && hasLastCandidates_ && word == pageWord_) ? keepWidth_ : 0.0f;

    RenderState st;
    st.preedit = update.preedit;
    st.preeditInPanel = update.preeditInPanel;
    st.aux = update.aux;
    st.page = update.page;
    st.lang = lang;
    st.uiLang = uiLang;
    st.traditional = traditional;
    st.keepWidth = keepW;
    st.maxWidth = (backend == PopupBackend::Wayland && waylandPopup_) ? waylandPopup_->maxLogicalWidth()
                  : (backend == PopupBackend::X11 && x11Popup_)       ? x11Popup_->monitorLogicalWidth(caret)
                                                                      : 1200.0f;

    buf = renderer_.renderCandidates(st, scale);
    pageWord_ = word;
    keepWidth_ = renderer_.lastLayout().width;
    hasLastCandidates_ = true;
    lastRenderState_ = std::move(st);
  } else {
    // Language indicator pill.
    if (backend == PopupBackend::X11 && !caret.valid) {
      // Suppress floating language switch pills when X11 client provided no caret coordinates (#446/#717).
      hide(/*immediate=*/true);
      return;
    }
    hasLastCandidates_ = false;
    pageWord_.clear();
    keepWidth_ = 0.0f;

    PillState pill;
    pill.text = update.notice;
    pill.icon = icon;
    pill.lang = lang;
    pill.uiLang = uiLang;

    buf = renderer_.renderPill(pill, scale);
    lastPillState_ = std::move(pill);
    showingNotice_ = true;
    armNoticeTimer();
  }

  if (buf.empty()) {
    hide(/*immediate=*/true);
    return;
  }

  if (backend == PopupBackend::Wayland) {
    if (x11Popup_ && x11Popup_->isMapped()) x11Popup_->hide();
    if (waylandPopup_ && waylandPopup_->isReady()) {
      // Switching directly between a language notice pill and a candidate list tears down the
      // previous overlay InputPanelV1Window so KWin computes a fresh layout & placement (#834).
      if (waylandPopup_->isMapped() &&
          ((hasCandidates && wasShowingNotice) || (!hasCandidates && wasShowingCandidates))) {
        waylandPopup_->hide();
      }
      waylandPopup_->present(buf);
    }
  } else {
    if (waylandPopup_ && waylandPopup_->isMapped()) waylandPopup_->hide();
    if (x11Popup_ && x11Popup_->connected()) {
      x11Popup_->present(buf, caret);
    }
  }
}

void PopupController::repositionX11(const CaretRect &caret) {
  lastCaret_ = caret;
  if (activeBackend_ == PopupBackend::X11 && x11Popup_ && x11Popup_->isMapped()) {
    x11Popup_->reposition(caret);
  }
}

void PopupController::hide(bool) {
  disarmNoticeTimer();
  showingNotice_ = false;
  hasLastCandidates_ = false;
  pageWord_.clear();
  keepWidth_ = 0.0f;
  if (waylandPopup_) waylandPopup_->hide();
  if (x11Popup_) x11Popup_->hide();
}

void PopupController::hideNotice() {
  if (showingNotice_) {
    hide(/*immediate=*/true);
  }
}

void PopupController::handleClick(float logicalX, float logicalY) {
  if (!app_ || showingNotice_) return;
  const int at = renderer_.lastLayout().hit(logicalX, logicalY);
  if (at >= 0) {
    app_->core().select(at);
    app_->update();
  } else if (at == CandidateLayout::kPrev || at == CandidateLayout::kNext) {
    app_->core().changePage(at == CandidateLayout::kNext);
    app_->update();
  }
}

void PopupController::handleScroll(bool nextPage) {
  if (!app_ || showingNotice_) return;
  const auto &l = renderer_.lastLayout();
  if (nextPage ? l.hasNext : l.hasPrev) {
    app_->core().changePage(nextPage);
    app_->update();
  }
}

void PopupController::handleScaleChanged(float newScale) {
  if (activeBackend_ != PopupBackend::Wayland || !waylandPopup_ || !waylandPopup_->isMapped()) return;
  RenderedBuffer buf;
  if (hasLastCandidates_) {
    RenderState st = lastRenderState_;
    st.keepWidth = 0.0f;
    st.maxWidth = waylandPopup_->maxLogicalWidth();
    buf = renderer_.renderCandidates(st, newScale);
    keepWidth_ = renderer_.lastLayout().width;
  } else if (showingNotice_) {
    buf = renderer_.renderPill(lastPillState_, newScale);
  }
  if (!buf.empty()) {
    waylandPopup_->present(buf);
  }
}

void PopupController::armNoticeTimer() {
  if (!event_) return;
  uint64_t nowUs = 0;
  sd_event_now(event_, CLOCK_MONOTONIC, &nowUs);
  if (!noticeTimer_) {
    sd_event_add_time(event_, &noticeTimer_, CLOCK_MONOTONIC, nowUs + kNoticeDurationUs, 10000,
                      &PopupController::onNoticeTimeout, this);
  } else {
    sd_event_source_set_time(noticeTimer_, nowUs + kNoticeDurationUs);
    sd_event_source_set_enabled(noticeTimer_, SD_EVENT_ONESHOT);
  }
}

void PopupController::disarmNoticeTimer() {
  if (noticeTimer_) {
    sd_event_source_set_enabled(noticeTimer_, SD_EVENT_OFF);
  }
}

int PopupController::onNoticeTimeout(sd_event_source *, uint64_t, void *userdata) {
  auto *self = static_cast<PopupController *>(userdata);
  self->hideNotice();
  return 0;
}

int PopupController::onPortalSettingChanged(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<PopupController *>(userdata);
  const char *ns = nullptr;
  const char *key = nullptr;
  if (sd_bus_message_read(m, "ss", &ns, &key) >= 0 && ns && key) {
    if (std::strcmp(ns, "org.freedesktop.appearance") == 0 &&
        (std::strcmp(key, "color-scheme") == 0 || std::strcmp(key, "accent-color") == 0)) {
      self->renderer_.loadKdeColorsFromDisk();
    }
  }
  return 0;
}

}  // namespace sebtype::daemon::ui
