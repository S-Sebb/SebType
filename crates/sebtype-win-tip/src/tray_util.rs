//! Shared tray menu construction, mode labels, Configurator path resolution, and
//! Win32 KB135788 popup menu helpers for `sebtype.dll` and `sebtype-en.dll`.
//!
//! Portable logic stays outside `#[cfg(windows)]` so unit tests run natively on Linux and Windows.

use sebtype_core::{Lang, MenuItem, MenuItemKind};

pub const MENU_ID_OPEN_CONFIGURATOR: u32 = 1;
pub const MENU_ID_SWITCH_CHINESE: u32 = 2;
pub const MENU_ID_SWITCH_JAPANESE: u32 = 3;
pub const MENU_ID_SWITCH_WUBI: u32 = 4;
pub const MENU_ID_SWITCH_BASE: u32 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayMenuAction {
    Separator,
    ServerSwitch,
    SwitchToChinese,
    SwitchToWubi,
    SwitchToJapanese,
    OpenConfigurator,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayMenuEntry {
    pub id: u32,
    pub action: TrayMenuAction,
    pub label: String,
    pub checked: bool,
}

/// Resolves the Chinese tray icon name for Windows TSF based on whether BOTH Pinyin (`K_PROFILE_ZH`)
/// and Wubi (`K_PROFILE_WB`) profiles are enabled (#918).
///
/// - When only one Chinese method is enabled (`!both_chinese`), normal/wait/off states collapse to
///   `zh` / `zh-wait` / `zh-off` (`中`).
/// - When both are enabled (`both_chinese`), generic `zh*` states specialize to `py*` (`拼`) or
///   `wb*` (`五`) according to `lang`.
pub fn resolve_chinese_icon(icon: &str, lang: Lang, both_chinese: bool) -> &str {
    if both_chinese {
        match icon {
            "zh" => {
                if lang == Lang::Wubi {
                    "wb"
                } else {
                    "py"
                }
            }
            "zh-wait" => {
                if lang == Lang::Wubi {
                    "wb-wait"
                } else {
                    "py-wait"
                }
            }
            "zh-off" => {
                if lang == Lang::Wubi {
                    "wb-off"
                } else {
                    "py-off"
                }
            }
            _ => icon,
        }
    } else {
        match icon {
            "py" | "wb" => "zh",
            "py-wait" | "wb-wait" => "zh-wait",
            "py-off" | "wb-off" => "zh-off",
            _ => icon,
        }
    }
}

/// Resolves a compact Chinese notice glyph (`中` / `拼` / `五`) for Windows TSF so Shift-tap return
/// notices match the enabled TSF profiles even when `sebtype.conf` uses default settings (#918).
pub fn resolve_chinese_notice(notice: &str, lang: Lang, both_chinese: bool) -> &str {
    match notice {
        "中" | "拼" | "五" => {
            if !both_chinese {
                "中"
            } else if lang == Lang::Wubi {
                "五"
            } else {
                "拼"
            }
        }
        _ => notice,
    }
}

/// UI locale used to localize Windows tray menu items, button text, and tooltips (#938).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrayLocale {
    #[default]
    En,
    ZhHans,
    ZhHant,
    Ja,
}

impl TrayLocale {
    /// Maps a Windows `LANGID` (e.g. from `GetUserDefaultUILanguage`) to a [`TrayLocale`].
    pub fn from_langid(langid: u16) -> Self {
        let primary = langid & 0x03ff;
        let sublang = langid >> 10;
        match primary {
            0x04 => match sublang {
                0x01 | 0x03 | 0x05 => Self::ZhHant, // TW, HK, MO
                _ => Self::ZhHans,
            },
            0x11 => Self::Ja,
            _ => Self::En,
        }
    }
}

/// Display text & tooltip for the standalone English (`sebtype-en.dll`) taskbar button (#938).
pub fn english_mode_label(locale: TrayLocale) -> &'static str {
    match locale {
        TrayLocale::En => "English",
        TrayLocale::ZhHans | TrayLocale::ZhHant => "英文",
        TrayLocale::Ja => "英語",
    }
}

