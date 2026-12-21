// Unit tests for SebType's candidate layout, theme palettes, X11 positioning, and headless Cairo/Pango renderer.
// Apache-2.0, SebType.
#include "ui/candidate_layout.h"
#include "ui/candidate_renderer.h"
#include "ui/x11_popup.h"

#include <cairo/cairo.h>
#include <gtest/gtest.h>
#include <sebtype/keycap.h>

#include <algorithm>
#include <cmath>
#include <cstdlib>
#include <filesystem>
#include <string>
#include <vector>

namespace sebtype::daemon::ui {
namespace {

namespace fs = std::filesystem;

// Deterministic fixed-advance UTF-8 codepoint measure for pure layout geometry tests.
Box fixedMeasure(const std::string &text, float x, float y) {
  size_t cps = 0;
  for (unsigned char c : text) {
    if ((c & 0xc0u) != 0x80u) ++cps;
  }
  const float w = static_cast<float>(cps) * 14.0f;
  const float h = text.empty() ? 0.0f : 24.0f;
  return {x, y, x + w, y + h};
}

// Extracts (A, R, G, B) from CAIRO_FORMAT_ARGB32 premultiplied native-endian pixel at (x, y).
struct Pixel {
  uint8_t a = 0, r = 0, g = 0, b = 0;
};

Pixel samplePixel(const RenderedBuffer &buf, int x, int y) {
  if (x < 0 || y < 0 || x >= buf.physWidth || y >= buf.physHeight) return {};
  const uint32_t *row = reinterpret_cast<const uint32_t *>(buf.argb32.data() + static_cast<size_t>(y) * buf.stride);
  const uint32_t px = row[x];
  return {
      static_cast<uint8_t>((px >> 24) & 0xffu),
      static_cast<uint8_t>((px >> 16) & 0xffu),
      static_cast<uint8_t>((px >> 8) & 0xffu),
      static_cast<uint8_t>(px & 0xffu),
  };
}

bool nearRgb(const Pixel &p, uint32_t rgb, int tol = 10) {
  const int r = static_cast<int>((rgb >> 16) & 0xffu);
  const int g = static_cast<int>((rgb >> 8) & 0xffu);
  const int b = static_cast<int>(rgb & 0xffu);
  return p.a > 240 && std::abs(static_cast<int>(p.r) - r) <= tol && std::abs(static_cast<int>(p.g) - g) <= tol &&
         std::abs(static_cast<int>(p.b) - b) <= tol;
}

TEST(CandidateLayoutTest, ConfigParsingDefaultsAndClamping) {
  const CandidateConfig def = CandidateConfig::parse("");
  EXPECT_FALSE(def.vertical);
  EXPECT_EQ(def.fontSize, 14);
  EXPECT_TRUE(def.picnic);
  EXPECT_TRUE(def.pinyinRow);

  const CandidateConfig custom = CandidateConfig::parse(
      "[Chinese]\n"
      "Scheme=pinyin\n"
      "[Candidates]\n"
      "Vertical=1\n"
      "FontSize=18\n"
      "Picnic=0\n"
      "PinyinRow=0\n");
  EXPECT_TRUE(custom.vertical);
  EXPECT_EQ(custom.fontSize, 18);
  EXPECT_FALSE(custom.picnic);
  EXPECT_FALSE(custom.pinyinRow);

  EXPECT_EQ(CandidateConfig::parse("[Candidates]\nFontSize=2\n").fontSize, 8);
  EXPECT_EQ(CandidateConfig::parse("[Candidates]\nFontSize=200\n").fontSize, 72);
}

TEST(CandidateLayoutTest, HorizontalVerticalWrappingKeepWidthAndHitTest) {
  // Horizontal with Picnic pig + preedit + page arrows.
  CandidateLayout h;
  h.vertical = false;
  h.picnic = true;
  h.preedit = {"ni", " hao"};
  h.hasPrev = true;
  h.hasNext = true;
  h.cells = {
      {"1.", "你好", "", {}, {}, {}, {}},
      {"2.", "拟好", "", {}, {}, {}, {}},
      {"3.", "泥蒿", "", {}, {}, {}, {}},
  };
  h.run(fixedMeasure);

  EXPECT_GT(h.width, 160.0f);
  EXPECT_EQ(h.height, h.cardHeight + 2.0f);  // 2 px Picnic shadow
  EXPECT_FALSE(h.pigBox.empty());
  EXPECT_FALSE(h.prevBox.empty());
  EXPECT_FALSE(h.nextBox.empty());
  EXPECT_GT(h.cells[0].all.l, h.pigBox.r);

  // Hit-testing arrows, expand toggle, and candidate cells.
  EXPECT_FALSE(h.expandBox.empty());
  EXPECT_FLOAT_EQ(h.expandBox.r, h.width - 12.0f);
  EXPECT_LT(h.nextBox.r, h.expandBox.l);
  EXPECT_EQ(h.hit((h.expandBox.l + h.expandBox.r) / 2.0f, (h.expandBox.t + h.expandBox.b) / 2.0f),
            CandidateLayout::kExpand);
  EXPECT_EQ(h.hit((h.prevBox.l + h.prevBox.r) / 2.0f, (h.prevBox.t + h.prevBox.b) / 2.0f), CandidateLayout::kPrev);
  EXPECT_EQ(h.hit((h.nextBox.l + h.nextBox.r) / 2.0f, (h.nextBox.t + h.nextBox.b) / 2.0f), CandidateLayout::kNext);
  for (size_t i = 0; i < h.cells.size(); ++i) {
    const auto &b = h.cells[i].all;
    EXPECT_EQ(h.hit((b.l + b.r) / 2.0f, (b.t + b.b) / 2.0f), static_cast<int>(i));
  }
  EXPECT_EQ(h.hit(1.0f, 1.0f), CandidateLayout::kNone);

  // keepWidth preserves width across pages of the same word.
  CandidateLayout h2 = h;
  h2.cells = {{"1.", "你", "", {}, {}, {}, {}}};
  h2.keepWidth = h.width;
  h2.run(fixedMeasure);
  EXPECT_GE(h2.width, h.width - 1.0f);

  // Wrapping at narrow maxWidth creates multiple rows.
  CandidateLayout wrap;
  wrap.vertical = false;
  wrap.picnic = false;
  wrap.maxWidth = 180.0f;
  wrap.cells = {
      {"1.", "你好世界", "", {}, {}, {}, {}},
      {"2.", "第二候选", "", {}, {}, {}, {}},
      {"3.", "第三候选", "", {}, {}, {}, {}},
  };
  wrap.run(fixedMeasure);
  EXPECT_GT(wrap.cells[2].all.t, wrap.cells[0].all.t);
  EXPECT_TRUE(wrap.pigBox.empty());

  // Vertical layout aligns comments in a dedicated right column.
  CandidateLayout v;
  v.vertical = true;
  v.picnic = true;
  v.preedit = {"ni hao"};
  v.cells = {
      {"1.", "你好", "nǐ hǎo", {}, {}, {}, {}},
      {"2.", "你好啊", "greeting", {}, {}, {}, {}},
  };
  v.run(fixedMeasure);
  EXPECT_GT(v.cells[1].all.t, v.cells[0].all.b);
  EXPECT_FLOAT_EQ(v.cells[0].commentBox.l, v.cells[1].commentBox.l);
  EXPECT_FALSE(v.pigBox.empty());

  // Language pill (empty cells) MUST omit pig and expand toggle.
  CandidateLayout pill;
  pill.picnic = true;
  pill.preedit = {"中文"};
  pill.run(fixedMeasure);
  EXPECT_TRUE(pill.pigBox.empty());
  EXPECT_TRUE(pill.expandBox.empty());
  EXPECT_EQ(pill.height, pill.cardHeight + 2.0f);
}

TEST(CandidateLayoutTest, ExpandedMultiRowLayoutGeometryHitTestAndPicnicPig) {
  const std::vector<std::string> sampleWords = {
      "是",   "时",   "事",   "十",   "市",   "世",   "使",   "实",   "式",   "视",   "示",   "室",
      "试",   "师",   "势",   "适",   "士",   "石",   "食",   "识",   "始",   "史",   "失",   "诗",
      "施",   "湿",   "狮",   "饰",   "释",   "誓",   "逝",   "嗜",   "氏",   "驶",   "侍",   "仕",
  };

  for (bool picnic : {true, false}) {
    CandidateLayout col;
    col.vertical = false;
    col.picnic = picnic;
    col.preedit = {"shi"};
    col.hasNext = true;
    for (int i = 0; i < 6; ++i) {
      col.cells.push_back({std::to_string(i + 1) + ".", sampleWords[i], "", {}, {}, {}, {}});
    }
    col.run(fixedMeasure);
    ASSERT_FALSE(col.expandBox.empty());
    EXPECT_TRUE(col.dividerBox.empty());

    CandidateLayout exp;
    exp.vertical = false;
    exp.picnic = picnic;
    exp.expanded = true;
    exp.maxRows = kExpandedRows;
    exp.cursor = 0;
    exp.preedit = {"shi"};
    exp.keepWidth = col.width;
    for (const auto &w : sampleWords) {
      exp.cells.push_back({"", w, "", {}, {}, {}, {}});
    }
    exp.run(fixedMeasure);

    // Exact same width as collapsed, taller height, 5 packed rows, expand chevron anchored identically.
    EXPECT_FLOAT_EQ(exp.width, col.width);
    EXPECT_GT(exp.height, col.height);
    EXPECT_EQ(exp.rows.size(), static_cast<size_t>(kExpandedRows));
    EXPECT_EQ(exp.visibleCount, exp.cells.size());
    EXPECT_LT(exp.visibleCount, sampleWords.size());
    EXPECT_TRUE(exp.hasNext);
    EXPECT_FALSE(exp.hasPrev);
    EXPECT_FALSE(exp.dividerBox.empty());
    EXPECT_FLOAT_EQ(exp.expandBox.l, col.expandBox.l);
    EXPECT_FLOAT_EQ(exp.expandBox.t, col.expandBox.t);
    EXPECT_FLOAT_EQ(exp.expandBox.l - exp.nextBox.r, exp.nextBox.l - exp.prevBox.r);

    // Active row (row 0) has 1..N labels flush at each column left edge; inactive rows have no phantom indent.
    EXPECT_EQ(exp.activeRow, 0);
    for (int i = exp.rows[0].start; i < exp.rows[0].end; ++i) {
      const auto &cell = exp.cells[static_cast<size_t>(i)];
      EXPECT_EQ(cell.label, std::to_string((i - exp.rows[0].start) + 1) + ".");
      EXPECT_FLOAT_EQ(cell.labelBox.l, cell.all.l);
      EXPECT_GT(cell.textBox.l, cell.labelBox.r);
    }
    for (int i = exp.rows[1].start; i < static_cast<int>(exp.cells.size()); ++i) {
      const auto &cell = exp.cells[static_cast<size_t>(i)];
      EXPECT_TRUE(cell.label.empty());
      EXPECT_FLOAT_EQ(cell.textBox.l, cell.all.l);
    }
    // Columns align vertically across all rows.
    const int row0Cols = exp.rows[0].end - exp.rows[0].start;
    for (size_t r = 1; r < exp.rows.size(); ++r) {
      ASSERT_EQ(exp.rows[r].end - exp.rows[r].start, row0Cols);
      for (int c = 0; c < row0Cols; ++c) {
        EXPECT_FLOAT_EQ(exp.cells[static_cast<size_t>(exp.rows[r].start + c)].all.l,
                        exp.cells[static_cast<size_t>(exp.rows[0].start + c)].all.l);
        EXPECT_FLOAT_EQ(exp.cells[static_cast<size_t>(exp.rows[r].start + c)].all.r,
                        exp.cells[static_cast<size_t>(exp.rows[0].start + c)].all.r);
      }
    }

    // Moving active row updates labels cleanly without shifting any cell bounds or row breaks, and removes
    // the digit slot from row 0 so inactive rows never keep a phantom indent.
    const Box row0Cell0 = exp.cells[0].all;
    const Box row1Cell0 = exp.cells[static_cast<size_t>(exp.rows[1].start)].all;
    exp.updateActiveRow(exp.rows[1].start, fixedMeasure);
    EXPECT_EQ(exp.activeRow, 1);
    EXPECT_TRUE(exp.cells[0].label.empty());
    EXPECT_FLOAT_EQ(exp.cells[0].textBox.l, exp.cells[0].all.l);
    EXPECT_EQ(exp.cells[static_cast<size_t>(exp.rows[1].start)].label, "1.");
    EXPECT_FLOAT_EQ(exp.cells[static_cast<size_t>(exp.rows[1].start)].labelBox.l, row1Cell0.l);
    EXPECT_GT(exp.cells[static_cast<size_t>(exp.rows[1].start)].textBox.l,
              exp.cells[static_cast<size_t>(exp.rows[1].start)].labelBox.r);
    EXPECT_FLOAT_EQ(exp.cells[0].all.l, row0Cell0.l);
    EXPECT_FLOAT_EQ(exp.cells[0].all.r, row0Cell0.r);
    EXPECT_FLOAT_EQ(exp.cells[static_cast<size_t>(exp.rows[1].start)].all.l, row1Cell0.l);
    EXPECT_FLOAT_EQ(exp.cells[static_cast<size_t>(exp.rows[1].start)].all.r, row1Cell0.r);

    // Mixed 2-char + 1-char + multi-column phrase aligns onto shared columns across rows.
    CandidateLayout mixed;
    mixed.vertical = false;
    mixed.picnic = picnic;
    mixed.expanded = true;
    mixed.maxRows = kExpandedRows;
    mixed.cursor = 0;
    mixed.preedit = {"ce shi"};
    mixed.keepWidth = col.width + 120.0f;
    mixed.cells = {
        {"", "测试", "", {}, {}, {}, {}}, {"", "测时", "", {}, {}, {}, {}}, {"", "策试", "", {}, {}, {}, {}},
        {"", "册谥", "", {}, {}, {}, {}}, {"", "测", "", {}, {}, {}, {}},   {"", "策", "", {}, {}, {}, {}},
        {"", "侧", "", {}, {}, {}, {}},   {"", "册", "", {}, {}, {}, {}},   {"", "厕", "", {}, {}, {}, {}},
        {"", "笧", "", {}, {}, {}, {}},   {"", "恻", "", {}, {}, {}, {}},   {"", "测试项目说明", "", {}, {}, {}, {}},
    };
    mixed.run(fixedMeasure);
    ASSERT_GE(mixed.rows.size(), 2u);
    EXPECT_FLOAT_EQ(mixed.cells[static_cast<size_t>(mixed.rows[1].start)].all.l, mixed.cells[0].all.l);
    EXPECT_FLOAT_EQ(mixed.cells[static_cast<size_t>(mixed.rows[1].start)].textBox.l, mixed.cells[0].all.l);
    EXPECT_GT(mixed.cells.back().all.width(), mixed.cells[0].all.width() + 1.0f);

    // Hit-testing expand toggle, next arrow, and cells across rows.
    EXPECT_EQ(exp.hit((exp.expandBox.l + exp.expandBox.r) * 0.5f, (exp.expandBox.t + exp.expandBox.b) * 0.5f),
              CandidateLayout::kExpand);
    EXPECT_EQ(exp.hit((exp.nextBox.l + exp.nextBox.r) * 0.5f, (exp.nextBox.t + exp.nextBox.b) * 0.5f),
              CandidateLayout::kNext);
    EXPECT_EQ(exp.hit((exp.prevBox.l + exp.prevBox.r) * 0.5f, (exp.prevBox.t + exp.prevBox.b) * 0.5f),
              CandidateLayout::kNone);
    for (size_t r = 0; r < exp.rows.size(); ++r) {
      const int idx = exp.rows[r].start;
      const Box &b = exp.cells[static_cast<size_t>(idx)].all;
      EXPECT_EQ(exp.hit((b.l + b.r) * 0.5f, (b.t + b.b) * 0.5f), idx);
    }

    // Picnic pig keeps compact fixed height and never overlaps divider or candidates.
    if (picnic) {
      EXPECT_FALSE(exp.pigBox.empty());
      EXPECT_FLOAT_EQ(exp.pigBox.height(), col.pigBox.height());
      EXPECT_LT(exp.pigBox.r, exp.cells[0].all.l);
      EXPECT_LT(exp.pigBox.r, exp.dividerBox.l);
    } else {
      EXPECT_TRUE(exp.pigBox.empty());
    }

    // Oversized candidate in expanded mode keeps width strictly locked to collapsed width and sets
    // ellipsizeText / ellipsizeComment independently.
    CandidateLayout oversized;
    oversized.vertical = false;
    oversized.picnic = picnic;
    oversized.expanded = true;
    oversized.maxRows = kExpandedRows;
    oversized.cursor = 0;
    oversized.preedit = {"shi"};
    oversized.keepWidth = col.width;
    oversized.cells = {
        {"", "是", "", {}, {}, {}, {}, false, false},
        {"", "一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十", "", {}, {}, {}, {}, false, false},
        {"", "时", "这是一个非常非常非常非常非常非常非常非常长的注释说明", {}, {}, {}, {}, false, false},
    };
    oversized.run(fixedMeasure);
    EXPECT_FLOAT_EQ(oversized.width, col.width);
    ASSERT_EQ(oversized.cells.size(), 3u);
    EXPECT_TRUE(oversized.cells[1].ellipsizeText);
    EXPECT_FALSE(oversized.cells[1].ellipsizeComment);
    EXPECT_LE(oversized.cells[1].all.r, oversized.width - 12.0f + 0.01f);
    EXPECT_LE(oversized.cells[1].textBox.r, oversized.width - 12.0f + 0.01f);
    EXPECT_FALSE(oversized.cells[2].ellipsizeText);
    EXPECT_TRUE(oversized.cells[2].ellipsizeComment);
    EXPECT_LE(oversized.cells[2].commentBox.r, oversized.width - 12.0f + 0.01f);
  }
}

TEST(CandidateLayoutTest, PageWordKeyAndPalettes) {
  EXPECT_EQ(pageWord({"ni", " hao"}, 0, /*pinyin=*/true), pageWord({"ni hao"}, 0, /*pinyin=*/true));
  EXPECT_EQ(pageWord({"日本", "語"}, 0, /*pinyin=*/false), pageWord({"にほん", "語"}, 0, /*pinyin=*/false));
  EXPECT_NE(pageWord({"日本", "語"}, 0, /*pinyin=*/false), pageWord({"日本", "語"}, 1, /*pinyin=*/false));

  const Palette pic = picnicPalette();
  EXPECT_EQ(pic.text, 0x4a2f22u);
  EXPECT_EQ(pic.back, 0xfff7e8u);
  EXPECT_EQ(pic.border, 0x5b331cu);
  EXPECT_EQ(pic.shadow, 0xe7c9a4u);
  EXPECT_TRUE(pic.hasShadow);
  EXPECT_EQ(pic.hiliteBack, 0xfde0e6u);
  EXPECT_EQ(pic.candHiliteBack, 0xc2506au);
  EXPECT_EQ(pic.candHiliteText, 0xffffffu);

  const KdeColors light = parseKdeGlobals(
      "[Colors:Window]\n"
      "BackgroundNormal=239,240,241\n"
      "ForegroundNormal=35,38,41\n"
      "[Colors:Selection]\n"
      "BackgroundNormal=61,174,233\n"
      "ForegroundNormal=252,252,252\n");
  EXPECT_FALSE(light.dark);
  EXPECT_EQ(light.windowBack, 0xeff0f1u);
  EXPECT_EQ(light.selectionBack, 0x3daee9u);
  const Palette lightPal = kdeSystemPalette(light);
  EXPECT_FALSE(lightPal.hasShadow);
  EXPECT_GE(contrast(lightPal.candHiliteText, lightPal.candHiliteBack), 4.5);

  const KdeColors dark = parseKdeGlobals(
      "[Colors:Window]\n"
      "BackgroundNormal=42,46,50\n"
      "ForegroundNormal=252,252,252\n"
      "[Colors:Selection]\n"
      "BackgroundNormal=61,174,233\n");
  EXPECT_TRUE(dark.dark);
  const Palette darkPal = kdeSystemPalette(dark);
  EXPECT_EQ(darkPal.back, 0x2a2e32u);
  EXPECT_EQ(darkPal.text, 0xfcfcfcu);
}

TEST(CandidateLayoutTest, X11DpiParsingAndMonitorClamping) {
  EXPECT_FLOAT_EQ(parseXftDpi(""), 96.0f);
  EXPECT_FLOAT_EQ(parseXftDpi("Xcursor.size: 24\nXft.dpi:\t144\nXft.antialias: 1\n"), 144.0f);
  EXPECT_FLOAT_EQ(parseXftDpi("Xft.dpi: 192.0"), 192.0f);
  EXPECT_FLOAT_EQ(parseXftDpi("Xft.dpi: 9999"), 96.0f);

  const std::vector<MonitorRect> mons = {{0, 0, 1920, 1080}, {1920, 0, 3840, 1080}};
  // Normal placement below caret on first monitor.
  EXPECT_EQ(placePopupRect({100, 200, 2, 24, true}, 300, 90, mons, 3840, 1080), (std::pair<int32_t, int32_t>{100, 228}));
  // Near bottom of monitor: flips above caret.
  EXPECT_EQ(placePopupRect({100, 1020, 2, 24, true}, 300, 90, mons, 3840, 1080), (std::pair<int32_t, int32_t>{100, 926}));
  // Near right edge of second monitor: clamps within second monitor.
  EXPECT_EQ(placePopupRect({3700, 300, 2, 24, true}, 300, 90, mons, 3840, 1080), (std::pair<int32_t, int32_t>{3540, 328}));

  // Monitor logical width respects selected monitor and HiDPI scale.
  const std::vector<MonitorRect> mixedMons = {{0, 0, 1920, 1080}, {1920, 0, 3200, 1080}};
  EXPECT_FLOAT_EQ(monitorLogicalWidthForCaret({100, 100, 2, 20, true}, mixedMons, 3200, 1.5f), 1920.0f / 1.5f - 24.0f);
  EXPECT_FLOAT_EQ(monitorLogicalWidthForCaret({2100, 100, 2, 20, true}, mixedMons, 3200, 2.0f), 1280.0f / 2.0f - 24.0f);
}

TEST(CandidateLayoutTest, HeadlessCairoRenderAndOptionalPreviewExport) {
  CandidateRenderer renderer;
  ASSERT_TRUE(renderer.loadPigPng(SEBTYPE_PIG_PNG));

  RenderState zhState;
  zhState.lang = Lang::Chinese;
  zhState.uiLang = Lang::Chinese;
  zhState.preeditInPanel = true;
  zhState.preedit.segments = {{"ni", false, true}, {" hao", false, false}};
  zhState.page.items = {
      {"你好", "", false, false, false},
      {"拟好", "", false, false, false},
      {"泥蒿", "", false, false, false},
      {"你好啊", "", false, false, false},
      {"你好吗", "", false, false, false},
      {"倪浩", "", false, false, false},
  };
  zhState.page.labels = {"1 ", "2 ", "3 ", "4 ", "5 ", "6 "};
  zhState.page.cursor = 0;
  zhState.page.hasPrev = false;
  zhState.page.hasNext = true;

  // 1. Picnic horizontal 1x & 2x
  CandidateConfig cfg;
  cfg.picnic = true;
  cfg.vertical = false;
  cfg.fontSize = 14;
  renderer.setConfig(cfg);

  const RenderedBuffer picnicH1 = renderer.renderCandidates(zhState, 1.0f);
  ASSERT_FALSE(picnicH1.empty());
  EXPECT_FALSE(renderer.lastLayout().pigBox.empty());
  // Top-center border pixel (x = mid, y = 1) must be Picnic brown #5b331c.
  EXPECT_TRUE(nearRgb(samplePixel(picnicH1, picnicH1.physWidth / 2, 1), 0x5b331cu));

  const RenderedBuffer picnicH2 = renderer.renderCandidates(zhState, 2.0f);
  ASSERT_FALSE(picnicH2.empty());
  EXPECT_EQ(picnicH2.physWidth, picnicH1.logicalWidth * 2);
  EXPECT_EQ(picnicH2.physHeight, picnicH1.logicalHeight * 2);

  // 2. Picnic vertical 1x
  cfg.vertical = true;
  renderer.setConfig(cfg);
  RenderState zhVertState = zhState;
  zhVertState.page.items[0].comment = "nǐ hǎo";
  zhVertState.page.items[1].comment = "nǐ hǎo";
  const RenderedBuffer picnicV1 = renderer.renderCandidates(zhVertState, 1.0f);
  ASSERT_FALSE(picnicV1.empty());
  EXPECT_GT(picnicV1.logicalHeight, picnicH1.logicalHeight);
  EXPECT_TRUE(nearRgb(samplePixel(picnicV1, picnicV1.physWidth / 2, 1), 0x5b331cu));

  // 3. System Light & Dark 1x
  cfg.picnic = false;
  cfg.vertical = false;
  renderer.setConfig(cfg);
  renderer.setKdeColors(breezeLightColors());
  const RenderedBuffer sysLight = renderer.renderCandidates(zhState, 1.0f);
  ASSERT_FALSE(sysLight.empty());
  EXPECT_TRUE(renderer.lastLayout().pigBox.empty());

  renderer.setKdeColors(breezeDarkColors());
  const RenderedBuffer sysDark = renderer.renderCandidates(zhState, 1.0f);
  ASSERT_FALSE(sysDark.empty());
  // Dark card background interior pixel should be dark (#2a2e32).
  EXPECT_TRUE(nearRgb(samplePixel(sysDark, sysDark.physWidth / 2, 4), 0x2a2e32u, 15));

  // 4. Picnic language pills (EN / 中 / あ / ア / zh-wait) — verify exact keycap::base border colors!
  cfg.picnic = true;
  renderer.setConfig(cfg);
  struct PillCase {
    std::string text;
    std::string icon;
    Lang lang;
  };
  const std::vector<PillCase> pillCases = {
      {"EN", "en", Lang::English},
      {"中", "zh", Lang::Chinese},
      {"あ", "hira", Lang::Japanese},
      {"ア", "kata", Lang::Japanese},
      {"中文…", "zh-wait", Lang::Chinese},
  };
  std::vector<RenderedBuffer> pillBufs;
  for (const auto &pc : pillCases) {
    const RenderedBuffer pb = renderer.renderPill({pc.text, pc.icon, pc.lang, pc.lang}, 1.0f);
    ASSERT_FALSE(pb.empty());
    EXPECT_TRUE(renderer.lastLayout().pigBox.empty());
    EXPECT_TRUE(nearRgb(samplePixel(pb, pb.physWidth / 2, 1), keycap::base(pc.icon)))
        << "pill border color mismatch for icon " << pc.icon;
    pillBufs.push_back(pb);
  }

  // Verify PNG writing works to a temp path.
  const fs::path smokePng = fs::temp_directory_path() / ("sebtype-render-smoke-" + std::to_string(::getpid()) + ".png");
  EXPECT_TRUE(picnicH1.savePng(smokePng.string()));
  EXPECT_GT(fs::file_size(smokePng), 500u);
  std::error_code ec;
  fs::remove(smokePng, ec);

  // If SEBTYPE_PREVIEW_OUT_DIR is set, export all visual preview PNGs for review!
  if (const char *previewDirEnv = std::getenv("SEBTYPE_PREVIEW_OUT_DIR"); previewDirEnv && *previewDirEnv) {
    const fs::path outDir(previewDirEnv);
    fs::create_directories(outDir, ec);
    EXPECT_TRUE(picnicH1.savePng((outDir / "picnic-horizontal-1x.png").string()));
    EXPECT_TRUE(picnicH2.savePng((outDir / "picnic-horizontal-2x.png").string()));
    EXPECT_TRUE(picnicV1.savePng((outDir / "picnic-vertical-1x.png").string()));
    EXPECT_TRUE(sysLight.savePng((outDir / "system-light-1x.png").string()));
    EXPECT_TRUE(sysDark.savePng((outDir / "system-dark-1x.png").string()));

    // Composite EN / 中 / あ / ア pills side-by-side onto a clean transparent canvas for pills-1x.png.
    constexpr int kPad = 16;
    constexpr int kGap = 16;
    int totalW = kPad;
    int maxH = 0;
    for (size_t i = 0; i < 4; ++i) {
      totalW += pillBufs[i].physWidth + (i < 3 ? kGap : kPad);
      maxH = std::max(maxH, pillBufs[i].physHeight);
    }
    const int totalH = maxH + 2 * kPad;
    cairo_surface_t *comp = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, totalW, totalH);
    cairo_t *cr = cairo_create(comp);
    cairo_set_operator(cr, CAIRO_OPERATOR_CLEAR);
    cairo_paint(cr);
    cairo_set_operator(cr, CAIRO_OPERATOR_OVER);
    int x = kPad;
    for (size_t i = 0; i < 4; ++i) {
      auto copy = pillBufs[i].argb32;
      cairo_surface_t *src = cairo_image_surface_create_for_data(
          copy.data(), CAIRO_FORMAT_ARGB32, pillBufs[i].physWidth, pillBufs[i].physHeight, pillBufs[i].stride);
      const int y = kPad + (maxH - pillBufs[i].physHeight) / 2;
      cairo_set_source_surface(cr, src, x, y);
      cairo_paint(cr);
      cairo_surface_destroy(src);
      x += pillBufs[i].physWidth + kGap;
    }
    cairo_destroy(cr);
    EXPECT_EQ(cairo_surface_write_to_png(comp, (outDir / "pills-1x.png").string().c_str()), CAIRO_STATUS_SUCCESS);
    cairo_surface_destroy(comp);
  }

