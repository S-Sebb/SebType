// SebType on Windows: the candidate window's layout. Its sizes are weasel.yaml's defaults, as SebType's Weasel
// drew them; the page arrows and the wrapping are SebType's (#276). Apache-2.0, SebType.
#include "candidate_layout.h"

#include <algorithm>
#include <cmath>
#include <utility>

namespace sebtype::win {
namespace {

// weasel.yaml's layout, in pixels at 100 %.
constexpr float kMargin = 12, kSpacing = 10, kCandidateSpacing = 5, kHiliteSpacing = 4, kMinWidth = 160;
// The pig: its picture's size, and the gap between it and the candidates (as SebType's Weasel drew it, #162).
constexpr float kPigWidth = 158, kPigHeight = 160, kPigGap = 9;
// The page arrows: each as wide as this much of a text row, with this gap between them (#276).
constexpr float kArrowWidth = 0.8f, kArrowGap = 4;

// a over b, a's share t.
uint32_t mix(uint32_t a, uint32_t b, float t) {
  uint32_t out = 0;
  for (int shift : {16, 8, 0})
    out |= static_cast<uint32_t>(std::lround(((a >> shift) & 0xff) * t + ((b >> shift) & 0xff) * (1 - t))) << shift;
  return out;
}

double luminance(uint32_t c) {
  double l = 0;
  for (auto [shift, weight] : {std::pair{16, 0.2126}, {8, 0.7152}, {0, 0.0722}}) {
    const double v = ((c >> shift) & 0xff) / 255.0;
    l += weight * (v <= 0.04045 ? v / 12.92 : std::pow((v + 0.055) / 1.055, 2.4));
  }
  return l;
}

}  // namespace

void CandidateLayout::run(const Measure &measure) {
  const float s = scale;
  const float margin = std::round(kMargin * s), spacing = std::round(kSpacing * s),
              candSpacing = std::round(kCandidateSpacing * s), space = std::round(kHiliteSpacing * s),
              minWidth = std::round(kMinWidth * s);
  const bool arrows = hasPrev || hasNext;
  const Box line = measure(L"‹›", 0, 0);
  const float lineH = line.b - line.t, arrowW = std::round(lineH * kArrowWidth),
              arrowsW = arrows ? 2 * arrowW + std::round(kArrowGap * s) : 0;

  // The pig's room at the left, from the first candidate row's height and the window's (which the wrapping
  // can change: a first pass finds the room, a second lays out beside it).
  float shift = 0, pigW = 0, pigH = 0;
  for (int pass = 0; pass < 2; ++pass) {
    // Each cell's parts side by side from 0, 0; the across layout moves them into place.
    for (Cell &c : cells) {
      float x = 0;
      c.labelBox = measure(c.label, x, 0);
      if (!c.label.empty() || !vertical) x = c.labelBox.r + space;
      c.textBox = measure(c.text, x, 0);
      c.commentBox = {};
      if (!c.comment.empty() && !vertical) c.commentBox = measure(c.comment, c.textBox.r + space, 0);
      c.all = {0, 0, c.commentBox.empty() ? c.textBox.r : c.commentBox.r,
               std::max({c.labelBox.b, c.textBox.b, c.commentBox.b})};
    }

    float y = margin, right = 0;  // right: the widest row's end, without the pig
    auto row = [&](float r) { right = std::max(right, r); };

    // The pinyin row (or else Rime's or Mozc's note) with the arrows at its right; a row of their own when
    // there is neither.
    preeditBoxes.clear();
    prevBox = nextBox = pigBox = {};  // a popup (no cells) ends early and must not keep the last page's (#348)
    float topH = 0;
    if (!preedit.empty()) {
      float x = margin;
      for (const auto &seg : preedit) {
        const Box b = measure(seg, x, y);
        preeditBoxes.push_back(b);
        x = b.r, topH = std::max(topH, b.b - b.t);
      }
      row(x + (arrows ? spacing + arrowsW : 0));
    }
    auxBox = {};
    if (!aux.empty()) {
      const float auxY = preedit.empty() ? y : y + topH + spacing;
      auxBox = measure(aux, margin, auxY);
      if (preedit.empty()) topH = auxBox.b - auxBox.t;
      row(auxBox.r + (arrows && preedit.empty() ? spacing + arrowsW : 0));
    }
    const float arrowTop = y;
    if (!preedit.empty() || !aux.empty()) {
      y = (aux.empty() ? y + topH : auxBox.b) + spacing;
    } else if (arrows && !cells.empty()) {
      topH = lineH;
      row(margin + arrowsW);
      y += topH + spacing;
    }

    if (cells.empty()) {
      width = std::max(right + margin, keepWidth - shift);
      height = y - spacing + margin;
      break;
    }
    const float top = y;
    // The width this page needs on its own; across, a row that doesn't fit wraps, so it needs only its
    // widest candidate.
    float inner = 0, widest = 0;  // inner: all on one row across, or the widest row down
    for (size_t i = 0; i < cells.size(); ++i) {
      const float w = cells[i].all.r;
      widest = std::max(widest, w);
      inner = vertical ? 0 : inner + (i ? candSpacing : 0) + w;
    }
    float commentLeft = 0, commentRight = 0;
    if (vertical) {
      // Comments in a column of their own after the widest candidate.
      commentLeft = margin + widest + space;
      commentRight = margin + widest;
      for (Cell &c : cells)
        if (!c.comment.empty()) commentRight = std::max(commentRight, commentLeft + measure(c.comment, 0, 0).r);
      inner = commentRight - margin;
    }
    // Down, or a word's first page across: the width it needs, within the monitor. A later page keeps the first
    // one's and widens only for what can't fit in it: a candidate across, the column down.
    const float fit = margin + (vertical ? inner : widest) + margin;
    const float w = keepWidth > 0 ? std::max(keepWidth - shift, fit) : margin + inner + margin;
    width = std::max(std::min(std::max({w, right + margin, minWidth}), maxWidth - shift), fit);

    if (vertical) {
      for (size_t i = 0; i < cells.size(); ++i) {
        Cell &c = cells[i];
        if (i) y += candSpacing;
        for (Box *b : {&c.labelBox, &c.textBox}) b->move(margin, y);
        c.all = {margin, y, width - margin, y + c.all.b};
        if (!c.comment.empty()) c.commentBox = measure(c.comment, commentLeft, c.textBox.t);
        y = c.all.b;
      }
    } else {
      // Left to right, wrapping before a candidate that would end past the margin.
      float x = margin, h = 0;
      size_t rowStart = 0;
      auto endRow = [&](size_t end) {
        for (size_t j = rowStart; j < end; ++j) cells[j].all.b = cells[j].all.t + h;
        y += h;
      };
      for (size_t i = 0; i < cells.size(); ++i) {
        Cell &c = cells[i];
        const float cw = c.all.r, ch = c.all.b;
        if (i && x + candSpacing + cw > width - margin) {
          endRow(i);
          y += candSpacing, x = margin, h = 0, rowStart = i;
        } else if (i) {
          x += candSpacing;
        }
        for (Box *b : {&c.labelBox, &c.textBox, &c.commentBox}) b->move(x, y);
        c.all = {x, y, x + cw, y};
        x += cw, h = std::max(h, ch);
      }
      endRow(cells.size());
    }
    height = y + margin;

    // The arrows: right on the top row, as tall as a text row and centred on it.
    if (arrows) {
      const float t = arrowTop + std::round((topH - lineH) / 2);
      nextBox = {width - margin - arrowW, t, width - margin, t + lineH};
      prevBox = nextBox;
      prevBox.move(-(arrowsW - arrowW), 0);
    }
    // Clamp aux to the available width before the arrows (or card margin) so long romaji never overlaps them.
    if (!aux.empty()) {
      const float maxAuxR = width - margin - (arrows && preedit.empty() ? spacing + arrowsW : 0);
      auxBox.r = std::min(auxBox.r, std::max(auxBox.l, maxAuxR));
    }

    if (!picnic) break;
    // The pig, left of the rows from the first one down: its height is the first candidate row's and a margin,
    // by 10/7, within the window.
    if (pass == 0) {
      const float rowH = cells[0].all.b - cells[0].all.t;
      pigH = std::floor(std::min((rowH + margin) * 10 / 7, height));
      pigW = std::floor(pigH * kPigWidth / kPigHeight);
      shift = pigW + std::floor(margin / 2) + std::floor(kPigGap * s);
      continue;  // narrower rows wrap sooner, so the window only grows taller: the pig still fits
    }
    float pigTop = preedit.empty() && aux.empty() && !arrows ? top : margin;
    pigTop = std::min(pigTop, height - pigH);
    pigBox = {margin, pigTop, margin + pigW, pigTop + pigH};
    for (Box &b : preeditBoxes) b.move(shift, 0);
    auxBox.move(shift, 0);
    for (Cell &c : cells)
      for (Box *b : {&c.all, &c.labelBox, &c.textBox, &c.commentBox}) b->move(shift, 0);
    width += shift;
    // The arrows stay at the right edge.
    prevBox.move(shift, 0), nextBox.move(shift, 0);
    break;
  }
}

int CandidateLayout::hit(float x, float y) const {
  if (hasPrev && prevBox.contains(x, y)) return kPrev;
  if (hasNext && nextBox.contains(x, y)) return kNext;
  for (size_t i = 0; i < cells.size(); ++i)
    if (cells[i].all.contains(x, y)) return static_cast<int>(i);
  return kNone;
}

std::wstring pageWord(const std::vector<std::wstring> &segments, int highlight, bool pinyin) {
  std::wstring key;
  for (size_t i = 0; i < segments.size(); ++i) {
    if (pinyin) {
      for (wchar_t c : segments[i])
        if (c != L' ') key += c;
    } else {
      key += (static_cast<int>(i) == highlight ? L"\x1" : segments[i]) + L'\x2';
    }
  }
  return key;
}

double contrast(uint32_t a, uint32_t b) {
  const double la = luminance(a), lb = luminance(b);
  return (std::max(la, lb) + 0.05) / (std::min(la, lb) + 0.05);
}

// The Configurator's sebtype_picnic scheme (windows.rs); its faint arrow is its text at a quarter.
Palette picnicPalette() {
  Palette p{0x4a2f22, 0xfff7e8, 0x5b331c, 0x4a2f22, 0xfde0e6, 0x4a2f22, 0x73533f, 0xffffff, 0xc2506a, 0};
  p.faint = mix(p.text, p.back, 0.25f);
  return p;
}

Palette systemPalette(const SystemColors &c) {
  if (c.highContrast)  // the theme's colours as they are: its border and disabled text are meant to be seen
    return {c.windowText, c.window,    c.windowText,    c.highlightText, c.highlight,
            c.windowText, c.windowText, c.highlightText, c.highlight,     c.grayText};
  // Windows 11's flyouts: text, secondary text and borders in its greys; the selection in the accent, with
  // white or black on it, whichever reads better.
  Palette p = c.dark ? Palette{0xffffff, 0x2c2c2c, 0x474747, 0xffffff, 0x484848, 0xffffff, 0xc8c8c8, 0, 0, 0}
                     : Palette{0x1b1b1b, 0xf3f3f3, 0xd5d5d5, 0x1b1b1b, 0xd8d8d8, 0x1b1b1b, 0x5d5d5d, 0, 0, 0};
  p.candHiliteBack = c.dark ? c.accentLight2 : c.accentDark1;
  p.candHiliteText = contrast(0xffffff, p.candHiliteBack) >= contrast(0x000000, p.candHiliteBack) ? 0xffffff : 0;
  // Faint, but still 3:1 on the card, so the arrow is seen to be there.
  p.faint = mix(p.text, p.back, 0.5f);
  return p;
}

}  // namespace sebtype::win