fn open_configurator_label(locale: TrayLocale) -> &'static str {
    match locale {
        TrayLocale::En => "Open SebType Configurator",
        TrayLocale::ZhHans => "打开 SebType 设置",
        TrayLocale::ZhHant => "開啟 SebType 設定",
        TrayLocale::Ja => "SebType 設定を開く",
    }
}

/// Display text & tooltip for the Chinese / Wubi / Japanese taskbar button reflecting active mode (#872, #938).
pub fn mode_label(lang: Lang, icon: &str, locale: TrayLocale) -> &'static str {
    match icon {
        "zh-a" => match locale {
            TrayLocale::En => "中文 (拼音) (English)",
            TrayLocale::ZhHans | TrayLocale::ZhHant => "中文 (拼音)（英文）",
            TrayLocale::Ja => "中文 (拼音) (英数)",
        },
        "zh-caps" => match locale {
            TrayLocale::En => "中文 (拼音) (CAPS)",
            TrayLocale::ZhHans => "中文 (拼音)（大写）",
            TrayLocale::ZhHant => "中文 (拼音)（大寫）",
            TrayLocale::Ja => "中文 (拼音) (大文字)",
        },
        "py-wait" => "中文 (拼音) (…)",
        "py-off" => "中文 (拼音) (!)",
        "py" => "中文 (拼音)",
        "zh-wait" => {
            if lang == Lang::Wubi {
                match locale {
                    TrayLocale::ZhHant => "中文 (五筆) (…)",
                    _ => "中文 (五笔) (…)",
                }
            } else {
                "中文 (拼音) (…)"
            }
        }
        "zh-off" => {
            if lang == Lang::Wubi {
                match locale {
                    TrayLocale::ZhHant => "中文 (五筆) (!)",
                    _ => "中文 (五笔) (!)",
                }
            } else {
                "中文 (拼音) (!)"
            }
        }
        "zh" => {
            if lang == Lang::Wubi {
                match locale {
                    TrayLocale::ZhHant => "中文 (五筆)",
                    _ => "中文 (五笔)",
                }
            } else {
                "中文 (拼音)"
            }
        }
        "wb-a" => match locale {
            TrayLocale::En => "中文 (五笔) (English)",
            TrayLocale::ZhHans => "中文 (五笔)（英文）",
            TrayLocale::ZhHant => "中文 (五筆)（英文）",
            TrayLocale::Ja => "中文 (五笔) (英数)",
        },
        "wb-caps" => match locale {
            TrayLocale::En => "中文 (五笔) (CAPS)",
            TrayLocale::ZhHans => "中文 (五笔)（大写）",
            TrayLocale::ZhHant => "中文 (五筆)（大寫）",
            TrayLocale::Ja => "中文 (五笔) (大文字)",
        },
        "wb-wait" => match locale {
            TrayLocale::ZhHant => "中文 (五筆) (…)",
            _ => "中文 (五笔) (…)",
        },
        "wb-off" => match locale {
            TrayLocale::ZhHant => "中文 (五筆) (!)",
            _ => "中文 (五笔) (!)",
        },
        "wb" => match locale {
            TrayLocale::ZhHant => "中文 (五筆)",
            _ => "中文 (五笔)",
        },
        "kata" => "カタカナ",
        "ja-a" => match locale {
            TrayLocale::En => "日本語 (English)",
            TrayLocale::ZhHans | TrayLocale::ZhHant => "日本語（英文）",
            TrayLocale::Ja => "日本語 (英数)",
        },
        "ja-caps" => match locale {
            TrayLocale::En => "日本語 (CAPS)",
            TrayLocale::ZhHans => "日本語（大写）",
            TrayLocale::ZhHant => "日本語（大寫）",
            TrayLocale::Ja => "日本語 (大文字)",
        },
        "hira-wait" => "日本語 (…)",
        "hira-off" => "日本語 (!)",
        "hira" => "日本語",
        _ => match lang {
            Lang::Japanese => "日本語",
            Lang::Wubi => match locale {
                TrayLocale::ZhHant => "中文 (五筆)",
                _ => "中文 (五笔)",
            },
            Lang::Chinese | Lang::English => "中文 (拼音)",
        },
    }
}

