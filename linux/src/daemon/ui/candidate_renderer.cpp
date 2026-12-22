// SebType Linux daemon: Cairo + Pango ARGB32 software renderer for Picnic & KDE System popups.
// Apache-2.0, SebType.
#include "candidate_renderer.h"

#include <pango/pangocairo.h>
#include <sebtype_capi.hpp>

#include <algorithm>
#include <cmath>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <numbers>
#include <sstream>

namespace sebtype::daemon::ui {
namespace {

constexpr float kPicnicBorder = 3.0f;
constexpr float kPicnicOuterRadius = 12.0f;
constexpr float kPicnicStrokeRadius = 10.5f;
constexpr float kPicnicShadowOffsetY = 2.0f;
constexpr float kSystemBorder = 1.0f;
constexpr float kSystemRadius = 6.0f;

constexpr float kRoundCorner = 4.0f;
constexpr float kPreeditPadX = 3.0f;
constexpr float kPreeditPadY = 2.0f;
constexpr float kCandPadXHoriz = 5.0f;
constexpr float kCandPadXVert = 4.0f;
constexpr float kCandPadY = 2.0f;

constexpr float kChevronHeight = 0.50f;
constexpr float kChevronStrokeFactor = 0.12f;

void setRgb(cairo_t *cr, uint32_t rgb, double alpha = 1.0) {
  const double r = static_cast<double>((rgb >> 16) & 0xffu) / 255.0;
  const double g = static_cast<double>((rgb >> 8) & 0xffu) / 255.0;
  const double b = static_cast<double>(rgb & 0xffu) / 255.0;
  cairo_set_source_rgba(cr, r, g, b, alpha);
}

void roundedRectPath(cairo_t *cr, double x, double y, double w, double h, double radius) {
  const double r = std::min({radius, w / 2.0, h / 2.0});
  constexpr double kPi = std::numbers::pi;
  cairo_new_sub_path(cr);
  cairo_arc(cr, x + w - r, y + r, r, -kPi / 2.0, 0.0);
  cairo_arc(cr, x + w - r, y + h - r, r, 0.0, kPi / 2.0);
  cairo_arc(cr, x + r, y + h - r, r, kPi / 2.0, kPi);
  cairo_arc(cr, x + r, y + r, r, kPi, 1.5 * kPi);
  cairo_close_path(cr);
}

struct FontSpec {
  const char *family;
  const char *pangoLang;
};

FontSpec fontForLanguage(Lang lang, Lang uiLang, bool traditional) {
  if (lang == Lang::Japanese) {
    return {"Noto Sans CJK JP, Noto Sans, Sans", "ja-jp"};
  }
  if (lang == Lang::Chinese) {
    if (traditional) return {"Noto Sans CJK TC, Noto Sans CJK SC, Noto Sans, Sans", "zh-tw"};
    return {"Noto Sans CJK SC, Noto Sans, Sans", "zh-cn"};
  }
  if (uiLang == Lang::Japanese) {
    return {"Noto Sans CJK JP, Noto Sans, Sans", "ja-jp"};
  }
  if (uiLang == Lang::Chinese) {
    return {"Noto Sans CJK SC, Noto Sans, Sans", "zh-cn"};
  }
  return {"Noto Sans, Noto Sans CJK SC, Sans", "en-us"};
}

PangoFontDescription *makeFontDesc(const FontSpec &spec, int fontSizePt) {
  PangoFontDescription *desc = pango_font_description_new();
  pango_font_description_set_family(desc, spec.family);
  pango_font_description_set_weight(desc, PANGO_WEIGHT_NORMAL);
  pango_font_description_set_style(desc, PANGO_STYLE_NORMAL);
  const double fontPx = static_cast<double>(std::clamp(fontSizePt, 8, 72)) * (96.0 / 72.0);
  pango_font_description_set_absolute_size(desc, fontPx * PANGO_SCALE);
  return desc;
}

void configurePangoContext(cairo_t *cr, PangoLayout *layout, const FontSpec &spec, PangoFontDescription *desc) {
  PangoContext *ctx = pango_layout_get_context(layout);
  pango_context_set_language(ctx, pango_language_from_string(spec.pangoLang));

  // Grayscale antialiasing avoids subpixel LCD color fringes on transparent ARGB32 popups.
  cairo_font_options_t *opts = cairo_font_options_create();
  cairo_font_options_set_antialias(opts, CAIRO_ANTIALIAS_GRAY);
  cairo_font_options_set_hint_style(opts, CAIRO_HINT_STYLE_SLIGHT);
  cairo_font_options_set_hint_metrics(opts, CAIRO_HINT_METRICS_ON);
  pango_cairo_context_set_font_options(ctx, opts);
  cairo_font_options_destroy(opts);

  pango_layout_set_font_description(layout, desc);
  pango_cairo_update_layout(cr, layout);
}

std::string formatLabel(const std::string &raw) {
  std::string out = raw;
  while (!out.empty() && out.back() == ' ') out.pop_back();
  if (!out.empty() && out.back() != '.') out.push_back('.');
  return out;
}

std::string readFileToString(const std::filesystem::path &path) {
  std::ifstream f(path);
  if (!f) return {};
  std::ostringstream ss;
  ss << f.rdbuf();
  return ss.str();
}

std::filesystem::path defaultKdeGlobalsPath() {
  const char *xdgCfg = std::getenv("XDG_CONFIG_HOME");
  if (xdgCfg && *xdgCfg) return std::filesystem::path(xdgCfg) / "kdeglobals";
  const char *home = std::getenv("HOME");
  if (home && *home) return std::filesystem::path(home) / ".config" / "kdeglobals";
  return {};
}

}  // namespace

bool RenderedBuffer::savePng(const std::string &path) const {
  if (empty()) return false;
  std::vector<uint8_t> copy = argb32;
  cairo_surface_t *surf = cairo_image_surface_create_for_data(
      copy.data(), CAIRO_FORMAT_ARGB32, physWidth, physHeight, stride);
  if (cairo_surface_status(surf) != CAIRO_STATUS_SUCCESS) {
    cairo_surface_destroy(surf);
    return false;
  }
  const cairo_status_t st = cairo_surface_write_to_png(surf, path.c_str());
  cairo_surface_destroy(surf);
  return st == CAIRO_STATUS_SUCCESS;
}

CandidateRenderer::CandidateRenderer() { loadKdeColorsFromDisk(); }

CandidateRenderer::~CandidateRenderer() {
  if (pigSurface_) {
    cairo_surface_destroy(pigSurface_);
    pigSurface_ = nullptr;
  }
}

void CandidateRenderer::loadKdeColorsFromDisk(const std::filesystem::path &kdeGlobalsPath) {
  const std::filesystem::path path = kdeGlobalsPath.empty() ? defaultKdeGlobalsPath() : kdeGlobalsPath;
  if (path.empty()) {
    kdeColors_ = breezeLightColors();
    return;
  }
  const std::string content = readFileToString(path);
  if (content.empty()) {
    kdeColors_ = breezeLightColors();
    return;
  }
  kdeColors_ = parseKdeGlobals(content);
}

bool CandidateRenderer::loadPigPng(const std::string &path) {
  if (pigSurface_) {
    cairo_surface_destroy(pigSurface_);
    pigSurface_ = nullptr;
  }
  if (path.empty()) return false;
  cairo_surface_t *surf = cairo_image_surface_create_from_png(path.c_str());
  if (cairo_surface_status(surf) != CAIRO_STATUS_SUCCESS) {
    cairo_surface_destroy(surf);
    return false;
  }
  pigSurface_ = surf;
  return true;
}

RenderedBuffer CandidateRenderer::renderCandidates(const RenderState &state, float scale) {
  CandidateLayout layout;
  layout.vertical = config_.vertical;
  layout.picnic = config_.picnic;
  layout.expanded = state.expanded && !config_.vertical;
  layout.maxRows = layout.expanded ? (state.maxRows > 0 ? state.maxRows : kExpandedRows) : 0;
  layout.forcedCols = layout.expanded ? state.forcedCols : 0;
  layout.cursor = state.page.cursor;
  layout.scale = 1.0f;  // Layout in logical pixels; Cairo handles exact fractional HiDPI scale.
  layout.keepWidth = state.keepWidth;
  layout.maxWidth = state.maxWidth;
  layout.hasPrev = state.page.hasPrev;
  layout.hasNext = state.page.hasNext;

  int preeditHighlight = -1;
  if (state.preeditInPanel) {
    for (const auto &seg : state.preedit.segments) {
      if (seg.highlight) preeditHighlight = static_cast<int>(layout.preedit.size());
      layout.preedit.push_back(seg.text);
    }
  }
  layout.aux = state.aux;

  for (size_t i = 0; i < state.page.items.size(); ++i) {
    CandidateLayout::Cell cell;
    if (!layout.expanded && i < state.page.labels.size()) {
      cell.label = formatLabel(state.page.labels[i]);
    }
    cell.text = state.page.items[i].text;
    cell.comment = state.page.items[i].comment;
    layout.cells.push_back(std::move(cell));
  }

  if (layout.cells.empty() && layout.preedit.empty() && layout.aux.empty()) {
    lastLayout_ = {};
    return {};
  }

  const FontSpec fontSpec = fontForLanguage(state.lang, state.uiLang, state.traditional);
  PangoFontDescription *desc = makeFontDesc(fontSpec, config_.fontSize);

  // Measure using a 1x1 scratch Cairo surface with identical Pango font options.
  cairo_surface_t *scratchSurf = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, 1, 1);
  cairo_t *scratchCr = cairo_create(scratchSurf);
  PangoLayout *measureLayout = pango_cairo_create_layout(scratchCr);
  configurePangoContext(scratchCr, measureLayout, fontSpec, desc);

