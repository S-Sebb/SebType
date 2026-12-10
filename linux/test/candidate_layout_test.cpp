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

  // Hit-testing arrows and candidate cells.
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

  // Language pill (empty cells) MUST omit pig.
  CandidateLayout pill;
  pill.picnic = true;
  pill.preedit = {"中文"};
  pill.run(fixedMeasure);
  EXPECT_TRUE(pill.pigBox.empty());
  EXPECT_EQ(pill.height, pill.cardHeight + 2.0f);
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
}

}  // namespace
}  // namespace sebtype::daemon::ui
