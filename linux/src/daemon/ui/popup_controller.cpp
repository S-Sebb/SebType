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
  if (renderer_.config().vertical) {
    collapse();
  }
  renderer_.loadKdeColorsFromDisk();
  if (x11Popup_ && x11Popup_->connected()) {
    x11Popup_->refreshScale();
  }
}

void PopupController::collapse(bool clearSwallow) {
  expanded_.collapse(/*keepSwallow=*/!clearSwallow);
  expandedItems_.clear();
  expandedHasMore_ = false;
}

void PopupController::presentBuffer(const RenderedBuffer &buf) {
  if (buf.empty()) {
    hide(/*immediate=*/true);
    return;
  }
  if (activeBackend_ == PopupBackend::Wayland) {
    if (x11Popup_ && x11Popup_->isMapped()) x11Popup_->hide();
    if (waylandPopup_ && waylandPopup_->isReady()) {
      waylandPopup_->present(buf);
    }
  } else {
    if (waylandPopup_ && waylandPopup_->isMapped()) waylandPopup_->hide();
    if (x11Popup_ && x11Popup_->connected()) {
      x11Popup_->present(buf, lastCaret_);
    }
  }
}

void PopupController::enterExpanded() {
  if (!app_ || !hasLastCandidates_ || renderer_.config().vertical) return;
  const int ps = std::max(app_->core().pageSize(), 1);
  const int h = std::max(app_->core().highlighted(), 0);
  const int collapsedStart = (h / ps) * ps;
  const float lockedW = renderer_.lastLayout().width > 0.0f ? renderer_.lastLayout().width : keepWidth_;
  expanded_.enter(collapsedStart, h, lockedW);
  refreshExpanded(/*preserveWindow=*/false);
}

void PopupController::refreshExpanded(bool preserveWindow) {
  if (!expanded_.active() || !app_) return;
  if (!preserveWindow) {
    expandedHasMore_ = false;
    expandedItems_ = app_->core().candidateWindow(expanded_.pageStart(), expanded_.fetchCount(), expandedHasMore_);
    if (expandedItems_.empty() && expanded_.pageStart() > 0) {
      expanded_.enter(0, 0, expanded_.lockedWidth());
      expandedItems_ = app_->core().candidateWindow(0, expanded_.fetchCount(), expandedHasMore_);
    }
    if (expandedItems_.empty()) {
      collapse();
      app_->update();
      return;
    }
    expanded_.setFetchResult(static_cast<int>(expandedItems_.size()), expandedHasMore_);
  }

  const float scale = (activeBackend_ == PopupBackend::Wayland && waylandPopup_) ? waylandPopup_->scale()
                      : (activeBackend_ == PopupBackend::X11 && x11Popup_)       ? x11Popup_->scale()
                                                                                 : 1.0f;

  RenderedBuffer buf;
  for (int iter = 0; iter < 8; ++iter) {
    RenderState st = lastRenderState_;
    st.expanded = true;
    st.maxRows = kExpandedRows;
    st.forcedCols = expanded_.forcedCols();
    st.keepWidth = expanded_.lockedWidth();
    st.maxWidth = (activeBackend_ == PopupBackend::Wayland && waylandPopup_) ? waylandPopup_->maxLogicalWidth()
                  : (activeBackend_ == PopupBackend::X11 && x11Popup_)       ? x11Popup_->monitorLogicalWidth(lastCaret_)
                                                                             : st.maxWidth;
    st.page.items = expandedItems_;
    st.page.labels.clear();
    st.page.cursor = expanded_.cursor();
    st.page.hasPrev = expanded_.hasPrev();
    st.page.hasNext = expandedHasMore_;
    st.resolveCursor = [this](const ExpandedGridMetrics &m) {
      return expanded_.needsBackwardAlign(m.visibleCount) ? 0 : expanded_.applyMetrics(m);
    };

    buf = renderer_.renderCandidates(st, scale);
    const int trim = expanded_.alignBackwardTrim(static_cast<int>(renderer_.lastLayout().cells.size()));
    if (trim <= 0 || trim >= static_cast<int>(expandedItems_.size())) break;
    expandedItems_.erase(expandedItems_.begin(), expandedItems_.begin() + trim);
  }
  presentBuffer(buf);
}

bool PopupController::handleKey(const Key &key) {
  if (!app_ || (!expanded_.active() && !expanded_.hasSwallowed())) return false;
  const auto res = expanded_.handleKey(key, renderer_.lastLayout().expandedMetrics(), app_->core().pageSize());
  switch (res.kind) {
    case ExpandedKeyResult::Kind::PassThrough:
      if (!key.release && !isModifier(key.sym)) collapse();
      return false;
    case ExpandedKeyResult::Kind::Swallow:
      return true;
    case ExpandedKeyResult::Kind::Redraw:
      refreshExpanded(/*preserveWindow=*/true);
      return true;
    case ExpandedKeyResult::Kind::FetchPage:
      refreshExpanded(/*preserveWindow=*/false);
      return true;
    case ExpandedKeyResult::Kind::SelectGlobal:
      collapse();
      app_->core().selectExpandedCandidate(res.globalIndex);
      app_->update();
      return true;
    case ExpandedKeyResult::Kind::Collapse:
      if (res.globalIndex >= 0) app_->core().highlightCandidate(res.globalIndex);
      collapse();
      app_->update();
      return true;
  }
  return false;
}