  // Optional visual previews for #849 (collapsed vs expanded in Picnic & System themes).
  if (const char *preview849 = std::getenv("SEBTYPE_PREVIEW_849_DIR"); preview849 && *preview849) {
    const fs::path outDir(preview849);
    fs::create_directories(outDir, ec);

    const std::vector<std::string> shiCands = {
        "是",   "时",   "事",   "十",   "市",   "世",   "使",   "实",   "式",   "视",   "示",   "室",
        "试",   "师",   "势",   "适",   "士",   "石",   "食",   "识",   "始",   "史",   "失",   "诗",
        "施",   "湿",   "狮",   "饰",   "释",   "誓",   "逝",   "嗜",   "氏",   "驶",   "侍",   "仕",
        "柿",   "拭",   "誓言", "时间", "世界", "事情",
    };

    auto makeCollapsed = [&](const std::string &preedit, const std::vector<std::string> &items) {
      RenderState st;
      st.lang = Lang::Chinese;
      st.uiLang = Lang::Chinese;
      st.preeditInPanel = true;
      st.preedit.segments = {{preedit, false, true}};
      for (size_t i = 0; i < 6 && i < items.size(); ++i) {
        st.page.items.push_back({items[i], "", false, false, false});
        st.page.labels.push_back(std::to_string(i + 1) + " ");
      }
      st.page.cursor = 0;
      st.page.hasPrev = false;
      st.page.hasNext = items.size() > 6;
      return st;
    };

    auto makeExpanded = [&](const std::string &preedit, const std::vector<std::string> &items, float keepW,
                            int cursorIdx) {
      RenderState st;
      st.lang = Lang::Chinese;
      st.uiLang = Lang::Chinese;
      st.preeditInPanel = true;
      st.preedit.segments = {{preedit, false, true}};
      for (const auto &w : items) {
        st.page.items.push_back({w, "", false, false, false});
      }
      st.page.cursor = cursorIdx;
      st.page.hasPrev = false;
      st.page.hasNext = false;
      st.expanded = true;
      st.maxRows = kExpandedRows;
      st.keepWidth = keepW;
      return st;
    };

    // Picnic collapsed & expanded (2x HiDPI for crisp inspection)
    cfg.picnic = true;
    cfg.vertical = false;
    cfg.fontSize = 14;
    renderer.setConfig(cfg);
    const RenderedBuffer picCol = renderer.renderCandidates(makeCollapsed("shi", shiCands), 2.0f);
    const float picW = renderer.lastLayout().width;
    const RenderedBuffer picExp = renderer.renderCandidates(makeExpanded("shi", shiCands, picW, 7), 2.0f);
    EXPECT_FLOAT_EQ(renderer.lastLayout().width, picW);
    EXPECT_TRUE(picCol.savePng((outDir / "picnic-collapsed.png").string()));
    EXPECT_TRUE(picExp.savePng((outDir / "picnic-expanded.png").string()));

    // System (Breeze Light) collapsed & expanded
    cfg.picnic = false;
    renderer.setConfig(cfg);
    renderer.setKdeColors(breezeLightColors());
    const RenderedBuffer sysCol = renderer.renderCandidates(makeCollapsed("shi", shiCands), 2.0f);
    const float sysW = renderer.lastLayout().width;
    const RenderedBuffer sysExp = renderer.renderCandidates(makeExpanded("shi", shiCands, sysW, 7), 2.0f);
    EXPECT_FLOAT_EQ(renderer.lastLayout().width, sysW);
    EXPECT_TRUE(sysCol.savePng((outDir / "system-collapsed.png").string()));
    EXPECT_TRUE(sysExp.savePng((outDir / "system-expanded.png").string()));

    // System (Breeze Dark) expanded
    renderer.setKdeColors(breezeDarkColors());
    const RenderedBuffer sysDarkExp = renderer.renderCandidates(makeExpanded("shi", shiCands, sysW, 7), 2.0f);
    EXPECT_FLOAT_EQ(renderer.lastLayout().width, sysW);
    EXPECT_TRUE(sysDarkExp.savePng((outDir / "system-dark-expanded.png").string()));

    // Picnic short last page (hasPrev=true, hasNext=false, 10 remaining items across 2 rows)
    cfg.picnic = true;
    renderer.setConfig(cfg);
    const std::vector<std::string> lastPageCands = {"柿", "拭", "誓言", "时间", "世界", "事情", "使用", "实现", "实际", "市场"};
    RenderState shortLast = makeExpanded("shi", lastPageCands, picW, 2);
    shortLast.page.hasPrev = true;
    shortLast.page.hasNext = false;
    const RenderedBuffer picShortLast = renderer.renderCandidates(shortLast, 2.0f);
    EXPECT_FLOAT_EQ(renderer.lastLayout().width, picW);
    EXPECT_TRUE(picShortLast.savePng((outDir / "picnic-short-last-page.png").string()));
  }