  auto measure = [&](const std::string &text, float x, float y) -> Box {
    if (text.empty()) return {x, y, x, y};
    pango_layout_set_text(measureLayout, text.c_str(), static_cast<int>(text.size()));
    PangoRectangle logical{};
    pango_layout_get_extents(measureLayout, nullptr, &logical);
    const float w = std::ceil(static_cast<float>(logical.width) / static_cast<float>(PANGO_SCALE));
    const float h = std::ceil(static_cast<float>(logical.height) / static_cast<float>(PANGO_SCALE));
    return {x, y, x + w, y + h};
  };

  layout.run(measure);

  int resolvedCursor = state.page.cursor;
  if (layout.expanded) {
    if (state.resolveCursor) {
      resolvedCursor = state.resolveCursor(layout.expandedMetrics());
      layout.updateActiveRow(resolvedCursor, measure);
    } else if (!layout.cells.empty()) {
      resolvedCursor = std::clamp(resolvedCursor < 0 ? 0 : resolvedCursor, 0, static_cast<int>(layout.cells.size()) - 1);
    } else {
      resolvedCursor = -1;
    }
  }

  g_object_unref(measureLayout);
  cairo_destroy(scratchCr);
  cairo_surface_destroy(scratchSurf);
  pango_font_description_free(desc);