void PopupController::showUpdate(PopupBackend backend, const PanelUpdate &update, Lang lang, Lang uiLang,
                                 bool traditional, const std::string &icon, const CaretRect &caret) {
  const bool hasCandidates = !update.page.empty() || (update.preeditInPanel && !update.preedit.empty()) ||
                             !update.aux.empty();
  const bool hasNotice = !update.notice.empty();

  if (!hasCandidates && !hasNotice) {
    collapse();
    if (!showingNotice_) {
      hidePopup(/*clearSwallow=*/false);
    }
    return;
  }

  activeBackend_ = backend;
  lastCaret_ = caret;

  const float scale = (backend == PopupBackend::Wayland && waylandPopup_) ? waylandPopup_->scale()
                      : (backend == PopupBackend::X11 && x11Popup_)       ? x11Popup_->scale()
                                                                          : 1.0f;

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

    if (expanded_.active()) {
      if (update.page.empty() || renderer_.config().vertical || word != pageWord_) {
        collapse();
      } else {
        lastRenderState_.preedit = update.preedit;
        lastRenderState_.preeditInPanel = update.preeditInPanel;
        lastRenderState_.aux = update.aux;
        lastRenderState_.lang = lang;
        lastRenderState_.uiLang = uiLang;
        lastRenderState_.traditional = traditional;
        lastRenderState_.maxWidth = (backend == PopupBackend::Wayland && waylandPopup_)
                                        ? waylandPopup_->maxLogicalWidth()
                                        : (backend == PopupBackend::X11 && x11Popup_)
                                              ? x11Popup_->monitorLogicalWidth(caret)
                                              : 1200.0f;
        refreshExpanded(/*preserveWindow=*/false);
        return;
      }
    }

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
    collapse();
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

  presentBuffer(buf);
}

void PopupController::repositionX11(const CaretRect &caret) {
  lastCaret_ = caret;
  if (activeBackend_ == PopupBackend::X11 && x11Popup_ && x11Popup_->isMapped()) {
    x11Popup_->reposition(caret);
  }
}

void PopupController::hidePopup(bool clearSwallow) {
  disarmNoticeTimer();
  collapse(clearSwallow);
  showingNotice_ = false;
  hasLastCandidates_ = false;
  pageWord_.clear();
  keepWidth_ = 0.0f;
  if (waylandPopup_) waylandPopup_->hide();
  if (x11Popup_) x11Popup_->hide();
}

void PopupController::hide(bool) { hidePopup(/*clearSwallow=*/true); }

void PopupController::hideNotice() {
  if (showingNotice_) {
    hidePopup(/*clearSwallow=*/false);
  }
}

void PopupController::handleClick(float logicalX, float logicalY) {
  if (!app_ || showingNotice_) return;
  const int at = renderer_.lastLayout().hit(logicalX, logicalY);
  if (at == CandidateLayout::kExpand) {
    if (!expanded_.active()) {
      enterExpanded();
    } else {
      const int globalCur = expanded_.globalCursor();
      collapse();
      if (globalCur >= 0) app_->core().highlightCandidate(globalCur);
      app_->update();
    }
    return;
  }
  if (expanded_.active()) {
    if (at >= 0) {
      const int globalIdx = expanded_.pageStart() + at;
      collapse();
      app_->core().selectExpandedCandidate(globalIdx);
      app_->update();
    } else if (at == CandidateLayout::kPrev || at == CandidateLayout::kNext) {
      const auto &l = renderer_.lastLayout();
      const int visible = static_cast<int>(l.cells.size());
      const bool moved = (at == CandidateLayout::kNext)
                             ? expanded_.pageNext(visible, l.gridCols)
                             : expanded_.pagePrev(visible, app_->core().pageSize());
      if (moved) refreshExpanded(/*preserveWindow=*/false);
    }
    return;
  }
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
  if (expanded_.active()) {
    const auto &l = renderer_.lastLayout();
    const int visible = static_cast<int>(l.cells.size());
    const bool moved = nextPage ? expanded_.pageNext(visible, l.gridCols)
                                : expanded_.pagePrev(visible, app_->core().pageSize());
    if (moved) refreshExpanded(/*preserveWindow=*/false);
    return;
  }
  const auto &l = renderer_.lastLayout();
  if (nextPage ? l.hasNext : l.hasPrev) {
    app_->core().changePage(nextPage);
    app_->update();
  }
}

void PopupController::handleScaleChanged(float newScale) {
  if (activeBackend_ != PopupBackend::Wayland || !waylandPopup_ || !waylandPopup_->isMapped()) return;
  if (expanded_.active()) {
    refreshExpanded(/*preserveWindow=*/true);
    return;
  }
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