  // Optional visual previews for #864 (cross-language aligned expanded grids + active-row switching).
  if (const char *preview864 = std::getenv("SEBTYPE_PREVIEW_864_DIR"); preview864 && *preview864) {
    const fs::path outDir(preview864);
    fs::create_directories(outDir, ec);

    struct Panel {
      std::string title;
      RenderedBuffer buf;
    };
    auto saveSheet = [&](const fs::path &path, const std::vector<Panel> &panels, int colsPerRow) {
      constexpr int kPad = 24;
      constexpr int kGapX = 28;
      constexpr int kGapY = 28;
      constexpr int kLabelH = 28;
      const int numRows = (static_cast<int>(panels.size()) + colsPerRow - 1) / colsPerRow;
      std::vector<int> rowH(static_cast<size_t>(numRows), 0);
      std::vector<int> colW(static_cast<size_t>(colsPerRow), 0);
      for (size_t i = 0; i < panels.size(); ++i) {
        const int r = static_cast<int>(i) / colsPerRow;
        const int c = static_cast<int>(i) % colsPerRow;
        rowH[static_cast<size_t>(r)] = std::max(rowH[static_cast<size_t>(r)], panels[i].buf.physHeight + kLabelH);
        colW[static_cast<size_t>(c)] = std::max(colW[static_cast<size_t>(c)], panels[i].buf.physWidth);
      }
      int totalW = 2 * kPad + (colsPerRow - 1) * kGapX;
      for (int w : colW) totalW += w;
      int totalH = 2 * kPad + (numRows - 1) * kGapY;
      for (int h : rowH) totalH += h;

      cairo_surface_t *surf = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, totalW, totalH);
      cairo_t *cr = cairo_create(surf);
      cairo_set_source_rgb(cr, 0.94, 0.93, 0.91);
      cairo_paint(cr);

      int y = kPad;
      for (int r = 0; r < numRows; ++r) {
        int x = kPad;
        for (int c = 0; c < colsPerRow; ++c) {
          const size_t idx = static_cast<size_t>(r * colsPerRow + c);
          if (idx >= panels.size()) break;
          const auto &p = panels[idx];
          cairo_set_source_rgb(cr, 0.22, 0.18, 0.16);
          cairo_select_font_face(cr, "Noto Sans", CAIRO_FONT_SLANT_NORMAL, CAIRO_FONT_WEIGHT_BOLD);
          cairo_set_font_size(cr, 18.0);
          cairo_move_to(cr, x, y + 18);
          cairo_show_text(cr, p.title.c_str());

          auto copy = p.buf.argb32;
          cairo_surface_t *src = cairo_image_surface_create_for_data(
              copy.data(), CAIRO_FORMAT_ARGB32, p.buf.physWidth, p.buf.physHeight, p.buf.stride);
          cairo_set_source_surface(cr, src, x, y + kLabelH);
          cairo_paint(cr);
          cairo_surface_destroy(src);
          x += colW[static_cast<size_t>(c)] + kGapX;
        }
        y += rowH[static_cast<size_t>(r)] + kGapY;
      }
      cairo_destroy(cr);
      EXPECT_EQ(cairo_surface_write_to_png(surf, path.string().c_str()), CAIRO_STATUS_SUCCESS);
      cairo_surface_destroy(surf);
    };

