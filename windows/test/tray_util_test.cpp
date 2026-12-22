// Unit tests for Windows tray menu building, Configurator path resolution (root and x86\), and
// taskbar button mode text/tooltip formatting (#872). Builds natively on Linux and Windows:
//   c++ -std=c++20 -I windows/src/tip -I core/include windows/test/tray_util_test.cpp
// Apache-2.0, SebType.
#include "tray_util.h"

#include <cstdio>
#include <set>
#include <string>
#include <vector>

using namespace sebtype;
using namespace sebtype::win;

namespace {

int failures = 0;
#define CHECK(cond)                                                \
  do {                                                             \
    if (!(cond)) {                                                 \
      std::printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
      ++failures;                                                  \
    }                                                              \
  } while (0)

void testModeLabel() {
  // Chinese modes
  CHECK(modeLabel(Lang::Chinese, "zh") == L"中文");
  CHECK(modeLabel(Lang::Chinese, "zh-a") == L"中文 (English)");
  CHECK(modeLabel(Lang::Chinese, "zh-caps") == L"中文 (CAPS)");
  CHECK(modeLabel(Lang::Chinese, "zh-wait") == L"中文 (…)");
  CHECK(modeLabel(Lang::Chinese, "zh-off") == L"中文 (!)");

  // Japanese modes
  CHECK(modeLabel(Lang::Japanese, "hira") == L"日本語");
  CHECK(modeLabel(Lang::Japanese, "kata") == L"カタカナ");
  CHECK(modeLabel(Lang::Japanese, "ja-a") == L"日本語 (English)");
  CHECK(modeLabel(Lang::Japanese, "ja-caps") == L"日本語 (CAPS)");
  CHECK(modeLabel(Lang::Japanese, "hira-wait") == L"日本語 (…)");
  CHECK(modeLabel(Lang::Japanese, "hira-off") == L"日本語 (!)");

  // Empty / unknown icon falls back cleanly to active language
  CHECK(modeLabel(Lang::Chinese, "") == L"中文");
  CHECK(modeLabel(Lang::Japanese, "") == L"日本語");
  CHECK(modeLabel(Lang::Japanese, "en") == L"日本語");
  CHECK(modeLabel(Lang::Chinese, "en") == L"中文");
}

void testResolveInstallExePath() {
  // Standard 64-bit install root: sebtype.dll & sebtype-en.dll sit next to sebtype-configurator.exe.
  const std::set<std::wstring> installed = {
      L"C:\\Program Files\\SebType\\sebtype-configurator.exe",
  };
  auto exists = [&](const std::wstring &p) { return installed.count(p) > 0; };

  CHECK(resolveInstallExePath(L"C:\\Program Files\\SebType\\sebtype.dll", L"sebtype-configurator.exe", exists) ==
        L"C:\\Program Files\\SebType\\sebtype-configurator.exe");
  CHECK(resolveInstallExePath(L"C:\\Program Files\\SebType\\sebtype-en.dll", L"sebtype-configurator.exe", exists) ==
        L"C:\\Program Files\\SebType\\sebtype-configurator.exe");

  // 32-bit DLLs live in x86\ subdirectory and must resolve up one level to install root.
  CHECK(resolveInstallExePath(L"C:\\Program Files\\SebType\\x86\\sebtype.dll", L"sebtype-configurator.exe", exists) ==
        L"C:\\Program Files\\SebType\\sebtype-configurator.exe");
  CHECK(resolveInstallExePath(L"C:\\Program Files\\SebType\\x86\\sebtype-en.dll", L"sebtype-configurator.exe",
                              exists) == L"C:\\Program Files\\SebType\\sebtype-configurator.exe");

  // Regression: never escape an arbitrary non-x86 custom directory into an unrelated parent executable!
  const std::set<std::wstring> unrelatedParent = {
      L"C:\\Users\\alice\\sebtype-configurator.exe",
  };
  CHECK(resolveInstallExePath(L"C:\\Users\\alice\\custom\\sebtype.dll", L"sebtype-configurator.exe",
                              [&](const std::wstring &p) { return unrelatedParent.count(p) > 0; }) ==
        L"C:\\Users\\alice\\custom\\sebtype-configurator.exe");

  // Fallback when file does not exist yet: x86 (case-insensitive) resolves to parent dir; others stay in dir.
  auto noneExist = [](const std::wstring &) { return false; };
  CHECK(resolveInstallExePath(L"C:\\Program Files\\SebType\\X86\\sebtype-en.dll", L"sebtype-configurator.exe",
                              noneExist) == L"C:\\Program Files\\SebType\\sebtype-configurator.exe");
  CHECK(resolveInstallExePath(L"C:\\Custom\\SebType\\sebtype.dll", L"sebtype-configurator.exe", noneExist) ==
        L"C:\\Custom\\SebType\\sebtype-configurator.exe");

  // Side-by-side exe in x86\ (dev/test directory) takes precedence if it exists there.
  const std::set<std::wstring> devDir = {
      L"D:\\build\\x86\\sebtype-configurator.exe",
  };
  CHECK(resolveInstallExePath(L"D:\\build\\x86\\sebtype.dll", L"sebtype-configurator.exe",
                              [&](const std::wstring &p) { return devDir.count(p) > 0; }) ==
        L"D:\\build\\x86\\sebtype-configurator.exe");

  // Forward slashes & empty inputs.
  CHECK(resolveInstallExePath(L"/opt/sebtype/x86/sebtype-en.dll", L"sebtype-configurator.exe", noneExist) ==
        L"/opt/sebtype/sebtype-configurator.exe");
  CHECK(resolveInstallExePath(L"", L"sebtype-configurator.exe", noneExist).empty());
  CHECK(resolveInstallExePath(L"C:\\Program Files\\SebType\\sebtype.dll", L"", noneExist).empty());
  CHECK(parentDirOf(L"C:\\Program Files\\SebType\\sebtype-configurator.exe") == L"C:\\Program Files\\SebType");
}

void testBuildLangBarMenu() {
  // Full Core::menu() shape (languages + separator + switch + trailing separator):
  // LangBarButton keeps only Switch items, then separator, then Open SebType Configurator.
  std::vector<MenuItem> coreMenu = {
      {MenuItem::Language, "English", "en", false, Lang::English},
      {MenuItem::Language, "中文", "zh", true, Lang::Chinese},
      {MenuItem::Language, "日本語", "hira", false, Lang::Japanese},
      {},
      {MenuItem::Switch, "简 → 繁\tCtrl+Shift+F", "", false, Lang::Chinese},
      {},
  };
  const auto entries = buildLangBarMenu(coreMenu, /*includeConfigurator=*/true);
  CHECK(entries.size() == 3);
  CHECK(entries[0].action == TrayMenuAction::ServerSwitch);
  CHECK(entries[0].id == kMenuIdSwitchBase + 4);
  CHECK(entries[0].label == L"简 → 繁\tCtrl+Shift+F");
  CHECK(!entries[0].checked);
  CHECK(entries[1].action == TrayMenuAction::Separator);
  CHECK(entries[1].id == 0);
  CHECK(entries[2].action == TrayMenuAction::OpenConfigurator);
  CHECK(entries[2].id == kMenuIdOpenConfigurator);
  CHECK(entries[2].label == L"Open SebType Configurator");

  // Elevated / AppContainer host omits Configurator entry and separator cleanly.
  const auto elevatedEntries = buildLangBarMenu(coreMenu, /*includeConfigurator=*/false);
  CHECK(elevatedEntries.size() == 1);
  CHECK(elevatedEntries[0].action == TrayMenuAction::ServerSwitch);
  CHECK(elevatedEntries[0].id == kMenuIdSwitchBase + 4);

  // Japanese switch with checked=true preserved.
  std::vector<MenuItem> jaMenu = {
      {MenuItem::Switch, "ア → あ\tAlt+`", "", true, Lang::Japanese},
  };
  const auto jaEntries = buildLangBarMenu(jaMenu, /*includeConfigurator=*/true);
  CHECK(jaEntries.size() == 3);
  CHECK(jaEntries[0].id == kMenuIdSwitchBase && jaEntries[0].checked && jaEntries[0].label == L"ア → あ\tAlt+`");
  CHECK(jaEntries[1].action == TrayMenuAction::Separator);
  CHECK(jaEntries[2].action == TrayMenuAction::OpenConfigurator);

  // Empty server menu (server not running / before first RPC):
  // Standard host still offers Open SebType Configurator with NO leading separator.
  const auto emptyEntries = buildLangBarMenu({}, /*includeConfigurator=*/true);
  CHECK(emptyEntries.size() == 1);
  CHECK(emptyEntries[0].action == TrayMenuAction::OpenConfigurator);
  CHECK(emptyEntries[0].id == kMenuIdOpenConfigurator);
  CHECK(emptyEntries[0].label == L"Open SebType Configurator");

  // Elevated / AppContainer host with empty server menu produces empty list (no dangling separator).
  CHECK(buildLangBarMenu({}, /*includeConfigurator=*/false).empty());
}

void testBuildEnglishTrayMenu() {
  // Both ZH and JA enabled.
  const auto both = buildEnglishTrayMenu(true, true, /*includeConfigurator=*/true);
  CHECK(both.size() == 4);
  CHECK(both[0].action == TrayMenuAction::SwitchToChinese && both[0].id == kMenuIdSwitchChinese);
  CHECK(both[1].action == TrayMenuAction::SwitchToJapanese && both[1].id == kMenuIdSwitchJapanese);
  CHECK(both[2].action == TrayMenuAction::Separator && both[2].id == 0);
  CHECK(both[3].action == TrayMenuAction::OpenConfigurator && both[3].id == kMenuIdOpenConfigurator);

  // Elevated / AppContainer host omits Configurator and separator while keeping language switches.
  const auto bothElevated = buildEnglishTrayMenu(true, true, /*includeConfigurator=*/false);
  CHECK(bothElevated.size() == 2);
  CHECK(bothElevated[0].action == TrayMenuAction::SwitchToChinese);
  CHECK(bothElevated[1].action == TrayMenuAction::SwitchToJapanese);

  // Only ZH enabled.
  const auto zhOnly = buildEnglishTrayMenu(true, false, /*includeConfigurator=*/true);
  CHECK(zhOnly.size() == 3);
  CHECK(zhOnly[0].action == TrayMenuAction::SwitchToChinese);
  CHECK(zhOnly[1].action == TrayMenuAction::Separator);
  CHECK(zhOnly[2].action == TrayMenuAction::OpenConfigurator);

  // Only JA enabled.
  const auto jaOnly = buildEnglishTrayMenu(false, true, /*includeConfigurator=*/true);
  CHECK(jaOnly.size() == 3);
  CHECK(jaOnly[0].action == TrayMenuAction::SwitchToJapanese);
  CHECK(jaOnly[1].action == TrayMenuAction::Separator);
  CHECK(jaOnly[2].action == TrayMenuAction::OpenConfigurator);

  // Neither ZH nor JA enabled: Configurator entry only, NO leading separator.
  const auto none = buildEnglishTrayMenu(false, false, /*includeConfigurator=*/true);
  CHECK(none.size() == 1);
  CHECK(none[0].action == TrayMenuAction::OpenConfigurator);
  CHECK(none[0].id == kMenuIdOpenConfigurator);

  // Neither ZH nor JA enabled and elevated/AppContainer: empty list.
  CHECK(buildEnglishTrayMenu(false, false, /*includeConfigurator=*/false).empty());
}

}  // namespace

int main() {
  testModeLabel();
  testResolveInstallExePath();
  testBuildLangBarMenu();
  testBuildEnglishTrayMenu();
  std::printf(failures ? "tray util test: %d failed\n" : "tray util test: all passed\n", failures);
  return failures ? 1 : 0;
}
