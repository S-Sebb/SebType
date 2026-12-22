// SebType on Windows: shared tray menu building, mode labels, Configurator path resolution, and
// Win32 KB135788 popup menu helpers for sebtype.dll (中文 / 日本語) and sebtype-en.dll (English).
// Portable logic stays outside #ifdef _WIN32 so unit tests run natively on Linux and Windows.
// Apache-2.0, SebType.
#pragma once

#include <sebtype/types.h>

#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <ole2.h>
#include <msctf.h>
#include <ctfutb.h>
#endif

namespace sebtype::win {

inline constexpr unsigned kMenuIdOpenConfigurator = 1;
inline constexpr unsigned kMenuIdSwitchChinese = 2;
inline constexpr unsigned kMenuIdSwitchJapanese = 3;
inline constexpr unsigned kMenuIdSwitchBase = 100;

enum class TrayMenuAction : uint8_t {
  Separator,
  ServerSwitch,
  SwitchToChinese,
  SwitchToJapanese,
  OpenConfigurator,
};

struct TrayMenuEntry {
  unsigned id = 0;  // 0 for separator; non-zero for selectable commands
  TrayMenuAction action = TrayMenuAction::Separator;
  std::wstring label;
  bool checked = false;
};

// Portable UTF-8 -> wstring conversion (UTF-16 on Windows, UTF-32 on Linux). Kept here instead of
// reusing pipe.h's utf16() so tray_util.h stays Win32-free for Linux unit tests and en_dll.cpp
// does not pull in named-pipe headers.
inline std::wstring utf8ToWide(std::string_view s) {
  std::wstring out;
  out.reserve(s.size());
  size_t i = 0;
  while (i < s.size()) {
    const unsigned char c = static_cast<unsigned char>(s[i]);
    uint32_t cp = 0xFFFD;
    if (c < 0x80) {
      cp = c;
      i += 1;
    } else if ((c >> 5) == 0x6 && i + 1 < s.size() &&
               (static_cast<unsigned char>(s[i + 1]) & 0xC0) == 0x80) {
      cp = ((c & 0x1Fu) << 6) | (static_cast<unsigned char>(s[i + 1]) & 0x3Fu);
      i += 2;
    } else if ((c >> 4) == 0xE && i + 2 < s.size() &&
               (static_cast<unsigned char>(s[i + 1]) & 0xC0) == 0x80 &&
               (static_cast<unsigned char>(s[i + 2]) & 0xC0) == 0x80) {
      cp = ((c & 0x0Fu) << 12) | ((static_cast<unsigned char>(s[i + 1]) & 0x3Fu) << 6) |
           (static_cast<unsigned char>(s[i + 2]) & 0x3Fu);
      i += 3;
    } else if ((c >> 3) == 0x1E && i + 3 < s.size() &&
               (static_cast<unsigned char>(s[i + 1]) & 0xC0) == 0x80 &&
               (static_cast<unsigned char>(s[i + 2]) & 0xC0) == 0x80 &&
               (static_cast<unsigned char>(s[i + 3]) & 0xC0) == 0x80) {
      cp = ((c & 0x07u) << 18) | ((static_cast<unsigned char>(s[i + 1]) & 0x3Fu) << 12) |
           ((static_cast<unsigned char>(s[i + 2]) & 0x3Fu) << 6) |
           (static_cast<unsigned char>(s[i + 3]) & 0x3Fu);
      i += 4;
    } else {
      i += 1;
    }
    if constexpr (sizeof(wchar_t) == 2) {
      if (cp > 0xFFFFu) {
        cp -= 0x10000u;
        out.push_back(static_cast<wchar_t>(0xD800u + (cp >> 10)));
        out.push_back(static_cast<wchar_t>(0xDC00u + (cp & 0x3FFu)));
      } else {
        out.push_back(static_cast<wchar_t>(cp));
      }
    } else {
      out.push_back(static_cast<wchar_t>(cp));
    }
  }
  return out;
}

// Display text & tooltip for the Chinese / Japanese taskbar button reflecting active mode (#872).
inline std::wstring modeLabel(Lang lang, std::string_view icon) {
  if (icon == "zh-a") return L"中文 (English)";
  if (icon == "zh-caps") return L"中文 (CAPS)";
  if (icon == "zh-wait") return L"中文 (…)";
  if (icon == "zh-off") return L"中文 (!)";
  if (icon == "zh") return L"中文";
  if (icon == "kata") return L"カタカナ";
  if (icon == "ja-a") return L"日本語 (English)";
  if (icon == "ja-caps") return L"日本語 (CAPS)";
  if (icon == "hira-wait") return L"日本語 (…)";
  if (icon == "hira-off") return L"日本語 (!)";
  if (icon == "hira") return L"日本語";
  return lang == Lang::Japanese ? L"日本語" : L"中文";
}

// Builds the Chinese / Japanese tray menu from the server's MenuItem list. When `includeConfigurator` is
// true (normal non-elevated, non-AppContainer host), appends a separator (only when switch items exist)
// and "Open SebType Configurator" so right-click is always useful.
inline std::vector<TrayMenuEntry> buildLangBarMenu(const std::vector<MenuItem> &serverMenu,
                                                   bool includeConfigurator = true) {
  std::vector<TrayMenuEntry> entries;
  bool hasSwitch = false;
  for (size_t i = 0; i < serverMenu.size(); ++i) {
    if (serverMenu[i].kind != MenuItem::Switch) continue;
    entries.push_back({kMenuIdSwitchBase + static_cast<unsigned>(i), TrayMenuAction::ServerSwitch,
                       utf8ToWide(serverMenu[i].label), serverMenu[i].checked});
    hasSwitch = true;
  }
  if (includeConfigurator) {
    if (hasSwitch) entries.push_back({0, TrayMenuAction::Separator, {}, false});
    entries.push_back({kMenuIdOpenConfigurator, TrayMenuAction::OpenConfigurator, L"Open SebType Configurator",
                       false});
  }
  return entries;
}

// Builds the English tray menu: switch entries for enabled SebType profiles plus Open SebType Configurator
// when allowed for this host process.
inline std::vector<TrayMenuEntry> buildEnglishTrayMenu(bool hasChinese, bool hasJapanese,
                                                       bool includeConfigurator = true) {
  std::vector<TrayMenuEntry> entries;
  if (hasChinese) {
    entries.push_back({kMenuIdSwitchChinese, TrayMenuAction::SwitchToChinese, L"Switch to 中文 (Chinese)", false});
  }
  if (hasJapanese) {
    entries.push_back(
        {kMenuIdSwitchJapanese, TrayMenuAction::SwitchToJapanese, L"Switch to 日本語 (Japanese)", false});
  }
  if (includeConfigurator) {
    if (hasChinese || hasJapanese) entries.push_back({0, TrayMenuAction::Separator, {}, false});
    entries.push_back({kMenuIdOpenConfigurator, TrayMenuAction::OpenConfigurator, L"Open SebType Configurator",
                       false});
  }
  return entries;
}

inline bool isPathSep(wchar_t c) { return c == L'\\' || c == L'/'; }

inline bool equalsIgnoreCaseAscii(std::wstring_view a, std::wstring_view b) {
  if (a.size() != b.size()) return false;
  for (size_t i = 0; i < a.size(); ++i) {
    wchar_t ca = a[i], cb = b[i];
    if (ca >= L'A' && ca <= L'Z') ca = static_cast<wchar_t>(ca - L'A' + L'a');
    if (cb >= L'A' && cb <= L'Z') cb = static_cast<wchar_t>(cb - L'A' + L'a');
    if (ca != cb) return false;
  }
  return true;
}

inline std::wstring parentDirOf(std::wstring_view path) {
  while (!path.empty() && isPathSep(path.back())) path.remove_suffix(1);
  size_t pos = path.size();
  while (pos > 0 && !isPathSep(path[pos - 1])) --pos;
  if (pos == 0) return {};
  return std::wstring(path.substr(0, pos - 1));
}

// Resolves `exeName` (e.g. "sebtype-configurator.exe") from a DLL module path in either the install root
// (<app>\sebtype.dll, <app>\sebtype-en.dll) or its 32-bit subdirectory (<app>\x86\sebtype*.dll).
// Parent directory lookup is strictly restricted to an immediate "x86" (case-insensitive) directory so a
// custom install path never escapes to an unrelated executable in its parent folder (#872).
template <class ExistsFn>
inline std::wstring resolveInstallExePath(std::wstring_view modulePath, std::wstring_view exeName, ExistsFn exists) {
  if (modulePath.empty() || exeName.empty()) return {};
  wchar_t sep = L'\\';
  for (wchar_t c : modulePath) {
    if (c == L'\\' || c == L'/') sep = c;
  }
  const std::wstring dir = parentDirOf(modulePath);
  if (dir.empty()) return {};
  const std::wstring here = dir + sep + std::wstring(exeName);
  if (exists(here)) return here;
  const size_t leafPos = dir.find_last_of(L"\\/");
  const std::wstring_view leaf =
      leafPos == std::wstring::npos ? std::wstring_view(dir) : std::wstring_view(dir).substr(leafPos + 1);
  if (equalsIgnoreCaseAscii(leaf, L"x86")) {
    const std::wstring parent = parentDirOf(dir);
    if (!parent.empty()) return parent + sep + std::wstring(exeName);
  }
  return here;
}

#ifdef _WIN32

// Launching sebtype-configurator.exe from a UAC-elevated host would run the Configurator elevated (wrong
// user profile/settings/updates), and from an AppContainer would fail or run sandboxed (#872).
inline bool canLaunchConfigurator() {
  static const bool allowed = [] {
    HANDLE token = nullptr;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) return false;
    TOKEN_ELEVATION_TYPE elevType = TokenElevationTypeDefault;
    DWORD n = 0;
    bool elevated = false;
    if (GetTokenInformation(token, TokenElevationType, &elevType, sizeof(elevType), &n)) {
      elevated = (elevType == TokenElevationTypeFull);
    } else {
      TOKEN_ELEVATION elev{};
      if (GetTokenInformation(token, TokenElevation, &elev, sizeof(elev), &n)) {
        elevated = (elev.TokenIsElevated != 0);
      }
    }
    DWORD isAppContainer = 0;
    n = 0;
    const bool appContainer =
        GetTokenInformation(token, TokenIsAppContainer, &isAppContainer, sizeof(isAppContainer), &n) &&
        isAppContainer != 0;
    CloseHandle(token);
    return !elevated && !appContainer;
  }();
  return allowed;
}