    auto makeCollapsedState = [&](Lang lang, const std::string &preedit, const std::vector<Candidate> &items) {
      RenderState st;
      st.lang = lang;
      st.uiLang = lang;
      st.preeditInPanel = true;
      st.preedit.segments = {{preedit, false, true}};
      for (size_t i = 0; i < 6 && i < items.size(); ++i) {
        st.page.items.push_back(items[i]);
        st.page.labels.push_back(std::to_string(i + 1) + " ");
      }
      st.page.cursor = 0;
      st.page.hasPrev = false;
      st.page.hasNext = items.size() > 6;
      return st;
    };

    auto makeExpandedState = [&](Lang lang, const std::string &preedit, const std::vector<Candidate> &items,
                                 float keepW, int cursorIdx) {
      RenderState st;
      st.lang = lang;
      st.uiLang = lang;
      st.preeditInPanel = true;
      st.preedit.segments = {{preedit, false, true}};
      st.page.items = items;
      st.page.cursor = cursorIdx;
      st.page.hasPrev = false;
      st.page.hasNext = false;
      st.expanded = true;
      st.maxRows = kExpandedRows;
      st.keepWidth = keepW;
      return st;
    };

    // 1. expanded_zh_mixed.png: Chinese `ce shi` mixed 2-char phrases + 1-char candidates, active row 0 vs active row 1.
    const std::vector<Candidate> zhCands = {
        {"测试", "", false, false, false},   {"测时", "", false, false, false},   {"策试", "", false, false, false},
        {"册谥", "", false, false, false},   {"测设", "", false, false, false},   {"测示", "", false, false, false},
        {"侧视", "", false, false, false},   {"测", "", false, false, false},     {"策", "", false, false, false},
        {"侧", "", false, false, false},     {"册", "", false, false, false},     {"厕", "", false, false, false},
        {"笧", "", false, false, false},     {"恻", "", false, false, false},     {"测试环境", "", false, false, false},
        {"测验", "", false, false, false},   {"策划", "", false, false, false},   {"侧面", "", false, false, false},
        {"册子", "", false, false, false},   {"厕所", "", false, false, false},   {"恻隐", "", false, false, false},
        {"测算", "", false, false, false},   {"测绘", "", false, false, false},   {"测量", "", false, false, false},
        {"策略", "", false, false, false},   {"侧重", "", false, false, false},   {"测试人员", "", false, false, false},
        {"测控", "", false, false, false},   {"测序", "", false, false, false},   {"测温", "", false, false, false},
    };
    cfg.vertical = false;
    cfg.fontSize = 14;
    cfg.picnic = true;
    renderer.setConfig(cfg);
    renderer.renderCandidates(makeCollapsedState(Lang::Chinese, "ce shi", zhCands), 2.0f);
    const float zhPicW = renderer.lastLayout().width;
    const RenderedBuffer zhPicR0 = renderer.renderCandidates(makeExpandedState(Lang::Chinese, "ce shi", zhCands, zhPicW, 0), 2.0f);
    const int zhRow1Start = renderer.lastLayout().rows.size() > 1 ? renderer.lastLayout().rows[1].start : 0;
    const RenderedBuffer zhPicR1 =
        renderer.renderCandidates(makeExpandedState(Lang::Chinese, "ce shi", zhCands, zhPicW, zhRow1Start + 1), 2.0f);

