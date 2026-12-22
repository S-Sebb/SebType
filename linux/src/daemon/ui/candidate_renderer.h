// SebType Linux daemon: Cairo + Pango ARGB32 software renderer for Picnic & KDE System popups.
// Apache-2.0, SebType.
#pragma once

#include "candidate_layout.h"

#include <cairo/cairo.h>
#include <sebtype_capi.hpp>

#include <cstdint>
#include <filesystem>
#include <string>
#include <vector>

namespace sebtype::daemon::ui {

// Rendered premultiplied ARGB32 image (CAIRO_FORMAT_ARGB32 native-endian byte order).
struct RenderedBuffer {
  int logicalWidth = 0;
  int logicalHeight = 0;
  int physWidth = 0;
  int physHeight = 0;
  int stride = 0;
  float scale = 1.0f;
  std::vector<uint8_t> argb32;

  bool empty() const { return physWidth <= 0 || physHeight <= 0 || argb32.empty(); }
  bool savePng(const std::string &path) const;
};

struct RenderState {
  Preedit preedit;
  bool preeditInPanel = false;
  std::string aux;
  Page page;
  Lang lang = Lang::Chinese;
  Lang uiLang = Lang::English;
  bool traditional = false;
  float keepWidth = 0.0f;
  float maxWidth = 10000.0f;
  bool expanded = false;
  int maxRows = kExpandedRows;
  int forcedCols = 0;
  // Optional callback invoked after expanded layout computes rows & cell centers to resolve pending
  // cursor placement (e.g. Last / TopRowNearestX / BottomRowNearestX) before drawing pixels.
  std::function<int(const ExpandedGridMetrics &)> resolveCursor;
};

struct PillState {
  std::string text;
  std::string icon;
  Lang lang = Lang::English;
  Lang uiLang = Lang::English;
};

class CandidateRenderer {
 public:
  CandidateRenderer();
  ~CandidateRenderer();

  CandidateRenderer(const CandidateRenderer &) = delete;
  CandidateRenderer &operator=(const CandidateRenderer &) = delete;

  void setConfig(const CandidateConfig &config) { config_ = config; }
  const CandidateConfig &config() const { return config_; }

  void setKdeColors(const KdeColors &colors) { kdeColors_ = colors; }
  const KdeColors &kdeColors() const { return kdeColors_; }
  void loadKdeColorsFromDisk(const std::filesystem::path &kdeGlobalsPath = {});

  bool loadPigPng(const std::string &path);
  bool hasPigImage() const { return pigSurface_ != nullptr; }

  RenderedBuffer renderCandidates(const RenderState &state, float scale = 1.0f);
  RenderedBuffer renderPill(const PillState &pill, float scale = 1.0f);

  const CandidateLayout &lastLayout() const { return lastLayout_; }

 private:
  RenderedBuffer renderLayout(const CandidateLayout &layout, const Palette &palette, uint32_t borderOverride,
                              int preeditHighlight, int cursor, Lang lang, Lang uiLang, bool traditional,
                              float scale) const;

  CandidateConfig config_{};
  KdeColors kdeColors_ = breezeLightColors();
  cairo_surface_t *pigSurface_ = nullptr;
  CandidateLayout lastLayout_{};
};

}  // namespace sebtype::daemon::ui
