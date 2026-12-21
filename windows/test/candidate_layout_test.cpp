// The candidate window's layout (windows/src/tip/candidate_layout.h) with made-up text sizes: page arrows,
// a word's width kept over its pages, wrapping, and what a click hits (#276); and its colours, which follow
// Windows or are Picnic's, readable in each (#279). Builds anywhere:
//   c++ -std=c++20 -I windows/src/tip -I core/include windows/test/candidate_layout_test.cpp windows/src/tip/candidate_layout.cpp
// Apache-2.0, SebType.
#include "candidate_layout.h"

#include <cstdio>
#include <string>

using sebtype::win::Box;
using sebtype::win::CandidateLayout;

namespace {

int failures = 0;
#define CHECK(cond)                                                \
  do {                                                             \
    if (!(cond)) {                                                 \
      std::printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
      ++failures;                                                  \
    }                                                              \
  } while (0)

// Every character 10 px wide and 20 px tall.
Box measure(const std::wstring &text, float x, float y) { return {x, y, x + 10.0f * text.size(), y + 20}; }

CandidateLayout page(bool vertical, std::initializer_list<const wchar_t *> words, float keepWidth = 0) {
  CandidateLayout l;
  l.vertical = vertical;
  l.preedit = {L"ni hao"};
  int n = 0;
  for (const wchar_t *w : words) l.cells.push_back({std::to_wstring(++n) + L".", w, L""});
  l.hasPrev = keepWidth > 0, l.hasNext = true;
  l.keepWidth = keepWidth;
  l.maxWidth = 1000;
  l.run(measure);
  return l;
}

bool sameRow(const CandidateLayout &l, size_t a, size_t b) { return l.cells[a].all.t == l.cells[b].all.t; }

}  // namespace