inline std::wstring moduleFilePath(HINSTANCE instance) {
  std::wstring buf(MAX_PATH, L'\0');
  for (;;) {
    const DWORD len = GetModuleFileNameW(instance, buf.data(), static_cast<DWORD>(buf.size()));
    if (len == 0) return {};
    if (len < buf.size() - 1) {
      buf.resize(len);
      return buf;
    }
    if (buf.size() >= 32768) return {};
    buf.resize(buf.size() * 2);
  }
}

inline bool winFileExists(const std::wstring &path) {
  const DWORD attr = GetFileAttributesW(path.c_str());
  return attr != INVALID_FILE_ATTRIBUTES && !(attr & FILE_ATTRIBUTE_DIRECTORY);
}

inline std::wstring configuratorPath(HINSTANCE instance) {
  return resolveInstallExePath(moduleFilePath(instance), L"sebtype-configurator.exe", winFileExists);
}

inline bool launchConfigurator(HINSTANCE instance) {
  if (!canLaunchConfigurator()) return false;
  const std::wstring exe = configuratorPath(instance);
  if (exe.empty() || !winFileExists(exe)) return false;
  const std::wstring dir = parentDirOf(exe);
  std::wstring cmd = L"\"" + exe + L"\"";
  STARTUPINFOW si{sizeof(si)};
  PROCESS_INFORMATION pi{};
  if (!CreateProcessW(exe.c_str(), cmd.data(), nullptr, nullptr, FALSE, 0, nullptr,
                      dir.empty() ? nullptr : dir.c_str(), &si, &pi)) {
    return false;
  }
  CloseHandle(pi.hThread);
  CloseHandle(pi.hProcess);
  return true;
}