/// Builds the Chinese / Japanese tray menu from the server's `MenuItem` list. When
/// `include_configurator` is true (normal non-elevated, non-AppContainer host), appends a
/// separator (only when switch items exist) and a localized "Open SebType Configurator" item.
pub fn build_lang_bar_menu(
    server_menu: &[MenuItem],
    include_configurator: bool,
    locale: TrayLocale,
) -> Vec<TrayMenuEntry> {
    let mut entries = Vec::new();
    let mut has_switch = false;
    for (i, item) in server_menu.iter().enumerate() {
        if item.kind != MenuItemKind::Switch {
            continue;
        }
        entries.push(TrayMenuEntry {
            id: MENU_ID_SWITCH_BASE + i as u32,
            action: TrayMenuAction::ServerSwitch,
            label: item.label.clone(),
            checked: item.checked,
        });
        has_switch = true;
    }
    if include_configurator {
        if has_switch {
            entries.push(TrayMenuEntry {
                id: 0,
                action: TrayMenuAction::Separator,
                label: String::new(),
                checked: false,
            });
        }
        entries.push(TrayMenuEntry {
            id: MENU_ID_OPEN_CONFIGURATOR,
            action: TrayMenuAction::OpenConfigurator,
            label: open_configurator_label(locale).to_owned(),
            checked: false,
        });
    }
    entries
}

/// Builds the English tray menu: switch entries for enabled SebType profiles plus
/// a localized "Open SebType Configurator" item when allowed for this host process.
pub fn build_english_tray_menu(
    has_chinese: bool,
    has_wubi: bool,
    has_japanese: bool,
    include_configurator: bool,
    locale: TrayLocale,
) -> Vec<TrayMenuEntry> {
    let mut entries = Vec::new();
    if has_chinese {
        let label = match locale {
            TrayLocale::En => "Switch to 中文 (拼音)",
            TrayLocale::ZhHans => "切换到中文（拼音）",
            TrayLocale::ZhHant => "切換到中文（拼音）",
            TrayLocale::Ja => "中文（ピンイン）に切り替え",
        };
        entries.push(TrayMenuEntry {
            id: MENU_ID_SWITCH_CHINESE,
            action: TrayMenuAction::SwitchToChinese,
            label: label.to_owned(),
            checked: false,
        });
    }
    if has_wubi {
        let label = match locale {
            TrayLocale::En => "Switch to 中文 (五笔)",
            TrayLocale::ZhHans => "切换到中文（五笔）",
            TrayLocale::ZhHant => "切換到中文（五筆）",
            TrayLocale::Ja => "中文（五筆）に切り替え",
        };
        entries.push(TrayMenuEntry {
            id: MENU_ID_SWITCH_WUBI,
            action: TrayMenuAction::SwitchToWubi,
            label: label.to_owned(),
            checked: false,
        });
    }
    if has_japanese {
        let label = match locale {
            TrayLocale::En => "Switch to 日本語 (Japanese)",
            TrayLocale::ZhHans => "切换到日语",
            TrayLocale::ZhHant => "切換到日語",
            TrayLocale::Ja => "日本語に切り替え",
        };
        entries.push(TrayMenuEntry {
            id: MENU_ID_SWITCH_JAPANESE,
            action: TrayMenuAction::SwitchToJapanese,
            label: label.to_owned(),
            checked: false,
        });
    }
    if include_configurator {
        if has_chinese || has_wubi || has_japanese {
            entries.push(TrayMenuEntry {
                id: 0,
                action: TrayMenuAction::Separator,
                label: String::new(),
                checked: false,
            });
        }
        entries.push(TrayMenuEntry {
            id: MENU_ID_OPEN_CONFIGURATOR,
            action: TrayMenuAction::OpenConfigurator,
            label: open_configurator_label(locale).to_owned(),
            checked: false,
        });
    }
    entries
}

fn is_path_sep(c: char) -> bool {
    c == '\\' || c == '/'
}

pub fn parent_dir_of(path: &str) -> String {
    let trimmed = path.trim_end_matches(is_path_sep);
    match trimmed.rfind(is_path_sep) {
        Some(pos) => trimmed[..pos].to_owned(),
        None => String::new(),
    }
}

