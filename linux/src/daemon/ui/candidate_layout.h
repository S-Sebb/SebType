// SebType Linux daemon: UTF-8 candidate popup & language pill layout and theme palettes.
// Matches windows/src/tip/candidate_layout.{h,cpp} and SebType Picnic / KDE Breeze visuals.
// Apache-2.0, SebType.
#pragma once

#include <sebtype/expanded_grid.h>

#include <cstdint>
#include <functional>
#include <limits>
#include <string>
#include <string_view>
#include <vector>

namespace sebtype::daemon::ui {

// Candidate appearance settings from sebtype.conf [Candidates].
struct CandidateConfig {
  bool vertical = false;   // Linux default: horizontal (0)
  int fontSize = 14;       // pt, clamped 8..72
  bool picnic = true;      // Linux default: Picnic theme (1); 0 = KDE System (Breeze)
  bool pinyinRow = true;   // 1 = Chinese pinyin in popup top row, 0 = inline

  static CandidateConfig parse(std::string_view ini);
  bool operator==(const CandidateConfig &) const = default;
};

// A rectangle in logical (or scaled) pixels.
struct Box {
  float l = 0, t = 0, r = 0, b = 0;
  bool empty() const { return r <= l || b <= t; }
  float width() const { return r - l; }
  float height() const { return b - t; }
  bool contains(float x, float y) const { return x >= l && x < r && y >= t && y < b; }
  void move(float dx, float dy) {
    l += dx;
    r += dx;
    t += dy;
    b += dy;
  }
};

// Measures UTF-8 text placed with its top-left corner at (x, y).
using Measure = std::function<Box(const std::string &text, float x, float y)>;

struct CandidateLayout {
  struct Cell {
    std::string label;
    std::string text;
    std::string comment;
    Box all;
    Box labelBox;
    Box textBox;
    Box commentBox;
    bool ellipsizeText = false;
    bool ellipsizeComment = false;
  };

  // Inputs.
  bool vertical = false;
  bool picnic = true;
  bool expanded = false;
  int maxRows = 0;     // When expanded && !vertical && maxRows > 0, packs at most maxRows rows
  int forcedCols = 0;  // When > 0 in expanded mode, preserves column count across backward page history (#864)
  int cursor = -1;     // Highlighted cell index (used in expanded mode to label the active row 1..9)
  float scale = 1.0f;
  std::vector<std::string> preedit;  // Pinyin row segments (or single notice line for pills)
  std::string aux;
  std::vector<Cell> cells;
  bool hasPrev = false;
  bool hasNext = false;
  // Width of earlier pages of the same word: box preserves width and only grows taller (0 = first page).
  float keepWidth = 0.0f;
  // Maximum popup width (monitor width); horizontal candidates wrap to stay within it.
  float maxWidth = std::numeric_limits<float>::infinity();

  // Computed outputs.
  float width = 0.0f;
  float cardHeight = 0.0f;  // Main card height (without Picnic's 2 px lower shadow)
  float height = 0.0f;      // Full surface height (cardHeight + shadow)
  std::vector<Box> preeditBoxes;
  Box auxBox;
  Box pigBox;      // Empty when hidden (pills, System theme, or oversize)
  Box prevBox;     // Empty when no page arrows
  Box nextBox;     // Empty when no page arrows
  Box expandBox;   // Empty when hidden (vertical mode, pills, or single-page collapsed box)
  Box dividerBox;  // Subtle horizontal separator between header and expanded grid (empty when collapsed)
  std::vector<ExpandedRow> rows;
  int gridCols = 0;
  int activeRow = -1;
  size_t visibleCount = 0;

  void run(const Measure &measure);
  // Updates active-row 1..9 labels in-place without changing cell coordinates or row breaks.
  void updateActiveRow(int newCursor, const Measure &measure);
  // Bounding box for the highlight pill of cell `index`: hugs content tightly in expanded mode (#864)
  // while keeping `cells[index].all` as the full grid cell for column alignment and hit-testing.
  Box highlightBox(size_t index) const;
  ExpandedGridMetrics expandedMetrics() const;

  static constexpr int kNone = -1;
  static constexpr int kPrev = -2;
  static constexpr int kNext = -3;
  static constexpr int kExpand = -4;
  int hit(float x, float y) const;

 private:
  struct ExpandedCellRaw {
    float textW = 0.0f;
    float textH = 0.0f;
    float commentW = 0.0f;
    float commentH = 0.0f;
  };
  float digitLabelW_ = 0.0f;
  float expandedSpace_ = 0.0f;
  std::vector<ExpandedCellRaw> expandedRaw_;
};

// Key that remains constant across pages of the same word so keepWidth stays stable.
std::string pageWord(const std::vector<std::string> &segments, int highlight, bool pinyin);

// Card and text colors in 0xRRGGBB.
struct Palette {
  uint32_t text = 0;
  uint32_t back = 0;
  uint32_t border = 0;
  uint32_t shadow = 0;       // Picnic tan drop-shadow (unused when hasShadow is false)
  bool hasShadow = false;
  uint32_t hiliteText = 0;
  uint32_t hiliteBack = 0;
  uint32_t candText = 0;
  uint32_t comment = 0;
  uint32_t candHiliteText = 0;
  uint32_t candHiliteBack = 0;
  uint32_t faint = 0;        // Inactive page arrow color

  bool operator==(const Palette &) const = default;
};

// KDE Breeze color values parsed from ~/.config/kdeglobals.
struct KdeColors {
  bool dark = false;
  uint32_t windowBack = 0xeff0f1;
  uint32_t windowText = 0x232629;
  uint32_t selectionBack = 0x3daee9;
  uint32_t selectionText = 0xfcfcfc;
  uint32_t decorationFocus = 0x3daee9;
  uint32_t inactiveText = 0x7f8c8d;
  bool hasWindowBack = false;
  bool hasWindowText = false;
  bool hasSelectionBack = false;
  bool hasSelectionText = false;
  bool hasDecorationFocus = false;
  bool hasInactiveText = false;

  bool operator==(const KdeColors &) const = default;
};

KdeColors breezeLightColors();
KdeColors breezeDarkColors();
KdeColors parseKdeGlobals(std::string_view ini, bool fallbackDark = false);

Palette picnicPalette();
Palette kdeSystemPalette(const KdeColors &colors);

uint32_t mixColor(uint32_t a, uint32_t b, float t);
double luminance(uint32_t c);
double contrast(uint32_t a, uint32_t b);

}  // namespace sebtype::daemon::ui