// Displays a Win32 taskbar popup menu following Microsoft KB135788:
// SetForegroundWindow(owner) before TrackPopupMenuEx and PostMessageW(owner, WM_NULL, 0, 0) after.
// Restores the previous foreground window on cancel or in-app commands (everything except `noRestoreFocusId`,
// e.g. launching an external Configurator window) so keyboard focus returns cleanly to the editor.
inline UINT showTrayPopupMenu(HINSTANCE instance, POINT pt, const std::vector<TrayMenuEntry> &entries,
                              UINT noRestoreFocusId = 0) {
  if (entries.empty()) return 0;
  HMENU menu = CreatePopupMenu();
  if (!menu) return 0;
  for (const TrayMenuEntry &e : entries) {
    if (e.action == TrayMenuAction::Separator) {
      AppendMenuW(menu, MF_SEPARATOR, 0, nullptr);
    } else {
      AppendMenuW(menu, MF_STRING | (e.checked ? MF_CHECKED : 0), e.id, e.label.c_str());
    }
  }
  if (pt.x == 0 && pt.y == 0) GetCursorPos(&pt);
  HWND owner =
      CreateWindowExW(WS_EX_TOOLWINDOW, L"STATIC", nullptr, WS_POPUP, pt.x, pt.y, 0, 0, nullptr, nullptr, instance,
                      nullptr);
  if (!owner) {
    DestroyMenu(menu);
    return 0;
  }
  const HWND prevFg = GetForegroundWindow();
  SetForegroundWindow(owner);
  const UINT id = static_cast<UINT>(TrackPopupMenuEx(
      menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, owner, nullptr));
  const bool stillOurs = GetForegroundWindow() == owner;
  PostMessageW(owner, WM_NULL, 0, 0);
  DestroyWindow(owner);
  DestroyMenu(menu);
  if (stillOurs && prevFg && prevFg != owner && IsWindow(prevFg) && (id == 0 || id != noRestoreFocusId)) {
    SetForegroundWindow(prevFg);
  }
  return id;
}

inline void populateTfMenu(ITfMenu *menu, const std::vector<TrayMenuEntry> &entries) {
  if (!menu) return;
  for (const TrayMenuEntry &e : entries) {
    if (e.action == TrayMenuAction::Separator) {
      menu->AddMenuItem(0, TF_LBMENUF_SEPARATOR, nullptr, nullptr, nullptr, 0, nullptr);
    } else {
      menu->AddMenuItem(e.id, e.checked ? TF_LBMENUF_CHECKED : 0, nullptr, nullptr, e.label.c_str(),
                        static_cast<ULONG>(e.label.size()), nullptr);
    }
  }
}

#endif  // _WIN32

}  // namespace sebtype::win