/// Resolves `exe_name` (e.g. `"sebtype-configurator.exe"`) from a DLL module path in either the
/// install root (`<app>\sebtype.dll`, `<app>\sebtype-en.dll`) or its 32-bit subdirectory
/// (`<app>\x86\sebtype*.dll`). Parent directory lookup is strictly restricted to an immediate
/// `"x86"` (ASCII case-insensitive) directory so a custom install path never escapes to an
/// unrelated executable in its parent folder (#872).
pub fn resolve_install_exe_path<F>(module_path: &str, exe_name: &str, exists: F) -> String
where
    F: Fn(&str) -> bool,
{
    if module_path.is_empty() || exe_name.is_empty() {
        return String::new();
    }
    let mut sep = '\\';
    for c in module_path.chars() {
        if is_path_sep(c) {
            sep = c;
        }
    }
    let dir = parent_dir_of(module_path);
    if dir.is_empty() {
        return String::new();
    }
    let here = format!("{dir}{sep}{exe_name}");
    if exists(&here) {
        return here;
    }
    let leaf = match dir.rfind(is_path_sep) {
        Some(pos) => &dir[pos + 1..],
        None => dir.as_str(),
    };
    if leaf.eq_ignore_ascii_case("x86") {
        let parent = parent_dir_of(&dir);
        if !parent.is_empty() {
            return format!("{parent}{sep}{exe_name}");
        }
    }
    here
}

#[cfg(windows)]
pub(crate) mod win {
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::OnceLock;

    use super::{
        parent_dir_of, resolve_install_exe_path, TrayLocale, TrayMenuAction, TrayMenuEntry,
    };
    use crate::com::*;
    use crate::guids::*;
    use crate::win32::*;

    /// Returns the tray locale matching the current Windows user UI language (#938).
    pub fn current_tray_locale() -> TrayLocale {
        // SAFETY: `GetUserDefaultUILanguage` takes no arguments and returns a Windows `LANGID`.
        TrayLocale::from_langid(unsafe { GetUserDefaultUILanguage() })
    }

