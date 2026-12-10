// Unit tests for SebType's Apache-2.0 DBusMenu model and StatusNotifierItem ARGB pixmap loader. Apache-2.0, SebType.
#include "tray_service.h"

#include <gtest/gtest.h>
#include <png.h>
#include <sebtype/core.h>

#include <cstdio>
#include <filesystem>
#include <memory>
#include <string>
#include <vector>

namespace sebtype::daemon {
namespace {

namespace fs = std::filesystem;

class StubEngine final : public Engine {
 public:
  bool key(const Key &) override { return false; }
  std::string takeCommit() override { return {}; }
  Preedit preedit() override { return {}; }
  bool composing() override { return false; }
  void flush() override {}
  void clear() override {}
  bool latin() override { return latin_; }
  void setLatin(bool on) override { latin_ = on; }
  bool alternate() override { return alt_; }
  void setAlternate(bool on) override { alt_ = on; }

 private:
  bool latin_ = false;
  bool alt_ = false;
};

void writeTestRgbaPng(const fs::path &path, int width, int height, const std::vector<uint8_t> &rgba) {
  FILE *fp = std::fopen(path.c_str(), "wb");
  ASSERT_NE(fp, nullptr);
  png_structp png = png_create_write_struct(PNG_LIBPNG_VER_STRING, nullptr, nullptr, nullptr);
  ASSERT_NE(png, nullptr);
  png_infop info = png_create_info_struct(png);
  ASSERT_NE(info, nullptr);
  ASSERT_EQ(setjmp(png_jmpbuf(png)), 0);
  png_init_io(png, fp);
  png_set_IHDR(png, info, width, height, 8, PNG_COLOR_TYPE_RGBA, PNG_INTERLACE_NONE, PNG_COMPRESSION_TYPE_DEFAULT,
               PNG_FILTER_TYPE_DEFAULT);
  png_write_info(png, info);
  std::vector<png_bytep> rows(height);
  for (int y = 0; y < height; ++y) {
    rows[y] = const_cast<png_bytep>(rgba.data() + static_cast<size_t>(y) * width * 4);
  }
  png_write_image(png, rows.data());
  png_write_end(png, nullptr);
  png_destroy_write_struct(&png, &info);
  std::fclose(fp);
}

TEST(DbusTrayTest, MenuModelBuildsAndIncrementsRevisionOnStateChanges) {
  Core core([](Lang l) -> std::unique_ptr<Engine> {
    if (l == Lang::English) return nullptr;
    return std::make_unique<StubEngine>();
  });

  TrayMenuModel model;
  EXPECT_TRUE(model.rebuild(core.menu()));
  EXPECT_EQ(model.revision(), 1u);

  // Rebuilding with identical menu state must not bump revision.
  EXPECT_FALSE(model.rebuild(core.menu()));
  EXPECT_EQ(model.revision(), 1u);

  // Default English: English (checked), 中文, 日本語, Separator, Restart, Exit.
  const auto &enEntries = model.entries();
  ASSERT_EQ(enEntries.size(), 6u);
  EXPECT_EQ(enEntries[0].id, 1);
  EXPECT_EQ(enEntries[0].label, "English");
  EXPECT_EQ(enEntries[0].iconName, "sebtype-en");
  EXPECT_TRUE(enEntries[0].isRadio);
  EXPECT_TRUE(enEntries[0].checked);
  EXPECT_EQ(enEntries[1].label, "中文");
  EXPECT_EQ(enEntries[1].iconName, "sebtype-zh");
  EXPECT_FALSE(enEntries[1].checked);
  EXPECT_EQ(enEntries[2].label, "日本語");
  EXPECT_EQ(enEntries[2].iconName, "sebtype-hira");
  EXPECT_FALSE(enEntries[2].checked);
  EXPECT_EQ(enEntries[3].kind, TrayMenuEntry::Kind::Separator);
  EXPECT_EQ(enEntries[4].kind, TrayMenuEntry::Kind::Restart);
  EXPECT_EQ(enEntries[4].iconName, "view-refresh");
  EXPECT_EQ(enEntries[5].kind, TrayMenuEntry::Kind::Exit);
  EXPECT_EQ(enEntries[5].iconName, "application-exit");

  // Switch to Chinese: adds 简 → 繁 switch item + separator, bumps revision.
  core.selectLanguage(Lang::Chinese);
  EXPECT_TRUE(model.rebuild(core.menu()));
  EXPECT_EQ(model.revision(), 2u);
  const auto &zhEntries = model.entries();
  ASSERT_EQ(zhEntries.size(), 8u);
  EXPECT_FALSE(zhEntries[0].checked);
  EXPECT_TRUE(zhEntries[1].checked);
  EXPECT_EQ(zhEntries[3].kind, TrayMenuEntry::Kind::Separator);
  EXPECT_EQ(zhEntries[4].kind, TrayMenuEntry::Kind::CoreItem);
  EXPECT_EQ(zhEntries[4].label, "简 → 繁\tCtrl+Shift+F");
  EXPECT_EQ(zhEntries[5].kind, TrayMenuEntry::Kind::Separator);
  EXPECT_EQ(zhEntries[6].kind, TrayMenuEntry::Kind::Restart);
  EXPECT_EQ(zhEntries[7].kind, TrayMenuEntry::Kind::Exit);

  // Toggle to Traditional: label flips to 繁 → 简, bumps revision.
  core.setAlternate(true);
  EXPECT_TRUE(model.rebuild(core.menu()));
  EXPECT_EQ(model.revision(), 3u);
  EXPECT_EQ(model.findById(5)->label, "繁 → 简\tCtrl+Shift+F");

  // Switch to Japanese: shows あ → ア switch item.
  core.selectLanguage(Lang::Japanese);
  EXPECT_TRUE(model.rebuild(core.menu()));
  EXPECT_EQ(model.revision(), 4u);
  EXPECT_TRUE(model.entries()[2].checked);
  EXPECT_EQ(model.entries()[4].label, "あ → ア\tAlt+`");

  EXPECT_EQ(model.findById(0), nullptr);
  EXPECT_EQ(model.findById(99), nullptr);
  ASSERT_NE(model.findById(1), nullptr);
  EXPECT_EQ(model.findById(1)->label, "English");
}

TEST(DbusTrayTest, ScrollAccumulatorHandlesVerticalAndIgnoresHorizontal) {
  ScrollAccumulator acc;
  EXPECT_EQ(acc.add(120, "horizontal"), 0);
  EXPECT_EQ(acc.add(60, "vertical"), 0);
  EXPECT_EQ(acc.add(60, "Vertical"), 1);
  EXPECT_EQ(acc.add(-250, "VERTICAL"), -2);
  EXPECT_EQ(acc.add(-110, "vertical"), -1);
}

TEST(DbusTrayTest, LoadPngAsArgb32PreservesStraightNetworkByteOrder) {
  const fs::path tmpPng = fs::temp_directory_path() / "sebtype_dbus_tray_test_argb.png";
  // 2x1 RGBA: pixel 0 = (R=0x11, G=0x22, B=0x33, A=0x80), pixel 1 = (R=0xaa, G=0xbb, B=0xcc, A=0xff).
  const std::vector<uint8_t> rgba = {
      0x11, 0x22, 0x33, 0x80,
      0xaa, 0xbb, 0xcc, 0xff,
  };
  writeTestRgbaPng(tmpPng, 2, 1, rgba);

  const auto pm = loadPngAsArgb32(tmpPng);
  std::error_code ec;
  fs::remove(tmpPng, ec);

  ASSERT_TRUE(pm.has_value());
  EXPECT_EQ(pm->width, 2);
  EXPECT_EQ(pm->height, 1);
  ASSERT_EQ(pm->argb.size(), 8u);
  // Straight ARGB big-endian: [A, R, G, B]
  const std::vector<uint8_t> expected = {
      0x80, 0x11, 0x22, 0x33,
      0xff, 0xaa, 0xbb, 0xcc,
  };
  EXPECT_EQ(pm->argb, expected);
}

TEST(DbusTrayTest, LoadMultiDpiTrayPixmapsFromIconsDir) {
  const fs::path iconsDir(SEBTYPE_ICONS_DIR);
  ASSERT_TRUE(fs::is_directory(iconsDir));

  for (const std::string icon : {"en", "zh", "hira", "kata", "zh-wait"}) {
    const auto pixmaps = loadTrayPixmapsForIcon(iconsDir, icon);
    ASSERT_GE(pixmaps.size(), 6u) << "expected multiple DPI sizes for " << icon;
    int32_t prevWidth = 0;
    for (const auto &pm : pixmaps) {
      EXPECT_GT(pm.width, prevWidth);
      EXPECT_EQ(pm.width, pm.height);
      EXPECT_EQ(pm.argb.size(), static_cast<size_t>(pm.width) * static_cast<size_t>(pm.height) * 4u);
      prevWidth = pm.width;
    }
  }
}

}  // namespace
}  // namespace sebtype::daemon
