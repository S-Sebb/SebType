// SebType on Windows: where the candidate window puts things, apart from Windows so it can be tested
// (windows/test). The window measures text with DirectWrite and draws what this lays out. Apache-2.0, SebType.
#pragma once

#include <cstdint>
#include <functional>
#include <limits>
#include <string>
#include <vector>

namespace sebtype::win {

// A rectangle in pixels.
struct Box {
  float l = 0, t = 0, r = 0, b = 0;
  bool empty() const { return r <= l; }
  bool contains(float x, float y) const { return x >= l && x < r && y >= t && y < b; }
  void move(float x, float y) { l += x, r += x, t += y, b += y; }
};

// A text's box with its top left at x, y.
using Measure = std::function<Box(const std::wstring &text, float x, float y)>;

struct CandidateLayout {
  struct Cell {
    std::wstring label, text, comment;
    Box all, labelBox, textBox, commentBox;
    bool ellipsizeText = false, ellipsizeComment = false;
  };
  struct Row {
    int start = 0, end = 0;  // inclusive start, exclusive end within cells
  };

  // What to lay out.
  bool vertical = true, picnic = false, expanded = false;
  int maxRows = 0;     // When expanded && !vertical && maxRows > 0, packs at most maxRows rows
  int forcedCols = 0;  // When > 0 in expanded mode, preserves column count across backward page history (#864)
  int cursor = -1;     // Highlighted cell index (used in expanded mode to label the active row 1..9)
  float scale = 1;
  std::vector<std::wstring> preedit;  // the pinyin row's segments
  std::wstring aux;
  std::vector<Cell> cells;
  bool hasPrev = false, hasNext = false;  // the page arrows show when either is
  // The width this word's pages had so far: the box keeps it and only grows taller (0: the first page).
  float keepWidth = 0;
  // The monitor's: candidates across wrap to stay within it.
  float maxWidth = std::numeric_limits<float>::infinity();

  // Where it went.
  float width = 0, height = 0;
  std::vector<Box> preeditBoxes;
  Box auxBox, pigBox, prevBox, nextBox, expandBox, dividerBox;  // empty when hidden
  std::vector<Row> rows;
  int gridCols = 0;
  int activeRow = -1;
  size_t visibleCount = 0;

  void run(const Measure &measure);
  // Updates active-row 1..9 labels in-place without changing cell coordinates or row breaks.
  void updateActiveRow(int newCursor, const Measure &measure);
  // Bounding box for the highlight pill of cell `index`: hugs content tightly in expanded mode (#864)
  // while keeping `cells[index].all` as the full grid cell for column alignment and hit-testing.
  Box highlightBox(size_t index) const;

  // What a click at x, y hits: a candidate's index on the page, kPrev, kNext, kExpand, or kNone.
  static constexpr int kNone = -1, kPrev = -2, kNext = -3, kExpand = -4;
  int hit(float x, float y) const;

 private:
  struct ExpandedCellRaw {
    float textW = 0, textH = 0, commentW = 0, commentH = 0;
  };
  float digitLabelW_ = 0;
  float expandedSpace_ = 0;
  std::vector<ExpandedCellRaw> expandedRaw_;
};

// What stays the same over a word's pages, so they keep its width. Rime's pinyin row (pinyin) only moves its
// syllable spaces and highlight as it pages (page 1's 你好 covers "ni hao", page 2's 拟 "ni" of "nihao");
// Mozc's shows the focused candidate in the segment being converted (highlight), so only where that is.
std::wstring pageWord(const std::vector<std::wstring> &segments, int highlight, bool pinyin);

// The window's colours, 0xRRGGBB: the pinyin row (text, its highlighted segment), the candidates, and the
// arrow of a page that doesn't exist (the others take text).
struct Palette {
  uint32_t text, back, border, hiliteText, hiliteBack, candText, comment, candHiliteText, candHiliteBack, faint;
};
// What Windows' colour settings are, as the window read them (#279).
struct SystemColors {
  bool highContrast = false, dark = false;
  uint32_t accentLight2 = 0, accentDark1 = 0;  // the accent's shades Windows 11 fills selections with
  // The high-contrast theme's own colours.
  uint32_t window = 0, windowText = 0, highlight = 0, highlightText = 0, grayText = 0;
};
Palette picnicPalette();
// The system look: Windows' light or dark mode with its accent, or the high-contrast theme's colours.
Palette systemPalette(const SystemColors &colors);
// WCAG's contrast ratio of two colours, 1 to 21.
double contrast(uint32_t a, uint32_t b);

}  // namespace sebtype::win