  lastLayout_ = layout;
  const Palette palette = config_.picnic ? picnicPalette() : kdeSystemPalette(kdeColors_);
  return renderLayout(layout, palette, /*borderOverride=*/0, preeditHighlight, resolvedCursor, state.lang,
                      state.uiLang, state.traditional, scale);
}

RenderedBuffer CandidateRenderer::renderPill(const PillState &pill, float scale) {
  if (pill.text.empty()) {
    lastLayout_ = {};
    return {};
  }

  CandidateLayout layout;
  layout.vertical = false;
  layout.picnic = config_.picnic;
  layout.scale = 1.0f;
  layout.preedit = {pill.text};
  layout.keepWidth = 0.0f;

  const FontSpec fontSpec = fontForLanguage(pill.lang, pill.uiLang, /*traditional=*/false);
  PangoFontDescription *desc = makeFontDesc(fontSpec, config_.fontSize);

  cairo_surface_t *scratchSurf = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, 1, 1);
  cairo_t *scratchCr = cairo_create(scratchSurf);
  PangoLayout *measureLayout = pango_cairo_create_layout(scratchCr);
  configurePangoContext(scratchCr, measureLayout, fontSpec, desc);

  auto measure = [&](const std::string &text, float x, float y) -> Box {
    if (text.empty()) return {x, y, x, y};
    pango_layout_set_text(measureLayout, text.c_str(), static_cast<int>(text.size()));
    PangoRectangle logical{};
    pango_layout_get_extents(measureLayout, nullptr, &logical);
    const float w = std::ceil(static_cast<float>(logical.width) / static_cast<float>(PANGO_SCALE));
    const float h = std::ceil(static_cast<float>(logical.height) / static_cast<float>(PANGO_SCALE));
    return {x, y, x + w, y + h};
  };

  layout.run(measure);

  g_object_unref(measureLayout);
  cairo_destroy(scratchCr);
  cairo_surface_destroy(scratchSurf);
  pango_font_description_free(desc);

  lastLayout_ = layout;
  const Palette palette = config_.picnic ? picnicPalette() : kdeSystemPalette(kdeColors_);
  const uint32_t borderOverride = config_.picnic ? keycap::base(pill.icon) : 0u;
  return renderLayout(layout, palette, borderOverride, /*preeditHighlight=*/-1, /*cursor=*/-1, pill.lang, pill.uiLang,
                      /*traditional=*/false, scale);
}

