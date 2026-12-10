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

// Layout metrics in logical pixels at 100% scale (matching Windows candidate_layout.cpp & fcitx5-theme).
constexpr float kMargin = 12.0f;
constexpr float kSpacing = 10.0f;
constexpr float kVertCandidateSpacing = 5.0f;
constexpr float kHorizCandidateSpacing = 12.0f;
constexpr float kHiliteSpacing = 4.0f;
constexpr float kMinWidth = 160.0f;
// Picnic pig PNG aspect (windows/data/sebtype-logo.png: 158x160) and gap to text rows.
constexpr float kPigWidth = 158.0f;
constexpr float kPigHeight = 160.0f;
constexpr float kPigGap = 9.0f;
constexpr float kPicnicBorder = 3.0f;
constexpr float kPicnicShadow = 2.0f;
// Page chevrons.
constexpr float kArrowWidth = 0.8f;
constexpr float kArrowGap = 4.0f;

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
  const float space = std::round(kHiliteSpacing * s);
  const float minWidth = std::round(kMinWidth * s);
  const float shadow = picnic ? std::round(kPicnicShadow * s) : 0.0f;
  const float border = picnic ? std::round(kPicnicBorder * s) : 1.0f;
  const bool arrows = hasPrev || hasNext;

  const Box line = measure("\xe2\x80\xb9\xe2\x80\xba", 0.0f, 0.0f);  // "‹›"
  const float lineH = std::max(1.0f, line.b - line.t);
  const float arrowW = std::round(lineH * kArrowWidth);
  const float arrowsW = arrows ? 2.0f * arrowW + std::round(kArrowGap * s) : 0.0f;

  float shift = 0.0f;
  float pigW = 0.0f;
  float pigH = 0.0f;

  for (int pass = 0; pass < 2; ++pass) {
    for (Cell &c : cells) {
      float x = 0.0f;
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

    float y = margin;
    float right = 0.0f;
    auto row = [&](float r) { right = std::max(right, r); };

    preeditBoxes.clear();
    prevBox = nextBox = pigBox = {};
    float topH = 0.0f;
    if (!preedit.empty()) {
      float x = margin;
      for (const auto &seg : preedit) {
        const Box b = measure(seg, x, y);
        preeditBoxes.push_back(b);
        x = b.r;
        topH = std::max(topH, b.b - b.t);
      }
      row(x + (arrows ? spacing + arrowsW : 0.0f));
    }
    auxBox = {};
    if (!aux.empty()) {
      const float auxY = preedit.empty() ? y : y + topH + spacing;
      auxBox = measure(aux, margin, auxY);
      if (preedit.empty()) topH = auxBox.b - auxBox.t;
      row(auxBox.r + (arrows && preedit.empty() ? spacing + arrowsW : 0.0f));
    }
    const float arrowTop = y;
    if (!preedit.empty() || !aux.empty()) {
      y = (aux.empty() ? y + topH : auxBox.b) + spacing;
    } else if (arrows && !cells.empty()) {
      topH = lineH;
      row(margin + arrowsW);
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

    const float top = y;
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

    cardHeight = y + margin;
    height = cardHeight + shadow;

    if (arrows) {
      const float t = arrowTop + std::round((topH - lineH) / 2.0f);
      nextBox = {width - margin - arrowW, t, width - margin, t + lineH};
      prevBox = nextBox;
      prevBox.move(-(arrowsW - arrowW), 0.0f);
    }

    if (!aux.empty()) {
      const float maxAuxR = width - margin - (arrows && preedit.empty() ? spacing + arrowsW : 0.0f);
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

    float pigTop = (preedit.empty() && aux.empty() && !arrows) ? top : margin;
    pigTop = std::min(pigTop, cardHeight - border - pigH);
    pigTop = std::max(border, pigTop);
    pigBox = {margin, pigTop, margin + pigW, pigTop + pigH};
    for (Box &b : preeditBoxes) b.move(shift, 0.0f);
    if (!auxBox.empty()) auxBox.move(shift, 0.0f);
    for (Cell &c : cells) {
      c.all.move(shift, 0.0f);
      if (!c.labelBox.empty()) c.labelBox.move(shift, 0.0f);
      c.textBox.move(shift, 0.0f);
      if (!c.commentBox.empty()) c.commentBox.move(shift, 0.0f);
    }
    width += shift;
    if (!prevBox.empty()) prevBox.move(shift, 0.0f);
    if (!nextBox.empty()) nextBox.move(shift, 0.0f);
    break;
  }
}

int CandidateLayout::hit(float x, float y) const {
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