    cfg.picnic = false;
    renderer.setConfig(cfg);
    renderer.setKdeColors(breezeLightColors());
    renderer.renderCandidates(makeCollapsedState(Lang::Chinese, "ce shi", zhCands), 2.0f);
    const float zhSysW = renderer.lastLayout().width;
    const RenderedBuffer zhSysR0 = renderer.renderCandidates(makeExpandedState(Lang::Chinese, "ce shi", zhCands, zhSysW, 0), 2.0f);
    renderer.setKdeColors(breezeDarkColors());
    const RenderedBuffer zhDarkR1 =
        renderer.renderCandidates(makeExpandedState(Lang::Chinese, "ce shi", zhCands, zhSysW, zhRow1Start + 1), 2.0f);

    saveSheet(outDir / "expanded_zh_mixed.png",
              {{"Picnic — Active Row 0 (col 0 highlighted)", zhPicR0},
               {"Picnic — Active Row 1 (col 1 highlighted)", zhPicR1},
               {"System Light — Active Row 0", zhSysR0},
               {"System Dark — Active Row 1", zhDarkR1}},
              2);

    // 2. expanded_ja_and_comments.png: Japanese mixed short kana/kanji + long conversion + annotations/comments.
    const std::vector<Candidate> jaCands = {
        {"今日は", "", false, false, false},
        {"こんにちは", "", false, false, false},
        {"今日歯", "", false, false, false},
        {"きょうは", "", false, false, false},
        {"教派", "", false, false, false},
        {"今日", "きょう", false, false, false},
        {"今日はいい天気ですね", "", false, false, false},
        {"今", "", false, false, false},
        {"テスト", "[カタカナ]", false, false, false},
        {"おはようございます", "", false, false, false},
        {"東京", "とうきょう", false, false, false},
        {"京都", "", false, false, false},
        {"日本語入力", "IME", false, false, false},
        {"変換", "", false, false, false},
        {"候補", "", false, false, false},
        {"文字", "", false, false, false},
        {"非常に長い日本語の変換候補テキストの省略表示テスト確認用サンプル文字列（さらに長い文章で省略を確認）", "", false, false, false},
        {"注釈", "非常に長いコメントの省略テスト確認用テキスト説明文サンプル（全幅を超えて省略）", false, false, false},
    };
    cfg.picnic = true;
    renderer.setConfig(cfg);
    renderer.renderCandidates(makeCollapsedState(Lang::Japanese, "きょうは", jaCands), 2.0f);
    const float jaPicW = renderer.lastLayout().width;
    const RenderedBuffer jaPicR0 = renderer.renderCandidates(makeExpandedState(Lang::Japanese, "きょうは", jaCands, jaPicW, 0), 2.0f);
    const int jaRow2Start = renderer.lastLayout().rows.size() > 2 ? renderer.lastLayout().rows[2].start : 0;
    const RenderedBuffer jaPicR2 =
        renderer.renderCandidates(makeExpandedState(Lang::Japanese, "きょうは", jaCands, jaPicW, jaRow2Start), 2.0f);