int main() {
  // Across: the first page on one row, controls (< > ⌄) at the top right in the pinyin row.
  const auto first = page(false, {L"你好", L"拟好", L"你", L"尼", L"泥", L"逆"});
  CHECK(sameRow(first, 0, 5));
  CHECK(!first.expandBox.empty());
  CHECK(first.expandBox.r == first.width - 12);
  CHECK(first.expandBox.t == first.preeditBoxes[0].t && first.expandBox.b == first.preeditBoxes[0].b);
  CHECK(first.nextBox.r < first.expandBox.l);
  CHECK(first.nextBox.t == first.preeditBoxes[0].t && first.nextBox.b == first.preeditBoxes[0].b);
  CHECK(first.prevBox.r < first.nextBox.l);
  CHECK(first.preeditBoxes[0].r < first.prevBox.l);
  CHECK(first.cells.back().all.r <= first.width - 12);

  // A later page with long candidates keeps the width and wraps: taller, not wider, the controls in place.
  const auto later = page(false, {L"中华人民共和国国务院", L"中华人民共和国", L"中华人民", L"中华", L"中"}, first.width);
  CHECK(later.width == first.width);
  CHECK(later.height > first.height);
  CHECK(!sameRow(later, 0, 4));
  CHECK(later.expandBox.l == first.expandBox.l && later.expandBox.t == first.expandBox.t);
  CHECK(later.nextBox.l == first.nextBox.l && later.nextBox.t == first.nextBox.t);
  for (const auto &c : later.cells) CHECK(c.all.r <= later.width - 12);
  // A short later page keeps the width too.
  CHECK(page(false, {L"你"}, first.width).width == first.width);
  // One candidate wider than the kept width widens the box for it.
  const auto wide = page(false, {L"一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十"}, first.width);
  CHECK(wide.width > first.width);

  // The monitor's width: the first page wraps within it.
  {
    CandidateLayout l;
    l.vertical = false;
    for (int i = 0; i < 9; ++i) l.cells.push_back({L"1.", L"中华人民共和国", L""});
    l.maxWidth = 400;
    l.run(measure);
    CHECK(l.width <= 400);
    CHECK(!sameRow(l, 0, 8));
  }

  // Down: arrows in the same spot (no expand chevron in vertical mode); the first page's width kept.
  const auto down = page(true, {L"你好", L"拟好", L"你"});
  CHECK(down.expandBox.empty());
  CHECK(down.nextBox.r == down.width - 12 && down.nextBox.t == down.preeditBoxes[0].t);
  CHECK(page(true, {L"你"}, down.width).width == down.width);
  CHECK(page(true, {L"中华人民共和国国务院中华人民共和国"}, down.width).width > down.width);

  // The pig (Picnic) sits left; the controls stay at the right edge.
  {
    CandidateLayout l;
    l.vertical = false, l.picnic = true;
    l.preedit = {L"ni hao"};
    l.cells = {{L"1.", L"你好", L""}, {L"2.", L"你", L""}};
    l.hasNext = true;
    l.run(measure);
    CHECK(!l.pigBox.empty() && l.pigBox.r < l.cells[0].all.l && l.pigBox.r < l.preeditBoxes[0].l);
    CHECK(l.expandBox.r == l.width - 12 && l.nextBox.r < l.expandBox.l);
  }

  // Inline preedit with aux in the top row (PC Japanese romaji aux): aux sits beside the page arrows without
  // overlap, shifts beside the pig in Picnic, and widens cleanly if aux grows on a later page.
  {
    CandidateLayout l;
    l.vertical = true;
    l.aux = L"ojousama";
    l.cells = {{L"", L"お嬢様", L""}, {L"", L"おじょうさま", L""}};
    l.hasNext = true;
    l.maxWidth = 1000;
    l.run(measure);
    CHECK(l.preeditBoxes.empty());
    CHECK(l.auxBox.l == 12 && l.auxBox.t == 12);
    CHECK(l.nextBox.t == l.auxBox.t && l.nextBox.b == l.auxBox.b);
    CHECK(l.auxBox.r < l.prevBox.l && l.prevBox.r < l.nextBox.l && l.nextBox.r == l.width - 12);
    CHECK(l.auxBox.b < l.cells[0].all.t);

    CandidateLayout wider = l;
    wider.aux = L"ojousama  10/18";
    wider.hasPrev = true;
    wider.keepWidth = l.width;
    wider.run(measure);
    CHECK(wider.width > l.width);
    CHECK(wider.auxBox.r < wider.prevBox.l && wider.nextBox.r == wider.width - 12);

    CandidateLayout picnicAux = l;
    picnicAux.picnic = true;
    picnicAux.run(measure);
    CHECK(!picnicAux.pigBox.empty() && picnicAux.pigBox.r < picnicAux.auxBox.l);
    CHECK(picnicAux.auxBox.r < picnicAux.prevBox.l && picnicAux.nextBox.r == picnicAux.width - 12);

    // Narrow monitor (maxWidth = 300) with a long romaji aux + arrows: auxBox is clamped before prevBox
    // (leaving kSpacing = 10 px gap) and inside the card margin, both in normal and Picnic layouts.
    CandidateLayout narrow;
    narrow.vertical = true;
    narrow.aux = L"watashihanihongononyuuryokutesutowoshiteimasu  10/18";
    narrow.cells = {{L"", L"私は日本語の入力テスト", L""}, {L"", L"わたしはにほんご", L""}};
    narrow.hasPrev = narrow.hasNext = true;
    narrow.maxWidth = 300;
    narrow.run(measure);
    CHECK(narrow.width <= 300);
    CHECK(narrow.auxBox.r <= narrow.prevBox.l - 10);
    CHECK(narrow.auxBox.r <= narrow.width - 12);
    CHECK(narrow.auxBox.r > narrow.auxBox.l);

    CandidateLayout narrowPicnic = narrow;
    narrowPicnic.picnic = true;
    narrowPicnic.run(measure);
    CHECK(!narrowPicnic.pigBox.empty() && narrowPicnic.pigBox.r < narrowPicnic.auxBox.l);
    CHECK(narrowPicnic.auxBox.r <= narrowPicnic.prevBox.l - 10);
    CHECK(narrowPicnic.auxBox.r <= narrowPicnic.width - 12);

    // Narrow monitor without arrows: auxBox clamps to the right card margin.
    CandidateLayout narrowNoArrows = narrow;
    narrowNoArrows.hasPrev = narrowNoArrows.hasNext = false;
    narrowNoArrows.run(measure);
    CHECK(narrowNoArrows.width <= 300);
    CHECK(narrowNoArrows.auxBox.r <= narrowNoArrows.width - 12);
    CHECK(narrowNoArrows.auxBox.r > narrowNoArrows.auxBox.l);
  }

  // Clicks: a candidate, expand chevron, an arrow, and the faint arrow of a page that doesn't exist.
  CHECK(first.hit(first.cells[2].all.l + 1, first.cells[2].all.t + 1) == 2);
  CHECK(first.hit(first.expandBox.l + 1, first.expandBox.t + 1) == CandidateLayout::kExpand);
  CHECK(first.hit(first.nextBox.l + 1, first.nextBox.t + 1) == CandidateLayout::kNext);
  CHECK(first.hit(first.prevBox.l + 1, first.prevBox.t + 1) == CandidateLayout::kNone);
  CHECK(later.hit(later.prevBox.l + 1, later.prevBox.t + 1) == CandidateLayout::kPrev);
  CHECK(later.hit(later.cells[4].all.l + 1, later.cells[4].all.b - 1) == 4);
  CHECK(first.hit(1, 1) == CandidateLayout::kNone);

  // Expanded multi-row layout (#849): exact same width as collapsed, capped at 5 rows, active-row 1..N labels
  // without reflow on updateActiveRow, expand button stays at exact pixel coordinates, Picnic pig stays compact.
  for (bool picnic : {false, true}) {
    CandidateLayout col;
    col.vertical = false;
    col.picnic = picnic;
    col.preedit = {L"shi"};
    col.cells = {{L"1.", L"是", L""}, {L"2.", L"时", L""}, {L"3.", L"事", L""},
                 {L"4.", L"十", L""}, {L"5.", L"市", L""}, {L"6.", L"世", L""}};
    col.hasNext = true;
    col.maxWidth = 1000;
    col.run(measure);

    CandidateLayout exp;
    exp.vertical = false;
    exp.picnic = picnic;
    exp.expanded = true;
    exp.maxRows = 5;
    exp.cursor = 0;
    exp.preedit = {L"shi"};
    exp.keepWidth = col.width;
    exp.maxWidth = 1000;
    for (int i = 0; i < 40; ++i) exp.cells.push_back({L"", L"测试", L""});
    exp.run(measure);

    CHECK(exp.width == col.width);
    CHECK(exp.height > col.height);
    CHECK(exp.rows.size() == 5u);
    CHECK(exp.visibleCount == exp.cells.size() && exp.visibleCount < 40u);
    CHECK(exp.hasNext);
    CHECK(!exp.dividerBox.empty());
    CHECK(exp.expandBox.l == col.expandBox.l && exp.expandBox.t == col.expandBox.t);
    CHECK(exp.expandBox.l - exp.nextBox.r == exp.nextBox.l - exp.prevBox.r);
    CHECK(exp.hit(exp.expandBox.l + 1, exp.expandBox.t + 1) == CandidateLayout::kExpand);
    CHECK(exp.hit(exp.nextBox.l + 1, exp.nextBox.t + 1) == CandidateLayout::kNext);
    // Active row (row 0) has 1..N labels flush at each column left edge; inactive rows have no phantom indent.
    CHECK(exp.activeRow == 0);
    for (int i = exp.rows[0].start; i < exp.rows[0].end; ++i) {
      CHECK(!exp.cells[i].label.empty());
      CHECK(exp.cells[i].labelBox.l == exp.cells[i].all.l);
      CHECK(exp.cells[i].textBox.l > exp.cells[i].labelBox.r);
    }
    for (int i = exp.rows[1].start; i < static_cast<int>(exp.cells.size()); ++i) {
      CHECK(exp.cells[i].label.empty());
      CHECK(exp.cells[i].textBox.l == exp.cells[i].all.l);
    }
    // Columns align vertically across rows.
    const int row0Count = exp.rows[0].end - exp.rows[0].start;
    for (size_t r = 1; r < exp.rows.size(); ++r) {
      CHECK(exp.rows[r].end - exp.rows[r].start == row0Count);
      for (int c = 0; c < row0Count; ++c) {
        CHECK(exp.cells[exp.rows[r].start + c].all.l == exp.cells[exp.rows[0].start + c].all.l);
        CHECK(exp.cells[exp.rows[r].start + c].all.r == exp.cells[exp.rows[0].start + c].all.r);
      }
    }

    // Moving active row via updateActiveRow moves labels to row 1 without shifting any cell bounds or row breaks,
    // and removes the digit slot from row 0 so row 0 has zero phantom indent.
    const auto row0BoxBefore = exp.cells[0].all;
    const auto row1BoxBefore = exp.cells[exp.rows[1].start].all;
    exp.updateActiveRow(exp.rows[1].start, measure);
    CHECK(exp.activeRow == 1);
    CHECK(exp.cells[0].label.empty());
    CHECK(exp.cells[0].textBox.l == exp.cells[0].all.l);
    CHECK(exp.cells[exp.rows[1].start].label == L"1.");
    CHECK(exp.cells[exp.rows[1].start].labelBox.l == exp.cells[exp.rows[1].start].all.l);
    CHECK(exp.cells[exp.rows[1].start].textBox.l > exp.cells[exp.rows[1].start].labelBox.r);
    CHECK(exp.cells[0].all.l == row0BoxBefore.l && exp.cells[0].all.r == row0BoxBefore.r);
    CHECK(exp.cells[exp.rows[1].start].all.l == row1BoxBefore.l && exp.cells[exp.rows[1].start].all.r == row1BoxBefore.r);
    CHECK(exp.hit(exp.cells[exp.rows[2].start].all.l + 1, exp.cells[exp.rows[2].start].all.t + 1) == exp.rows[2].start);
    // Right-edge breathing room: rightmost grid cell stays comfortably inside right card margin (12 + 4 px inset).
    CHECK(exp.cells[exp.rows[0].end - 1].all.r <= exp.width - 16 + 0.01f);
    // Highlight pill hugs content tightly while cell `all` keeps full grid column width.
    const auto hiRow1 = exp.highlightBox(exp.rows[1].start);
    CHECK(hiRow1.l == exp.cells[exp.rows[1].start].all.l && hiRow1.r == exp.cells[exp.rows[1].start].textBox.r);
    CHECK(hiRow1.r <= exp.cells[exp.rows[1].start].all.r);

    // Mixed 2-char + 1-char + multi-column phrase aligns onto shared columns across rows without inflating column width.
    CandidateLayout mixed;
    mixed.vertical = false;
    mixed.picnic = picnic;
    mixed.expanded = true;
    mixed.maxRows = 5;
    mixed.cursor = 0;
    mixed.preedit = {L"ce shi"};
    mixed.keepWidth = col.width + 120;
    mixed.maxWidth = 1000;
    mixed.cells = {
        {L"", L"测试", L""}, {L"", L"测时", L""}, {L"", L"策试", L""}, {L"", L"册谥", L""}, {L"", L"测", L""}, {L"", L"策", L""},
        {L"", L"侧", L""},   {L"", L"册", L""},   {L"", L"厕", L""},   {L"", L"笧", L""},   {L"", L"恻", L""}, {L"", L"测试项目说明", L""},
    };
    mixed.run(measure);
    CHECK(mixed.rows.size() >= 2u);
    CHECK(mixed.cells[mixed.rows[1].start].all.l == mixed.cells[0].all.l);
    CHECK(mixed.cells[mixed.rows[1].start].textBox.l == mixed.cells[0].all.l);
    // Long 6-char phrase spans > 1 base column without shrinking row 0/1 density.
    const float baseColW = mixed.cells[0].all.r - mixed.cells[0].all.l;
    CHECK(mixed.cells.back().all.r - mixed.cells.back().all.l > baseColW + 1.0f);
    mixed.updateActiveRow(4, measure);
    CHECK((mixed.highlightBox(4).r - mixed.highlightBox(4).l) < (mixed.cells[4].all.r - mixed.cells[4].all.l));

    if (picnic) {
      CHECK(!exp.pigBox.empty());
      CHECK(exp.pigBox.b - exp.pigBox.t == col.pigBox.b - col.pigBox.t);
      CHECK(exp.pigBox.r < exp.cells[0].all.l && exp.pigBox.r < exp.dividerBox.l);
    } else {
      CHECK(exp.pigBox.empty());
    }

    // Oversized candidate in expanded mode stays strictly locked to collapsed width and sets
    // ellipsizeText / ellipsizeComment independently.
    CandidateLayout oversized;
    oversized.vertical = false;
    oversized.picnic = picnic;
    oversized.expanded = true;
    oversized.maxRows = 5;
    oversized.cursor = 0;
    oversized.preedit = {L"shi"};
    oversized.keepWidth = col.width;
    oversized.maxWidth = 1000;
    oversized.cells = {
        {L"", L"是", L""},
        {L"", L"一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十", L""},
        {L"", L"时", L"这是一个非常非常非常非常非常非常非常非常长的注释说明"},
    };
    oversized.run(measure);
    CHECK(oversized.width == col.width);
    CHECK(oversized.cells.size() == 3u && oversized.cells[1].ellipsizeText && !oversized.cells[1].ellipsizeComment);
    CHECK(oversized.cells[1].all.r <= oversized.width - 12);
    CHECK(oversized.cells[1].textBox.r <= oversized.width - 12);
    CHECK(!oversized.cells[2].ellipsizeText && oversized.cells[2].ellipsizeComment);
    CHECK(oversized.cells[2].commentBox.r <= oversized.width - 12);
  }

  // No other page: no arrows.
  {
    CandidateLayout l;
    l.preedit = {L"a"};
    l.cells = {{L"1.", L"啊", L""}};
    l.run(measure);
    CHECK(l.prevBox.empty() && l.nextBox.empty());
  }

  // The window reuses one layout: a popup after a Picnic page with arrows has neither arrows nor pig (#348).
  {
    CandidateLayout l;
    l.vertical = false, l.picnic = true;
    l.preedit = {L"ni"};
    l.cells = {{L"1.", L"你", L""}};
    l.hasNext = true;
    l.maxWidth = 1000;
    l.run(measure);
    CHECK(!l.nextBox.empty() && !l.pigBox.empty());
    l.preedit = {L"日本語暂不可用"};
    l.cells.clear();
    l.hasPrev = l.hasNext = false;
    l.run(measure);
    CHECK(l.prevBox.empty() && l.nextBox.empty() && l.pigBox.empty());
  }

  // A word's pages: Rime's pinyin row moves its spaces and highlight; Mozc's converted segment changes.
  using sebtype::win::pageWord;
  CHECK(pageWord({L"ni hao"}, 0, true) == pageWord({L"ni", L"hao"}, 0, true));
  CHECK(pageWord({L"ni hao"}, 0, true) != pageWord({L"ni hao", L"m"}, 0, true));
  CHECK(pageWord({L"今日", L"は"}, 0, false) == pageWord({L"京", L"は"}, 0, false));
  CHECK(pageWord({L"今日", L"は"}, 0, false) != pageWord({L"今日", L"は"}, 1, false));
  CHECK(pageWord({L"きょう"}, -1, false) != pageWord({L"きょうは"}, -1, false));

  // Colours. Every text, the comments and the faint arrow readable on what they sit on, in light and dark
  // mode with a pale and a deep accent, and in Windows' high-contrast themes.
  using sebtype::win::contrast;
  using sebtype::win::Palette;
  using sebtype::win::SystemColors;
  auto readable = [](const Palette &p) {
    CHECK(contrast(p.text, p.back) >= 4.5);
    CHECK(contrast(p.candText, p.back) >= 4.5);
    CHECK(contrast(p.comment, p.back) >= 4.5);
    CHECK(contrast(p.hiliteText, p.hiliteBack) >= 4.5);
    CHECK(contrast(p.candHiliteText, p.candHiliteBack) >= 4.5);
    CHECK(contrast(p.faint, p.back) >= 3);
    CHECK(contrast(p.faint, p.back) < contrast(p.text, p.back));  // still fainter than a page that exists
  };
  // Accent shades as Windows 11 makes them: its default blue, and yellow (a pale accent).
  const SystemColors blue{false, false, 0x4cc2ff, 0x0067c0}, yellow{false, false, 0xffe980, 0xc29b00};
  for (SystemColors c : {blue, yellow}) {
    for (bool dark : {false, true}) {
      c.dark = dark;
      const Palette p = sebtype::win::systemPalette(c);
      readable(p);
      CHECK(p.candHiliteBack == (dark ? c.accentLight2 : c.accentDark1));
      CHECK(dark == (p.back < 0x808080));
    }
  }
  // High contrast: the theme's own colours (Night sky's and Desert's).
  const SystemColors night{true, false, 0, 0, 0x000000, 0xffffff, 0x8ee3f0, 0x263b50, 0xa6a6a6},
      desert{true, false, 0, 0, 0xfffaef, 0x3d3d3d, 0x903909, 0xfff5e3, 0x676767};
  for (const SystemColors &c : {night, desert}) {
    const Palette p = sebtype::win::systemPalette(c);
    readable(p);
    CHECK(p.back == c.window && p.candHiliteBack == c.highlight && p.faint == c.grayText);
    // A high-contrast theme wins over the light or dark mode.
    SystemColors darkToo = c;
    darkToo.dark = true;
    CHECK(sebtype::win::systemPalette(darkToo).back == c.window);
  }
  // Picnic stays as it was.
  const Palette picnic = sebtype::win::picnicPalette();
  CHECK(picnic.back == 0xfff7e8 && picnic.candHiliteBack == 0xc2506a && picnic.comment == 0x73533f);

  std::printf("%s candidate layout\n", failures ? "FAIL" : "PASS");
  return failures ? 1 : 0;
}
