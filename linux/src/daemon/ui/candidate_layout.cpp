// SebType Linux daemon: UTF-8 candidate popup & language pill layout and theme palettes.
// Apache-2.0, SebType.
#include "candidate_layout.h"

#include <algorithm>
#include <cctype>
#include <charconv>
#include <cmath>
#include <sstream>
#include <utility>

namespace sebtype::daemon::ui {
namespace {

// Layout metrics in logical pixels at 100% scale (matching Windows candidate_layout.cpp).
constexpr float kMargin = 12.0f;
constexpr float kSpacing = 10.0f;
constexpr float kVertCandidateSpacing = 5.0f;
constexpr float kHorizCandidateSpacing = 12.0f;
constexpr float kExpandedColSpacing = 10.0f;
constexpr float kExpandedRowSpacing = 8.0f;
constexpr float kExpandedRightInset = 4.0f;  // Aligns rightmost active-row text comfortably inside right margin/chevron (#864)
constexpr float kHiliteSpacing = 4.0f;
constexpr float kMinWidth = 160.0f;
// Picnic pig PNG aspect (windows/data/sebtype-logo.png: 158x160) and gap to text rows.
constexpr float kPigWidth = 158.0f;
constexpr float kPigHeight = 160.0f;
constexpr float kPigGap = 9.0f;
constexpr float kPicnicBorder = 3.0f;
constexpr float kPicnicShadow = 2.0f;
// Page chevrons and expand/collapse toggle chevron.
constexpr float kArrowWidth = 0.8f;
constexpr float kArrowGap = 4.0f;
constexpr float kExpandWidth = 0.95f;
constexpr float kExpandGap = 4.0f;

std::string_view trim(std::string_view s) {
  while (!s.empty() && std::isspace(static_cast<unsigned char>(s.front()))) s.remove_prefix(1);
  while (!s.empty() && std::isspace(static_cast<unsigned char>(s.back()))) s.remove_suffix(1);
  return s;
}

bool parseRgbTriplet(std::string_view s, uint32_t &out) {
  int rgb[3] = {0, 0, 0};
  size_t pos = 0;
  for (int i = 0; i < 3; ++i) {
    size_t comma = s.find(',', pos);
    if (i < 2 && comma == std::string_view::npos) return false;
    std::string_view part = trim(i < 2 ? s.substr(pos, comma - pos) : s.substr(pos));
    int v = 0;
    const auto [end, ec] = std::from_chars(part.data(), part.data() + part.size(), v);
    if (ec != std::errc{} || end != part.data() + part.size() || v < 0 || v > 255) return false;
    rgb[i] = v;
    if (i < 2) pos = comma + 1;
  }
  out = (static_cast<uint32_t>(rgb[0]) << 16) | (static_cast<uint32_t>(rgb[1]) << 8) | static_cast<uint32_t>(rgb[2]);
  return true;
}

}  // namespace

CandidateConfig CandidateConfig::parse(std::string_view ini) {
  CandidateConfig cfg;
  std::istringstream in{std::string(ini)};
  std::string line;
  std::string section;
  while (std::getline(in, line)) {
    if (!line.empty() && line.back() == '\r') line.pop_back();
    const std::string_view t = trim(line);
    if (t.empty() || t.front() == '#' || t.front() == ';') continue;
    if (t.size() > 1 && t.front() == '[' && t.back() == ']') {
      section = std::string(t.substr(1, t.size() - 2));
      continue;
    }
    if (section != "Candidates") continue;
    const size_t eq = t.find('=');
    if (eq == std::string_view::npos) continue;
    const std::string_view key = trim(t.substr(0, eq));
    const std::string_view val = trim(t.substr(eq + 1));
    if (key == "Vertical") {
      cfg.vertical = (val == "1" || val == "true" || val == "True");
    } else if (key == "Picnic") {
      cfg.picnic = !(val == "0" || val == "false" || val == "False");
    } else if (key == "PinyinRow") {
      cfg.pinyinRow = !(val == "0" || val == "false" || val == "False");
    } else if (key == "FontSize") {
      int n = 0;
      const auto [end, ec] = std::from_chars(val.data(), val.data() + val.size(), n);
      if (ec == std::errc{} && end == val.data() + val.size()) {
        cfg.fontSize = std::clamp(n, 8, 72);
      }
    }
  }
  return cfg;
}

uint32_t mixColor(uint32_t a, uint32_t b, float t) {
  t = std::clamp(t, 0.0f, 1.0f);
  uint32_t out = 0;
  for (int shift : {16, 8, 0}) {
    const float ca = static_cast<float>((a >> shift) & 0xffu);
    const float cb = static_cast<float>((b >> shift) & 0xffu);
    out |= static_cast<uint32_t>(std::lround(ca * t + cb * (1.0f - t))) << shift;
  }
  return out;
}

double luminance(uint32_t c) {
  double l = 0.0;
  for (auto [shift, weight] : {std::pair{16, 0.2126}, {8, 0.7152}, {0, 0.0722}}) {
    const double v = static_cast<double>((c >> shift) & 0xffu) / 255.0;
    l += weight * (v <= 0.04045 ? v / 12.92 : std::pow((v + 0.055) / 1.055, 2.4));
  }
  return l;
}

double contrast(uint32_t a, uint32_t b) {
  const double la = luminance(a);
  const double lb = luminance(b);
  return (std::max(la, lb) + 0.05) / (std::min(la, lb) + 0.05);
}

void CandidateLayout::run(const Measure &measure) {
  const float s = scale;
  const float margin = std::round(kMargin * s);
  const float spacing = std::round(kSpacing * s);
  const float candSpacing = std::round((vertical ? kVertCandidateSpacing : kHorizCandidateSpacing) * s);
  const float expandedColGap = std::round(kExpandedColSpacing * s);
  const float expandedRowGap = std::round(kExpandedRowSpacing * s);
  const float expandedRightInset = std::round(kExpandedRightInset * s);
  const float space = std::round(kHiliteSpacing * s);
  const float minWidth = std::round(kMinWidth * s);
  const float shadow = picnic ? std::round(kPicnicShadow * s) : 0.0f;
  const float border = picnic ? std::round(kPicnicBorder * s) : 1.0f;
  const bool expandedGrid = expanded && !vertical;
  const bool initialHasNext = hasNext;
  const bool showExpand = !vertical && !cells.empty() && (expanded || hasPrev || initialHasNext);
  const bool initialArrows = hasPrev || initialHasNext;

  const Box line = measure("\xe2\x80\xb9\xe2\x80\xba", 0.0f, 0.0f);  // "‹›"
  const float lineH = std::max(1.0f, line.b - line.t);
  const float arrowW = std::round(lineH * kArrowWidth);
  const float arrowGap = std::round(kArrowGap * s);
  const float arrowsW = 2.0f * arrowW + arrowGap;
  const float expandW = std::round(lineH * kExpandWidth);
  const float expandGap = std::round(kExpandGap * s);

  float digitH = 0.0f;
  digitLabelW_ = 0.0f;
  float emWidth = lineH;
  if (expandedGrid) {
    for (int d = 1; d <= kExpandedMaxCols; ++d) {
      const Box db = measure(std::to_string(d) + ".", 0.0f, 0.0f);
      digitLabelW_ = std::max(digitLabelW_, db.width());
      digitH = std::max(digitH, db.height());
    }
    const Box emBox = measure("\xe6\xb5\x8b", 0.0f, 0.0f);  // "测"
    if (emBox.width() > 0.0f) emWidth = emBox.width();
  }
  const float digitSlot = expandedGrid ? (digitLabelW_ + space) : 0.0f;
  expandedSpace_ = space;
  expandedRaw_.clear();
  std::vector<float> expandedItemWidths;
  std::vector<float> expandedItemHeights;
  if (expandedGrid) {
    expandedRaw_.reserve(cells.size());
    expandedItemWidths.reserve(cells.size());
    expandedItemHeights.reserve(cells.size());
    for (Cell &c : cells) {
      c.label.clear();
      c.labelBox = {};
      c.textBox = {};
      c.commentBox = {};
      c.ellipsizeText = false;
      c.ellipsizeComment = false;
      const Box tb = measure(c.text, 0.0f, 0.0f);
      const Box cb = c.comment.empty() ? Box{} : measure(c.comment, 0.0f, 0.0f);
      const float tw = tb.width();
      const float th = tb.height();
      const float cw = cb.empty() ? 0.0f : cb.width();
      const float ch = cb.empty() ? 0.0f : cb.height();
      expandedRaw_.push_back({tw, th, cw, ch});
      expandedItemWidths.push_back(tw + (c.comment.empty() ? 0.0f : space + cw));
      expandedItemHeights.push_back(std::max({digitH, th, ch}));
    }
  }

  float shift = 0.0f;
  float pigW = 0.0f;
  float pigH = 0.0f;
  bool effectiveHasNext = initialHasNext;

  for (int pass = 0; pass < 2; ++pass) {
    if (!expandedGrid) {
      for (Cell &c : cells) {
        float x = 0.0f;
        c.ellipsizeText = false;
        c.ellipsizeComment = false;
        c.labelBox = c.label.empty() ? Box{} : measure(c.label, x, 0.0f);
        if (!c.label.empty()) x = c.labelBox.r + space;
        c.textBox = measure(c.text, x, 0.0f);
        c.commentBox = {};
        if (!c.comment.empty() && !vertical) {
          c.commentBox = measure(c.comment, c.textBox.r + space, 0.0f);
        }
        c.all = {0.0f, 0.0f, c.commentBox.empty() ? c.textBox.r : c.commentBox.r,
                 std::max({c.labelBox.b, c.textBox.b, c.commentBox.b})};
      }
    }

    const bool headerControls = initialArrows || showExpand;
    const float headerControlsW =
        (initialArrows ? arrowsW : 0.0f) + (initialArrows && showExpand ? expandGap : 0.0f) +
        (showExpand ? expandW : 0.0f);

    float y = margin;
    float right = 0.0f;
    auto row = [&](float r) { right = std::max(right, r); };

    preeditBoxes.clear();
    prevBox = nextBox = expandBox = dividerBox = pigBox = {};
    rows.clear();
    gridCols = 0;
    activeRow = -1;
    visibleCount = 0;

    float topH = 0.0f;
    if (!preedit.empty()) {
      float x = margin;
      for (const auto &seg : preedit) {
        const Box b = measure(seg, x, y);
        preeditBoxes.push_back(b);
        x = b.r;
        topH = std::max(topH, b.b - b.t);
      }
      row(x + (headerControls ? spacing + headerControlsW : 0.0f));
    }
    auxBox = {};
    if (!aux.empty()) {
      const float auxY = preedit.empty() ? y : y + topH + spacing;
      auxBox = measure(aux, margin, auxY);
      if (preedit.empty()) topH = auxBox.b - auxBox.t;
      row(auxBox.r + (headerControls && preedit.empty() ? spacing + headerControlsW : 0.0f));
    }
    const float arrowTop = y;
    const bool hasHeader = !preedit.empty() || !aux.empty() || (headerControls && !cells.empty());
    if (!preedit.empty() || !aux.empty()) {
      y = (aux.empty() ? y + topH : auxBox.b) + spacing;
    } else if (headerControls && !cells.empty()) {
      topH = lineH;
      row(margin + headerControlsW);
      y += topH + spacing;
    }

    // Language pill or aux-only popup (no candidates -> no pig).
    if (cells.empty()) {
      cardHeight = std::max(2.0f * margin, y - spacing + margin);
      width = std::max({right + margin, keepWidth - shift, cardHeight});
      // Center single-line pill text horizontally when expanded to a balanced square keycap.
      if (preeditBoxes.size() == 1 && aux.empty()) {
        const float textW = preeditBoxes[0].width();
        const float centeredX = std::round((width - textW) / 2.0f);
        preeditBoxes[0].move(centeredX - preeditBoxes[0].l, 0.0f);
      }
      height = cardHeight + shadow;
      break;
    }

    float dividerY = 0.0f;
    if (expandedGrid && hasHeader) {
      dividerY = std::round(y - spacing * 0.5f + 2.0f * s);
      y += std::round(4.0f * s);
    }

    const float top = y;
    if (expandedGrid) {
      if (keepWidth > 0.0f) {
        width = std::min(std::max(keepWidth - shift, minWidth), maxWidth - shift);
      } else {
        float inner = 0.0f;
        const size_t sample = std::min<size_t>(expandedItemWidths.size(), 6);
        for (size_t i = 0; i < sample; ++i) {
          inner += (i ? expandedColGap : 0.0f) + digitSlot + expandedItemWidths[i];
        }
        width = std::min(std::max({margin + inner + margin, right + margin, minWidth}), maxWidth - shift);
      }
      const float contentW = std::max(1.0f, width - 2.0f * margin - expandedRightInset);
      const ExpandedGridLayout grid =
          packExpandedGrid(expandedItemWidths, contentW, digitSlot, emWidth, expandedColGap, maxRows, forcedCols);
      gridCols = grid.cols;
      rows = grid.rows;
      visibleCount = grid.cells.size();

      for (size_t r = 0; r < grid.rows.size(); ++r) {
        if (r > 0) y += expandedRowGap;
        float rowH = digitH;
        for (int i = grid.rows[r].start; i < grid.rows[r].end; ++i) {
          rowH = std::max(rowH, expandedItemHeights[static_cast<size_t>(i)]);
        }
        for (int i = grid.rows[r].start; i < grid.rows[r].end; ++i) {
          const auto &gc = grid.cells[static_cast<size_t>(i)];
          cells[static_cast<size_t>(i)].all = {margin + gc.left, y, margin + gc.right, y + rowH};
        }
        y += rowH;
      }
    } else {
      float inner = 0.0f;
      float widest = 0.0f;
      for (size_t i = 0; i < cells.size(); ++i) {
        const float w = cells[i].all.r;
        widest = std::max(widest, w);
        inner = vertical ? 0.0f : inner + (i ? candSpacing : 0.0f) + w;
      }
      float commentLeft = 0.0f;
      float commentRight = 0.0f;
      if (vertical) {
        commentLeft = margin + widest + space;
        commentRight = margin + widest;
        for (Cell &c : cells) {
          if (!c.comment.empty()) {
            commentRight = std::max(commentRight, commentLeft + measure(c.comment, 0.0f, 0.0f).r);
          }
        }
        inner = commentRight - margin;
      }

      const float fit = margin + (vertical ? inner : widest) + margin;
      const float w = keepWidth > 0.0f ? std::max(keepWidth - shift, fit) : margin + inner + margin;
      width = std::max(std::min(std::max({w, right + margin, minWidth}), maxWidth - shift), fit);

      if (vertical) {
        for (size_t i = 0; i < cells.size(); ++i) {
          Cell &c = cells[i];
          if (i) y += candSpacing;
          if (!c.labelBox.empty()) c.labelBox.move(margin, y);
          c.textBox.move(margin, y);
          c.all = {margin, y, width - margin, y + c.all.b};
          if (!c.comment.empty()) {
            c.commentBox = measure(c.comment, commentLeft, c.textBox.t);
          }
          y = c.all.b;
        }
      } else {
        float x = margin;
        float h = 0.0f;
        size_t rowStart = 0;
        auto endRow = [&](size_t end) {
          for (size_t j = rowStart; j < end; ++j) cells[j].all.b = cells[j].all.t + h;
          rows.push_back({static_cast<int>(rowStart), static_cast<int>(end)});
          y += h;
        };
        for (size_t i = 0; i < cells.size(); ++i) {
          Cell &c = cells[i];
          const float cw = c.all.r;
          const float ch = c.all.b;
          if (i && x + candSpacing + cw > width - margin) {
            endRow(i);
            y += candSpacing;
            x = margin;
            h = 0.0f;
            rowStart = i;
          } else if (i) {
            x += candSpacing;
          }
          if (!c.labelBox.empty()) c.labelBox.move(x, y);
          c.textBox.move(x, y);
          if (!c.commentBox.empty()) c.commentBox.move(x, y);
          c.all = {x, y, x + cw, y};
          x += cw;
          h = std::max(h, ch);
        }
        endRow(cells.size());
      }
      visibleCount = cells.size();
    }

    if (expandedGrid && dividerY > 0.0f) {
      dividerBox = {margin, dividerY, width - margin, dividerY + 1.0f};
    }

    cardHeight = y + margin;
    height = cardHeight + shadow;

    effectiveHasNext = expandedGrid ? ((visibleCount < cells.size()) || initialHasNext) : initialHasNext;
    const bool effectiveArrows = hasPrev || effectiveHasNext;
    const bool effectiveControls = effectiveArrows || showExpand;
    const float effectiveControlsW =
        (effectiveArrows ? arrowsW : 0.0f) + (effectiveArrows && showExpand ? expandGap : 0.0f) +
        (showExpand ? expandW : 0.0f);

    if (effectiveControls) {
      const float t = arrowTop + std::round((topH - lineH) / 2.0f);
      float rx = width - margin;
      if (showExpand) {
        expandBox = {rx - expandW, t, rx, t + lineH};
        rx = expandBox.l - (effectiveArrows ? expandGap : 0.0f);
      }
      if (effectiveArrows) {
        nextBox = {rx - arrowW, t, rx, t + lineH};
        prevBox = nextBox;
        prevBox.move(-(arrowsW - arrowW), 0.0f);
      }
    }

    if (!aux.empty()) {
      const float maxAuxR = width - margin - (effectiveControls && preedit.empty() ? spacing + effectiveControlsW : 0.0f);
      auxBox.r = std::min(auxBox.r, std::max(auxBox.l, maxAuxR));
    }

    if (!picnic) break;

    // Picnic pig placement inside top-left corner (HideOverlayIfOversize when cardHeight < pigH + borders).
    if (pass == 0) {
      const float rowH = cells[0].all.b - cells[0].all.t;
      const float desiredPigH = std::floor((rowH + margin) * 10.0f / 7.0f);
      if (cardHeight < desiredPigH + 2.0f * border) {
        break;  // HideOverlayIfOversize=True: omit pig on tiny single-row cards
      }
      pigH = desiredPigH;
      pigW = std::floor(pigH * kPigWidth / kPigHeight);
      shift = pigW + std::floor(margin / 2.0f) + std::floor(kPigGap * s);
      continue;
    }

    float pigTop = (preedit.empty() && aux.empty() && !effectiveControls) ? top : margin;
    pigTop = std::min(pigTop, cardHeight - border - pigH);
    pigTop = std::max(border, pigTop);
    pigBox = {margin, pigTop, margin + pigW, pigTop + pigH};
    for (Box &b : preeditBoxes) b.move(shift, 0.0f);
    if (!auxBox.empty()) auxBox.move(shift, 0.0f);
    if (!dividerBox.empty()) dividerBox.move(shift, 0.0f);
    for (size_t i = 0; i < visibleCount; ++i) {
      Cell &c = cells[i];
      c.all.move(shift, 0.0f);
      if (!c.labelBox.empty()) c.labelBox.move(shift, 0.0f);
      if (!c.textBox.empty()) c.textBox.move(shift, 0.0f);
      if (!c.commentBox.empty()) c.commentBox.move(shift, 0.0f);
    }
    width += shift;
    if (!prevBox.empty()) prevBox.move(shift, 0.0f);
    if (!nextBox.empty()) nextBox.move(shift, 0.0f);
    if (!expandBox.empty()) expandBox.move(shift, 0.0f);
    break;
  }

  if (expandedGrid) {
    hasNext = effectiveHasNext;
    cells.resize(visibleCount);
    expandedRaw_.resize(visibleCount);
    updateActiveRow(cursor, measure);
  }
}

void CandidateLayout::updateActiveRow(int newCursor, const Measure &measure) {
  cursor = newCursor;
  activeRow = -1;
  if (!expanded || vertical || cells.empty() || rows.empty()) return;

  const int clamped = (cursor >= 0 && static_cast<size_t>(cursor) < cells.size()) ? cursor : 0;
  for (size_t r = 0; r < rows.size(); ++r) {
    if (clamped >= rows[r].start && clamped < rows[r].end) {
      activeRow = static_cast<int>(r);
      break;
    }
  }

  for (size_t r = 0; r < rows.size(); ++r) {
    const bool isActive = static_cast<int>(r) == activeRow;
    const auto &row = rows[r];
    for (int i = row.start; i < row.end; ++i) {
      Cell &c = cells[static_cast<size_t>(i)];
      const ExpandedCellRaw raw = (static_cast<size_t>(i) < expandedRaw_.size())
                                      ? expandedRaw_[static_cast<size_t>(i)]
                                      : ExpandedCellRaw{};
      const float rowH = c.all.height();
      float tx = c.all.l;

      c.label.clear();
      c.labelBox = {};
      c.ellipsizeText = false;
      c.ellipsizeComment = false;

      if (isActive && (i - row.start) < kExpandedMaxCols) {
        c.label = std::to_string((i - row.start) + 1) + ".";
        const Box lb = measure(c.label, 0.0f, 0.0f);
        const float lx = c.all.l;
        const float ly = c.all.t + std::round((rowH - lb.height()) * 0.5f);
        c.labelBox = {lx, ly, lx + lb.width(), ly + lb.height()};
        tx = c.labelBox.r + expandedSpace_;
      }

      const float avail = std::max(0.0f, c.all.r - tx);
      const float ty = c.all.t + std::round((rowH - raw.textH) * 0.5f);
      if (raw.textW <= avail + 0.01f) {
        c.textBox = {tx, ty, tx + raw.textW, ty + raw.textH};
        if (!c.comment.empty() && c.textBox.r + expandedSpace_ < c.all.r) {
          const float commLeft = c.textBox.r + expandedSpace_;
          const float commAvail = std::max(0.0f, c.all.r - commLeft);
          const float cy = c.all.t + std::round((rowH - raw.commentH) * 0.5f);
          c.commentBox = {commLeft, cy, std::min(commLeft + raw.commentW, c.all.r), cy + raw.commentH};
          if (raw.commentW > commAvail + 0.01f) c.ellipsizeComment = true;
        } else {
          c.commentBox = {};
        }
      } else {
        c.textBox = {tx, ty, tx + avail, ty + raw.textH};
        c.commentBox = {};
        c.ellipsizeText = true;
      }
    }
  }
}

Box CandidateLayout::highlightBox(size_t index) const {
  if (index >= cells.size()) return {};
  const Cell &c = cells[index];
  if (!expanded || vertical) return c.all;
  float right = c.all.r;
  if (!c.commentBox.empty()) {
    right = c.commentBox.r;
  } else if (!c.textBox.empty()) {
    right = c.textBox.r;
  } else if (!c.labelBox.empty()) {
    right = c.labelBox.r;
  }
  right = std::clamp(right, c.all.l, c.all.r);
  return {c.all.l, c.all.t, right, c.all.b};
}

ExpandedGridMetrics CandidateLayout::expandedMetrics() const {
  ExpandedGridMetrics m;
  m.visibleCount = static_cast<int>(cells.size());
  m.gridCols = gridCols;
  m.rows = rows;
  m.cellCenterX.reserve(cells.size());
  for (const Cell &c : cells) {
    m.cellCenterX.push_back((c.all.l + c.all.r) * 0.5f);
  }
  return m;
}

int CandidateLayout::hit(float x, float y) const {
  if (!expandBox.empty() && expandBox.contains(x, y)) return kExpand;
  if (hasPrev && prevBox.contains(x, y)) return kPrev;
  if (hasNext && nextBox.contains(x, y)) return kNext;
  for (size_t i = 0; i < cells.size(); ++i) {
    if (cells[i].all.contains(x, y)) return static_cast<int>(i);
  }
  return kNone;
}

std::string pageWord(const std::vector<std::string> &segments, int highlight, bool pinyin) {
  std::string key;
  for (size_t i = 0; i < segments.size(); ++i) {
    if (pinyin) {
      for (char c : segments[i]) {
        if (c != ' ') key.push_back(c);
      }
    } else {
      key += (static_cast<int>(i) == highlight ? std::string("\x01") : segments[i]);
      key.push_back('\x02');
    }
  }
  return key;
}

KdeColors breezeLightColors() {
  KdeColors c;
  c.dark = false;
  c.windowBack = 0xeff0f1;
  c.windowText = 0x232629;
  c.selectionBack = 0x3daee9;
  c.selectionText = 0xfcfcfc;
  c.decorationFocus = 0x3daee9;
  c.inactiveText = 0x7f8c8d;
  return c;
}

KdeColors breezeDarkColors() {
  KdeColors c;
  c.dark = true;
  c.windowBack = 0x2a2e32;
  c.windowText = 0xfcfcfc;
  c.selectionBack = 0x3daee9;
  c.selectionText = 0xfcfcfc;
  c.decorationFocus = 0x3daee9;
  c.inactiveText = 0xa1a9b1;
  return c;
}

KdeColors parseKdeGlobals(std::string_view ini, bool fallbackDark) {
  KdeColors c = fallbackDark ? breezeDarkColors() : breezeLightColors();
  std::istringstream in{std::string(ini)};
  std::string line;
  std::string section;
  while (std::getline(in, line)) {
    if (!line.empty() && line.back() == '\r') line.pop_back();
    const std::string_view t = trim(line);
    if (t.empty() || t.front() == '#' || t.front() == ';') continue;
    if (t.size() > 1 && t.front() == '[' && t.back() == ']') {
      section = std::string(t.substr(1, t.size() - 2));
      continue;
    }
    const size_t eq = t.find('=');
    if (eq == std::string_view::npos) continue;
    const std::string_view key = trim(t.substr(0, eq));
    const std::string_view val = trim(t.substr(eq + 1));

    uint32_t rgb = 0;
    if (section == "Colors:Window") {
      if (key == "BackgroundNormal" && parseRgbTriplet(val, rgb)) {
        c.windowBack = rgb;
        c.hasWindowBack = true;
      } else if (key == "ForegroundNormal" && parseRgbTriplet(val, rgb)) {
        c.windowText = rgb;
        c.hasWindowText = true;
      } else if (key == "ForegroundInactive" && parseRgbTriplet(val, rgb)) {
        c.inactiveText = rgb;
        c.hasInactiveText = true;
      }
    } else if (section == "Colors:Selection") {
      if (key == "BackgroundNormal" && parseRgbTriplet(val, rgb)) {
        c.selectionBack = rgb;
        c.hasSelectionBack = true;
      } else if (key == "ForegroundNormal" && parseRgbTriplet(val, rgb)) {
        c.selectionText = rgb;
        c.hasSelectionText = true;
      }
    } else if (section == "Colors:View") {
      if (key == "DecorationFocus" && parseRgbTriplet(val, rgb)) {
        c.decorationFocus = rgb;
        c.hasDecorationFocus = true;
      } else if (key == "ForegroundInactive" && !c.hasInactiveText && parseRgbTriplet(val, rgb)) {
        c.inactiveText = rgb;
        c.hasInactiveText = true;
      }
    }
  }

  if (c.hasWindowBack) {
    c.dark = luminance(c.windowBack) < 0.2;
  }
  if (!c.hasWindowText) {
    c.windowText = c.dark ? 0xfcfcfc : 0x232629;
  }
  if (!c.hasInactiveText) {
    c.inactiveText = mixColor(c.windowText, c.windowBack, 0.65f);
  }
  return c;
}

Palette picnicPalette() {
  Palette p;
  p.text = 0x4a2f22;
  p.back = 0xfff7e8;
  p.border = 0x5b331c;
  p.shadow = 0xe7c9a4;
  p.hasShadow = true;
  p.hiliteText = 0x4a2f22;
  p.hiliteBack = 0xfde0e6;
  p.candText = 0x4a2f22;
  p.comment = 0x73533f;
  p.candHiliteText = 0xffffff;
  p.candHiliteBack = 0xc2506a;
  p.faint = mixColor(p.text, p.back, 0.25f);
  return p;
}

Palette kdeSystemPalette(const KdeColors &colors) {
  Palette p;
  p.back = colors.windowBack;
  p.text = colors.windowText;
  p.border = mixColor(colors.windowText, colors.windowBack, colors.dark ? 0.24f : 0.20f);
  p.shadow = 0;
  p.hasShadow = false;
  p.hiliteText = colors.windowText;
  p.hiliteBack = mixColor(colors.selectionBack, colors.windowBack, colors.dark ? 0.28f : 0.18f);
  p.candText = colors.windowText;
  p.comment = colors.hasInactiveText ? colors.inactiveText : mixColor(colors.windowText, colors.windowBack, 0.65f);
  p.candHiliteBack = colors.hasSelectionBack ? colors.selectionBack : colors.decorationFocus;
  if (colors.hasSelectionText && contrast(colors.selectionText, p.candHiliteBack) >= 4.5) {
    p.candHiliteText = colors.selectionText;
  } else {
    p.candHiliteText =
        contrast(0xffffff, p.candHiliteBack) >= contrast(0x000000, p.candHiliteBack) ? 0xffffff : 0x000000;
  }
  p.faint = mixColor(p.text, p.back, 0.45f);
  return p;
}

}  // namespace sebtype::daemon::ui