    cfg.picnic = false;
    renderer.setConfig(cfg);
    renderer.setKdeColors(breezeLightColors());
    renderer.renderCandidates(makeCollapsedState(Lang::Japanese, "きょうは", jaCands), 2.0f);
    const float jaSysW = renderer.lastLayout().width;
    const RenderedBuffer jaSysR0 = renderer.renderCandidates(makeExpandedState(Lang::Japanese, "きょうは", jaCands, jaSysW, 0), 2.0f);
    renderer.setKdeColors(breezeDarkColors());
    const RenderedBuffer jaDarkR2 =
        renderer.renderCandidates(makeExpandedState(Lang::Japanese, "きょうは", jaCands, jaSysW, jaRow2Start), 2.0f);

    saveSheet(outDir / "expanded_ja_and_comments.png",
              {{"Picnic — Japanese Active Row 0", jaPicR0},
               {"Picnic — Japanese Active Row 2 (Comments & Long)", jaPicR2},
               {"System Light — Japanese Active Row 0", jaSysR0},
               {"System Dark — Japanese Active Row 2", jaDarkR2}},
              2);

    // 3. expanded_en_extreme.png: English mixed short words + multi-column long words + full-row ellipsis.
    const std::vector<Candidate> enCands = {
        {"test", "", false, false, false},
        {"testing", "", false, false, false},
        {"tests", "", false, false, false},
        {"tested", "", false, false, false},
        {"tester", "", false, false, false},
        {"the", "", false, false, false},
        {"internationalization", "", false, false, false},
        {"an", "", false, false, false},
        {"extraordinary", "", false, false, false},
        {"word", "", false, false, false},
        {"supercalifragilisticexpialidocious", "", false, false, false},
        {"pneumonoultramicroscopicsilicovolcanoconiosis-extraordinary-overflow", "", false, false, false},
        {"short", "", false, false, false},
        {"grid", "", false, false, false},
        {"clean", "", false, false, false},
        {"aligned", "", false, false, false},
    };
    cfg.picnic = true;
    renderer.setConfig(cfg);
    renderer.renderCandidates(makeCollapsedState(Lang::English, "test", enCands), 2.0f);
    const float enPicW = renderer.lastLayout().width;
    const RenderedBuffer enPicR0 = renderer.renderCandidates(makeExpandedState(Lang::English, "test", enCands, enPicW, 0), 2.0f);
    const int enRow2Start = renderer.lastLayout().rows.size() > 2 ? renderer.lastLayout().rows[2].start : 0;
    const RenderedBuffer enPicR2 =
        renderer.renderCandidates(makeExpandedState(Lang::English, "test", enCands, enPicW, enRow2Start), 2.0f);

    cfg.picnic = false;
    renderer.setConfig(cfg);
    renderer.setKdeColors(breezeLightColors());
    renderer.renderCandidates(makeCollapsedState(Lang::English, "test", enCands), 2.0f);
    const float enSysW = renderer.lastLayout().width;
    const RenderedBuffer enSysR0 = renderer.renderCandidates(makeExpandedState(Lang::English, "test", enCands, enSysW, 0), 2.0f);
    renderer.setKdeColors(breezeDarkColors());
    const RenderedBuffer enDarkR2 =
        renderer.renderCandidates(makeExpandedState(Lang::English, "test", enCands, enSysW, enRow2Start), 2.0f);

    saveSheet(outDir / "expanded_en_extreme.png",
              {{"Picnic — English Active Row 0", enPicR0},
               {"Picnic — English Active Row 2 (Long Spanning)", enPicR2},
               {"System Light — English Active Row 0", enSysR0},
               {"System Dark — English Active Row 2", enDarkR2}},
              2);
  }
}

}  // namespace
}  // namespace sebtype::daemon::ui