    /// Queries Windows TSF for which SebType input processor profiles are currently enabled.
    /// Returns `(has_pinyin, has_wubi, has_japanese)`.
    pub fn query_enabled_sebtype_profiles() -> (bool, bool, bool) {
        let mut has_zh = false;
        let mut has_wb = false;
        let mut has_ja = false;
        let mut raw: *mut c_void = ptr::null_mut();
        // SAFETY: Standard in-process COM instantiation of `ITfInputProcessorProfileMgr`.
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_TF_INPUT_PROCESSOR_PROFILES,
                ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_ITF_INPUT_PROCESSOR_PROFILE_MGR,
                &mut raw,
            )
        };
        if failed(hr) || raw.is_null() {
            return (false, false, false);
        }
        let mgr = raw as *mut ITfInputProcessorProfileMgr;
        let mut en: *mut IEnumTfInputProcessorProfiles = ptr::null_mut();
        // SAFETY: `mgr` is a valid `ITfInputProcessorProfileMgr` pointer and `en` receives the enumerator.
        let enum_hr = unsafe { ITfInputProcessorProfileMgr::enum_profiles(mgr, 0, &mut en) };
        if succeeded(enum_hr) && !en.is_null() {
            let mut p = TfInputProcessorProfile::default();
            let mut fetched: ULONG = 0;
            loop {
                // SAFETY: `en` is a valid `IEnumTfInputProcessorProfiles` pointer and `p`/`fetched` are stack-owned.
                let next_hr =
                    unsafe { IEnumTfInputProcessorProfiles::next(en, 1, &mut p, &mut fetched) };
                if next_hr != S_OK || fetched != 1 {
                    break;
                }
                if p.dw_profile_type == TF_PROFILETYPE_INPUTPROCESSOR
                    && p.clsid == K_CLSID
                    && (p.dw_flags & TF_IPP_FLAG_ENABLED) != 0
                {
                    if p.langid == K_LANG_ZH && p.guid_profile == K_PROFILE_ZH {
                        has_zh = true;
                    }
                    if p.langid == K_LANG_ZH && p.guid_profile == K_PROFILE_WB {
                        has_wb = true;
                    }
                    if p.langid == K_LANG_JA && p.guid_profile == K_PROFILE_JA {
                        has_ja = true;
                    }
                }
            }
            // SAFETY: Releases the COM enumerator obtained from `enum_profiles`.
            unsafe { com_release(en) };
        }
        // SAFETY: Releases the COM profile manager obtained from `CoCreateInstance`.
        unsafe { com_release(mgr) };
        (has_zh, has_wb, has_ja)
    }

    /// Launching `sebtype-configurator.exe` from a UAC-elevated host would run the Configurator
    /// elevated (wrong user profile/settings/updates), and from an AppContainer would fail or run
    /// sandboxed (#872). Allows `TokenElevationTypeDefault` (standard user / UAC disabled).
    pub fn can_launch_configurator() -> bool {
        static ALLOWED: OnceLock<bool> = OnceLock::new();
        *ALLOWED.get_or_init(|| {
            // SAFETY: Queries the current process token into stack-owned buffers and closes
            // the token handle before returning.
            unsafe {
                let mut token: HANDLE = ptr::null_mut();
                if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                    return false;
                }
                let mut elev_type: u32 = TOKEN_ELEVATION_TYPE_DEFAULT;
                let mut n: DWORD = 0;
                let elevated = if GetTokenInformation(
                    token,
                    TOKEN_ELEVATION_TYPE,
                    &mut elev_type as *mut u32 as *mut c_void,
                    std::mem::size_of::<u32>() as DWORD,
                    &mut n,
                ) != 0
                {
                    elev_type == TOKEN_ELEVATION_TYPE_FULL
                } else {
                    let mut elev = TokenElevation {
                        token_is_elevated: 0,
                    };
                    GetTokenInformation(
                        token,
                        TOKEN_ELEVATION,
                        &mut elev as *mut TokenElevation as *mut c_void,
                        std::mem::size_of::<TokenElevation>() as DWORD,
                        &mut n,
                    ) == 0
                        || elev.token_is_elevated != 0
                };
                // Fail closed if `TOKEN_IS_APP_CONTAINER` cannot be queried so restricted
                // sandboxes never attempt to spawn the Configurator.
                let mut is_app_container: DWORD = 0;
                n = 0;
                let app_container_ok = GetTokenInformation(
                    token,
                    TOKEN_IS_APP_CONTAINER,
                    &mut is_app_container as *mut DWORD as *mut c_void,
                    std::mem::size_of::<DWORD>() as DWORD,
                    &mut n,
                ) != 0;
                CloseHandle(token);
                !elevated && app_container_ok && is_app_container == 0
            }
        })
    }

    pub fn module_file_path(instance: HINSTANCE) -> String {
        let mut buf = vec![0u16; MAX_PATH];
        loop {
            // SAFETY: `buf` is writable for `buf.len()` UTF-16 code units and `instance`
            // is the module handle captured in `DllMain`.
            let len = unsafe {
                GetModuleFileNameW(instance, buf.as_mut_ptr(), buf.len() as DWORD) as usize
            };
            if len == 0 {
                return String::new();
            }
            if len < buf.len() - 1 {
                return String::from_utf16_lossy(&buf[..len]);
            }
            if buf.len() >= 32768 {
                return String::new();
            }
            buf.resize(buf.len() * 2, 0);
        }
    }

    pub fn win_file_exists(path: &str) -> bool {
        let w = to_wide_str(path);
        // SAFETY: `w` is NUL-terminated UTF-16.
        let attr = unsafe { GetFileAttributesW(w.as_ptr()) };
        attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY) == 0
    }

    pub fn configurator_path(instance: HINSTANCE) -> String {
        resolve_install_exe_path(
            &module_file_path(instance),
            "sebtype-configurator.exe",
            win_file_exists,
        )
    }

    pub fn launch_configurator(instance: HINSTANCE) -> bool {
        if !can_launch_configurator() {
            return false;
        }
        let exe = configurator_path(instance);
        if exe.is_empty() || !win_file_exists(&exe) {
            return false;
        }
        let dir = parent_dir_of(&exe);
        let exe_w = to_wide_str(&exe);
        let mut cmd_w = to_wide_str(&format!("\"{exe}\""));
        let dir_w = if dir.is_empty() {
            None
        } else {
            Some(to_wide_str(&dir))
        };
        let si = StartupInfoW {
            cb: std::mem::size_of::<StartupInfoW>() as DWORD,
            ..StartupInfoW::default()
        };
        let mut pi = ProcessInformation::default();
        // SAFETY: All UTF-16 strings are NUL-terminated, `cmd_w` is mutable, `si` has valid `cb`,
        // and `pi` receives the spawned handles.
        let ok = unsafe {
            CreateProcessW(
                exe_w.as_ptr(),
                cmd_w.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                0,
                ptr::null(),
                dir_w.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
                &si,
                &mut pi,
            ) != 0
        };
        if !ok {
            return false;
        }
        // SAFETY: `CreateProcessW` succeeded so both handles are valid and closed once here.
        unsafe {
            CloseHandle(pi.h_thread);
            CloseHandle(pi.h_process);
        }
        true
    }

    /// Displays a Win32 taskbar popup menu following Microsoft KB135788:
    /// `SetForegroundWindow(owner)` before `TrackPopupMenuEx` and `PostMessageW(owner, WM_NULL, 0, 0)`
    /// after. Restores the previous foreground window only if `owner` still holds foreground
    /// (`still_ours`) on cancel or in-app commands (everything except `no_restore_focus_id`).
    pub fn show_tray_popup_menu(
        instance: HINSTANCE,
        mut pt: Point,
        entries: &[TrayMenuEntry],
        no_restore_focus_id: u32,
    ) -> u32 {
        if entries.is_empty() {
            return 0;
        }
        // SAFETY: Creates a temporary Win32 popup menu and hidden tool-window owner, runs
        // `TrackPopupMenuEx` synchronously on the calling UI thread, and destroys both before returning.
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return 0;
            }
            for e in entries {
                if e.action == TrayMenuAction::Separator {
                    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
                } else {
                    let label_w = to_wide_str(&e.label);
                    let flags = MF_STRING | if e.checked { MF_CHECKED } else { 0 };
                    AppendMenuW(menu, flags, e.id as usize, label_w.as_ptr());
                }
            }
            if pt.x == 0 && pt.y == 0 {
                GetCursorPos(&mut pt);
            }
            let cls_w = to_wide_str("STATIC");
            let owner = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                cls_w.as_ptr(),
                ptr::null(),
                WS_POPUP,
                pt.x,
                pt.y,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                instance,
                ptr::null_mut(),
            );
            if owner.is_null() {
                DestroyMenu(menu);
                return 0;
            }
            let prev_fg = GetForegroundWindow();
            SetForegroundWindow(owner);
            let id = TrackPopupMenuEx(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                owner,
                ptr::null(),
            ) as u32;
            let still_ours = GetForegroundWindow() == owner;
            PostMessageW(owner, WM_NULL, 0, 0);
            DestroyWindow(owner);
            DestroyMenu(menu);
            if still_ours
                && !prev_fg.is_null()
                && prev_fg != owner
                && IsWindow(prev_fg) != 0
                && (id == 0 || id != no_restore_focus_id)
            {
                SetForegroundWindow(prev_fg);
            }
            id
        }
    }

    pub unsafe fn populate_tf_menu(menu: *mut ITfMenu, entries: &[TrayMenuEntry]) {
        if menu.is_null() {
            return;
        }
        for e in entries {
            if e.action == TrayMenuAction::Separator {
                ITfMenu::add_menu_item(
                    menu,
                    0,
                    TF_LBMENUF_SEPARATOR,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null(),
                    0,
                    ptr::null_mut(),
                );
            } else {
                let label_w: Vec<u16> = e.label.encode_utf16().collect();
                ITfMenu::add_menu_item(
                    menu,
                    e.id,
                    if e.checked { TF_LBMENUF_CHECKED } else { 0 },
                    ptr::null_mut(),
                    ptr::null_mut(),
                    label_w.as_ptr(),
                    label_w.len() as u32,
                    ptr::null_mut(),
                );
            }
        }
    }
}