RenderedBuffer CandidateRenderer::renderLayout(const CandidateLayout &l, const Palette &palette,
                                               uint32_t borderOverride, int preeditHighlight, int cursor, Lang lang,
                                               Lang uiLang, bool traditional, float scale) const {
  const float clampedScale = std::clamp(scale, 0.5f, 4.0f);
  const int logicalW = std::max(1, static_cast<int>(std::ceil(l.width)));
  const int logicalH = std::max(1, static_cast<int>(std::ceil(l.height)));
  const int physW = std::max(1, static_cast<int>(std::lround(static_cast<double>(logicalW) * clampedScale)));
  const int physH = std::max(1, static_cast<int>(std::lround(static_cast<double>(logicalH) * clampedScale)));

  const int stride = cairo_format_stride_for_width(CAIRO_FORMAT_ARGB32, physW);
  RenderedBuffer out;
  out.logicalWidth = logicalW;
  out.logicalHeight = logicalH;
  out.physWidth = physW;
  out.physHeight = physH;
  out.stride = stride;
  out.scale = clampedScale;
  out.argb32.assign(static_cast<size_t>(stride) * static_cast<size_t>(physH), 0);

  cairo_surface_t *surf = cairo_image_surface_create_for_data(out.argb32.data(), CAIRO_FORMAT_ARGB32, physW, physH,
                                                              stride);
  cairo_t *cr = cairo_create(surf);
  cairo_set_antialias(cr, CAIRO_ANTIALIAS_BEST);

  // Scale exact logical space to physical pixels.
  cairo_scale(cr, static_cast<double>(physW) / static_cast<double>(logicalW),
              static_cast<double>(physH) / static_cast<double>(logicalH));

  // Clear transparent background.
  cairo_save(cr);
  cairo_set_operator(cr, CAIRO_OPERATOR_CLEAR);
  cairo_paint(cr);
  cairo_restore(cr);

  const uint32_t borderColor = borderOverride ? borderOverride : palette.border;

  if (l.picnic) {
    // 1. Picnic 2 px lower tan drop-shadow (panel.svg: rx=12, y=2, fill=#e7c9a4).
    if (palette.hasShadow) {
      roundedRectPath(cr, 0.0, kPicnicShadowOffsetY, l.width, l.cardHeight, kPicnicOuterRadius);
      setRgb(cr, palette.shadow);
      cairo_fill(cr);
    }
    // 2. Main cream card with 3 px stroke (panel.svg: x=1.5, y=1.5, rx=10.5, stroke-width=3).
    const double half = kPicnicBorder / 2.0;
    roundedRectPath(cr, half, half, l.width - kPicnicBorder, l.cardHeight - kPicnicBorder, kPicnicStrokeRadius);
    setRgb(cr, palette.back);
    cairo_fill_preserve(cr);
    setRgb(cr, borderColor);
    cairo_set_line_width(cr, kPicnicBorder);
    cairo_stroke(cr);
  } else {
    // KDE System (Breeze) clean card: 1 px border, 6 px corner radius, no drop-shadow.
    const double half = kSystemBorder / 2.0;
    roundedRectPath(cr, half, half, l.width - kSystemBorder, l.cardHeight - kSystemBorder, kSystemRadius);
    setRgb(cr, palette.back);
    cairo_fill_preserve(cr);
    setRgb(cr, borderColor);
    cairo_set_line_width(cr, kSystemBorder);
    cairo_stroke(cr);
  }

  // Set up Pango layout for drawing text.
  const FontSpec fontSpec = fontForLanguage(lang, uiLang, traditional);
  PangoFontDescription *desc = makeFontDesc(fontSpec, config_.fontSize);
  PangoLayout *pangoLayout = pango_cairo_create_layout(cr);
  configurePangoContext(cr, pangoLayout, fontSpec, desc);

  auto fillPill = [&](const Box &b, float padX, float padY, uint32_t color) {
    roundedRectPath(cr, b.l - padX, b.t - padY, b.width() + 2.0f * padX, b.height() + 2.0f * padY, kRoundCorner);
    setRgb(cr, color);
    cairo_fill(cr);
  };

  auto trimForEllipsis = [&](const std::string &text, float maxW) -> std::string {
    pango_layout_set_width(pangoLayout, -1);
    pango_layout_set_ellipsize(pangoLayout, PANGO_ELLIPSIZE_NONE);
    auto measureW = [&](const std::string &s) -> float {
      pango_layout_set_text(pangoLayout, s.c_str(), static_cast<int>(s.size()));
      PangoRectangle logical{};
      pango_layout_get_extents(pangoLayout, nullptr, &logical);
      return static_cast<float>(logical.width) / static_cast<float>(PANGO_SCALE);
    };
    if (measureW(text) <= maxW + 0.5f) return text;
    static const std::string kEllipsis = "\xe2\x80\xa6";  // "…"
    if (measureW(kEllipsis) > maxW + 0.5f) return "";
    pango_layout_set_text(pangoLayout, text.c_str(), static_cast<int>(text.size()));
    gint nAttrs = 0;
    const PangoLogAttr *attrs = pango_layout_get_log_attrs_readonly(pangoLayout, &nAttrs);
    std::vector<size_t> bounds;
    bounds.push_back(0);
    size_t charIdx = 0;
    for (size_t i = 0; i < text.size();) {
      const unsigned char c = static_cast<unsigned char>(text[i]);
      size_t step = 1;
      if ((c & 0xe0u) == 0xc0u) step = 2;
      else if ((c & 0xf0u) == 0xe0u) step = 3;
      else if ((c & 0xf8u) == 0xf0u) step = 4;
      i = std::min(text.size(), i + step);
      ++charIdx;
      if (i == text.size() || !attrs || static_cast<gint>(charIdx) >= nAttrs || attrs[charIdx].is_cursor_position) {
        bounds.push_back(i);
      }
    }
    size_t lo = 0, hi = bounds.size() - 1;
    while (lo < hi) {
      const size_t mid = (lo + hi + 1) / 2;
      if (measureW(text.substr(0, bounds[mid]) + kEllipsis) <= maxW + 0.5f) lo = mid;
      else hi = mid - 1;
    }
    std::string prefix = text.substr(0, bounds[lo]);
    // Avoid a dangling space or hyphen directly before "…" (#864).
    while (!prefix.empty()) {
      const unsigned char back = static_cast<unsigned char>(prefix.back());
      if (back == ' ' || back == '\t' || back == '-') {
        prefix.pop_back();
      } else if (prefix.size() >= 3 && static_cast<unsigned char>(prefix[prefix.size() - 3]) == 0xe2 &&
                 static_cast<unsigned char>(prefix[prefix.size() - 2]) == 0x80 &&
                 (static_cast<unsigned char>(prefix[prefix.size() - 1]) == 0x90 ||
                  static_cast<unsigned char>(prefix[prefix.size() - 1]) == 0x93 ||
                  static_cast<unsigned char>(prefix[prefix.size() - 1]) == 0x94)) {
        prefix.resize(prefix.size() - 3);
      } else {
        break;
      }
    }
    return prefix + kEllipsis;
  };

  auto drawText = [&](const std::string &text, const Box &b, uint32_t color, bool ellipsize = false) {
    if (text.empty()) return;
    std::string rendered;
    const std::string *src = &text;
    if (ellipsize) {
      if (b.empty()) return;
      rendered = trimForEllipsis(text, b.width());
      if (rendered.empty()) return;
      src = &rendered;
      pango_layout_set_width(pangoLayout, static_cast<int>(std::round(b.width() * PANGO_SCALE)));
      pango_layout_set_ellipsize(pangoLayout, PANGO_ELLIPSIZE_END);
    } else {
      pango_layout_set_width(pangoLayout, -1);
      pango_layout_set_ellipsize(pangoLayout, PANGO_ELLIPSIZE_NONE);
    }
    pango_layout_set_text(pangoLayout, src->c_str(), static_cast<int>(src->size()));
    cairo_move_to(cr, b.l, b.t);
    setRgb(cr, color);
    pango_cairo_show_layout(cr, pangoLayout);
  };

  // Preedit / pinyin row (or language pill single text).
  for (size_t i = 0; i < l.preedit.size() && i < l.preeditBoxes.size(); ++i) {
    const bool hi = static_cast<int>(i) == preeditHighlight;
    if (hi) fillPill(l.preeditBoxes[i], kPreeditPadX, kPreeditPadY, palette.hiliteBack);
    drawText(l.preedit[i], l.preeditBoxes[i], hi ? palette.hiliteText : palette.text);
  }

  // Aux row.
  if (!l.aux.empty()) {
    drawText(l.aux, l.auxBox, palette.text, /*ellipsize=*/true);
  }

  // Subtle horizontal divider between header row and expanded candidate grid.
  if (!l.dividerBox.empty()) {
    const uint32_t divColor =
        l.picnic ? mixColor(palette.border, palette.back, 0.20f) : mixColor(palette.text, palette.back, 0.16f);
    cairo_save(cr);
    setRgb(cr, divColor);
    cairo_rectangle(cr, l.dividerBox.l, l.dividerBox.t, l.dividerBox.width(), l.dividerBox.height());
    cairo_fill(cr);
    cairo_restore(cr);
  }

  // Candidates.
  const float candPadX = l.vertical ? kCandPadXVert : kCandPadXHoriz;
  for (size_t i = 0; i < l.cells.size(); ++i) {
    const auto &c = l.cells[i];
    const bool hi = static_cast<int>(i) == cursor;
    if (hi) fillPill(l.highlightBox(i), candPadX, kCandPadY, palette.candHiliteBack);
    const uint32_t fg = hi ? palette.candHiliteText : palette.candText;
    const uint32_t labelFg = (l.expanded && !hi) ? palette.comment : fg;
    if (!c.label.empty()) drawText(c.label, c.labelBox, labelFg);
    drawText(c.text, c.textBox, fg, c.ellipsizeText);
    if (!c.comment.empty() && !c.commentBox.empty()) {
      drawText(c.comment, c.commentBox, hi ? fg : palette.comment, c.ellipsizeComment);
    }
  }

  // Page chevrons ‹ › and expand/collapse toggle chevron ⌄ / ⌃.
  const double fontPx = static_cast<double>(std::clamp(config_.fontSize, 8, 72)) * (96.0 / 72.0);
  const double chevronStroke = std::max(1.5, fontPx * kChevronStrokeFactor);
  auto drawChevron = [&](const Box &b, bool right, bool active) {
    if (b.empty()) return;
    const double half = std::round(b.height() * kChevronHeight / 2.0);
    const double cx = (b.l + b.r) / 2.0;
    const double cy = (b.t + b.b) / 2.0;
    const double dx = (half / 2.0) * (right ? 1.0 : -1.0);
    cairo_save(cr);
    setRgb(cr, active ? palette.text : palette.faint);
    cairo_set_line_width(cr, chevronStroke);
    cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
    cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);
    cairo_move_to(cr, cx - dx, cy - half);
    cairo_line_to(cr, cx + dx, cy);
    cairo_line_to(cr, cx - dx, cy + half);
    cairo_stroke(cr);
    cairo_restore(cr);
  };
  drawChevron(l.prevBox, /*right=*/false, l.hasPrev);
  drawChevron(l.nextBox, /*right=*/true, l.hasNext);

  if (!l.expandBox.empty()) {
    const Box &b = l.expandBox;
    const double half = std::round(b.height() * kChevronHeight / 2.0);
    const double cx = (b.l + b.r) / 2.0;
    const double cy = (b.t + b.b) / 2.0;
    const double dy = (half / 2.0) * (l.expanded ? -1.0 : 1.0);
    cairo_save(cr);
    setRgb(cr, palette.text);
    cairo_set_line_width(cr, chevronStroke);
    cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
    cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);
    cairo_move_to(cr, cx - half, cy - dy);
    cairo_line_to(cr, cx, cy + dy);
    cairo_line_to(cr, cx + half, cy - dy);
    cairo_stroke(cr);
    cairo_restore(cr);
  }

  // Picnic pig image (scaled smoothly into pigBox).
  if (!l.pigBox.empty() && pigSurface_) {
    const int srcW = cairo_image_surface_get_width(pigSurface_);
    const int srcH = cairo_image_surface_get_height(pigSurface_);
    if (srcW > 0 && srcH > 0) {
      cairo_save(cr);
      cairo_translate(cr, l.pigBox.l, l.pigBox.t);
      cairo_scale(cr, l.pigBox.width() / static_cast<double>(srcW), l.pigBox.height() / static_cast<double>(srcH));
      cairo_set_source_surface(cr, pigSurface_, 0.0, 0.0);
      cairo_pattern_set_filter(cairo_get_source(cr), CAIRO_FILTER_BEST);
      cairo_paint(cr);
      cairo_restore(cr);
    }
  }

  g_object_unref(pangoLayout);
  pango_font_description_free(desc);
  cairo_destroy(cr);
  cairo_surface_flush(surf);
  cairo_surface_destroy(surf);
  return out;
}

}  // namespace sebtype::daemon::ui
