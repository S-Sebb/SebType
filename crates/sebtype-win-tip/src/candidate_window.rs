//! Direct2D + DirectWrite + WIC candidate window for `sebtype.dll`.
//!
//! Per-monitor DPI aware (#275, #327), supporting collapsed horizontal/vertical cards,
//! expanded multi-row grids (#849, #864), mouse click/wheel paging (#276), and switch
//! notice pills (#476).

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr;
use std::rc::Rc;

use sebtype_core::{
    is_modifier, keycap, Candidate, ExpandedGridMetrics, ExpandedGridState, ExpandedKeyKind,
    ExpandedKeyResult, ExpandedRow, Key, Lang, EXPANDED_ROWS,
};
use sebtype_win_server::protocol::Reply;

use crate::candidate_layout::{
    hilite_padding, page_word, picnic_palette, resolve_candidate_scale, system_palette,
    CandidateLayout, LayoutBox, LayoutCell, Palette, RectI, SystemColors, DEFAULT_FONT_SIZE,
    HIT_EXPAND, HIT_NEXT, HIT_PREV,
};
use crate::com::d2d::*;
use crate::com::{com_release, IUnknown};
use crate::dll::dll_instance;
use crate::guids::*;
use crate::resource::IDR_PIG;
use crate::textservice::{ServiceRefGuard, TextService};
use crate::ui_element::{resolve_candidate_band, ZBID_DESKTOP};
use crate::win32::*;

pub const K_WINDOW_CLASS: &str = "SebType.Candidates";
/// Null-terminated UTF-16 encoding of [`K_WINDOW_CLASS`] for allocation-free use in `DllMain`.
pub const K_WINDOW_CLASS_W: &[u16] = &[
    b'S' as u16,
    b'e' as u16,
    b'b' as u16,
    b'T' as u16,
    b'y' as u16,
    b'p' as u16,
    b'e' as u16,
    b'.' as u16,
    b'C' as u16,
    b'a' as u16,
    b'n' as u16,
    b'd' as u16,
    b'i' as u16,
    b'd' as u16,
    b'a' as u16,
    b't' as u16,
    b'e' as u16,
    b's' as u16,
    0,
];
const _: () = {
    let bytes = K_WINDOW_CLASS.as_bytes();
    assert!(K_WINDOW_CLASS_W.len() == bytes.len() + 1);
    assert!(K_WINDOW_CLASS_W[bytes.len()] == 0);
    let mut i = 0;
    while i < bytes.len() {
        assert!(K_WINDOW_CLASS_W[i] == bytes[i] as u16);
        i += 1;
    }
};
const K_FONT: &str = "Microsoft YaHei";
const K_NOTICE_TIMER: usize = 1;
const K_NOTICE_MS: UINT = 1200;

const K_ROUND_CORNER: f32 = 4.0;
const K_CORNER_RADIUS: f32 = 4.0;
const K_PICNIC_BORDER: f32 = 3.0;
const K_SYSTEM_BORDER: f32 = 1.0;
const K_CHEVRON_HEIGHT: f32 = 0.5;
const K_CHEVRON_STROKE: f32 = 0.12;

#[inline]
const fn rgb_from_bgr(bgr: COLORREF) -> u32 {
    ((bgr & 0xff) << 16) | (bgr & 0xff00) | ((bgr >> 16) & 0xff)
}

fn system_colors() -> SystemColors {
    let mut c = SystemColors::default();
    // SAFETY: Queries read-only Windows accessibility, system color, and theme registry settings
    // into stack-owned buffers with NUL-terminated UTF-16 key/value names.
    unsafe {
        let mut hc = HighContrastW {
            cb_size: std::mem::size_of::<HighContrastW>() as UINT,
            ..HighContrastW::default()
        };
        c.high_contrast = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cb_size,
            &mut hc as *mut HighContrastW as *mut c_void,
            0,
        ) != 0
            && (hc.dw_flags & HCF_HIGHCONTRASTON) != 0;
        c.window = rgb_from_bgr(GetSysColor(COLOR_WINDOW));
        c.window_text = rgb_from_bgr(GetSysColor(COLOR_WINDOWTEXT));
        c.highlight = rgb_from_bgr(GetSysColor(COLOR_HIGHLIGHT));
        c.highlight_text = rgb_from_bgr(GetSysColor(COLOR_HIGHLIGHTTEXT));
        c.gray_text = rgb_from_bgr(GetSysColor(COLOR_GRAYTEXT));

        let mut light: DWORD = 1;
        let mut size: DWORD = std::mem::size_of::<DWORD>() as DWORD;
        let sub_pers =
            to_wide_str("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        let val_light = to_wide_str("AppsUseLightTheme");
        RegGetValueW(
            HKEY_CURRENT_USER,
            sub_pers.as_ptr(),
            val_light.as_ptr(),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            &mut light as *mut DWORD as *mut c_void,
            &mut size,
        );
        c.dark = light == 0;

        let mut shades = [0u8; 32];
        size = shades.len() as DWORD;
        let sub_acc = to_wide_str("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent");
        let val_acc = to_wide_str("AccentPalette");
        let read = RegGetValueW(
            HKEY_CURRENT_USER,
            sub_acc.as_ptr(),
            val_acc.as_ptr(),
            RRF_RT_REG_BINARY,
            ptr::null_mut(),
            shades.as_mut_ptr() as *mut c_void,
            &mut size,
        ) == ERROR_SUCCESS
            && size as usize == shades.len();
        let shade = |i: usize| -> u32 {
            ((shades[i * 4] as u32) << 16)
                | ((shades[i * 4 + 1] as u32) << 8)
                | (shades[i * 4 + 2] as u32)
        };
        c.accent_light2 = if read { shade(1) } else { 0x4cc2ff };
        c.accent_dark1 = if read { shade(4) } else { 0x0067c0 };
    }
    c
}

#[derive(Clone, Copy)]
struct Settings {
    vertical: bool,
    picnic: bool,
    font_size: i32,
}

fn settings_file() -> Option<Vec<u16>> {
    let mut app_data = [0u16; MAX_PATH];
    let var = to_wide_str("APPDATA");
    // SAFETY: `var` is NUL-terminated UTF-16 and `app_data` is writable for `MAX_PATH` units.
    let len = unsafe {
        GetEnvironmentVariableW(var.as_ptr(), app_data.as_mut_ptr(), app_data.len() as DWORD)
    } as usize;
    if len == 0 {
        return None;
    }
    let base = if len < app_data.len() {
        String::from_utf16_lossy(&app_data[..len])
    } else {
        let mut buf = vec![0u16; len];
        // SAFETY: `var` is NUL-terminated UTF-16 and `buf` is writable for `buf.len()` units.
        let actual =
            unsafe { GetEnvironmentVariableW(var.as_ptr(), buf.as_mut_ptr(), buf.len() as DWORD) }
                as usize;
        if actual == 0 || actual >= buf.len() {
            return None;
        }
        String::from_utf16_lossy(&buf[..actual])
    };
    if base.is_empty() {
        return None;
    }
    Some(to_wide_str(&format!("{base}\\SebType\\sebtype.conf")))
}

fn read_settings() -> Settings {
    let Some(file) = settings_file() else {
        return Settings {
            vertical: false,
            picnic: false,
            font_size: DEFAULT_FONT_SIZE,
        };
    };
    let sec = to_wide_str("Candidates");
    let k_vert = to_wide_str("Vertical");
    let k_picnic = to_wide_str("Picnic");
    let k_font = to_wide_str("FontSize");
    // SAFETY: All section, key, and path strings are NUL-terminated UTF-16 buffers.
    unsafe {
        Settings {
            vertical: GetPrivateProfileIntW(sec.as_ptr(), k_vert.as_ptr(), 0, file.as_ptr()) != 0,
            picnic: GetPrivateProfileIntW(sec.as_ptr(), k_picnic.as_ptr(), 0, file.as_ptr()) != 0,
            font_size: (GetPrivateProfileIntW(
                sec.as_ptr(),
                k_font.as_ptr(),
                DEFAULT_FONT_SIZE,
                file.as_ptr(),
            ) as i32)
                .clamp(8, 72),
        }
    }
}

/// `sebtype.conf` `[Candidates] PinyinRow` (#447).
pub fn pinyin_row_setting() -> bool {
    let Some(file) = settings_file() else {
        return true;
    };
    let sec = to_wide_str("Candidates");
    let key = to_wide_str("PinyinRow");
    // SAFETY: All section, key, and path strings are NUL-terminated UTF-16 buffers.
    unsafe { GetPrivateProfileIntW(sec.as_ptr(), key.as_ptr(), 1, file.as_ptr()) != 0 }
}

struct ScreenPixels {
    old: DPI_AWARENESS_CONTEXT,
}

impl ScreenPixels {
    fn enter() -> Self {
        // SAFETY: Temporarily switches thread DPI awareness to per-monitor and saves the previous
        // context to be restored in `Drop`.
        let old = unsafe {
            let mut prev = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            if prev.is_null() {
                prev = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE);
            }
            prev
        };
        Self { old }
    }
}

impl Drop for ScreenPixels {
    fn drop(&mut self) {
        if !self.old.is_null() {
            // SAFETY: Restores the non-null `DPI_AWARENESS_CONTEXT` saved by `ScreenPixels::enter`.
            unsafe {
                SetThreadDpiAwarenessContext(self.old);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct MonitorMetrics {
    dpi: UINT,
    work: Rect,
}

#[inline]
const fn to_rect_i(r: &Rect) -> RectI {
    RectI::new(r.left, r.top, r.right, r.bottom)
}

/// Resolves the monitor for `caret`, guarding empty `(0,0,0,0)` carets (falling back to the
/// active/focused window's monitor instead of Monitor 1 at `(0,0)` on mixed-DPI setups) and
/// 0-width/0-height collapsed caret rects (#871).
fn monitor_for(caret: &Rect) -> HMONITOR {
    // SAFETY: Queries read-only Win32 window/cursor/monitor APIs with stack-owned structs.
    unsafe {
        if caret.left == 0 && caret.top == 0 && caret.right == 0 && caret.bottom == 0 {
            let mut active = GetFocus();
            if active.is_null() {
                active = GetForegroundWindow();
            }
            if !active.is_null() {
                let m = MonitorFromWindow(active, MONITOR_DEFAULTTONEAREST);
                if !m.is_null() {
                    return m;
                }
            }
            let mut pt = Point::default();
            if GetCursorPos(&mut pt) != 0 {
                return MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            }
            return MonitorFromPoint(Point { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        }
        let probe = Rect {
            left: caret.left,
            top: caret.top,
            right: caret.right.max(caret.left + 1),
            bottom: caret.bottom.max(caret.top + 1),
        };
        MonitorFromRect(&probe, MONITOR_DEFAULTTONEAREST)
    }
}

fn monitor_metrics(caret: &Rect) -> MonitorMetrics {
    let mut m = MonitorMetrics {
        dpi: 96,
        work: Rect::default(),
    };
    // SAFETY: Queries monitor DPI and work area into stack-owned `MonitorInfo`/`Rect` buffers.
    unsafe {
        let mon = monitor_for(caret);
        let mut dpi_x: UINT = 96;
        let mut dpi_y: UINT = 96;
        if !mon.is_null()
            && succeeded(GetDpiForMonitor(
                mon,
                MDT_EFFECTIVE_DPI,
                &mut dpi_x,
                &mut dpi_y,
            ))
            && dpi_x >= 72
        {
            m.dpi = dpi_x;
        }
        let mut mi = MonitorInfo {
            cb_size: std::mem::size_of::<MonitorInfo>() as DWORD,
            ..MonitorInfo::default()
        };
        if !mon.is_null() && GetMonitorInfoW(mon, &mut mi) != 0 {
            m.work = mi.rc_work;
        } else {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                &mut m.work as *mut Rect as *mut c_void,
                0,
            );
        }
    }
    m
}

#[derive(Clone, Copy)]
struct Style {
    vertical: bool,
    picnic: bool,
    dpi: UINT,
    compact_scale: f32,
    scale: f32,
    font_px: f32,
    colors: Palette,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            vertical: false,
            picnic: false,
            dpi: 0,
            compact_scale: 1.0,
            scale: 1.0,
            font_px: 0.0,
            colors: Palette::default(),
        }
    }
}

type GetWindowBandFn = unsafe extern "system" fn(HWND, *mut DWORD) -> BOOL;
type CreateWindowInBandFn = unsafe extern "system" fn(
    DWORD,
    *const u16,
    *const u16,
    DWORD,
    i32,
    i32,
    i32,
    i32,
    HWND,
    HMENU,
    HINSTANCE,
    *mut c_void,
    DWORD,
) -> HWND;

fn load_user32_proc(name: &[u8]) -> *mut c_void {
    debug_assert!(name.last() == Some(&0));
    let user32 = to_wide_str("user32.dll");
    // SAFETY: `user32` is NUL-terminated UTF-16 and `name` is NUL-terminated ASCII.
    unsafe {
        let module = GetModuleHandleW(user32.as_ptr());
        if module.is_null() {
            ptr::null_mut()
        } else {
            GetProcAddress(module, name.as_ptr())
        }
    }
}

fn resolve_target_band_and_root() -> (u32, HWND) {
    // SAFETY: Queries read-only Win32 focus/foreground/ancestor APIs and dynamically resolves
    // `GetWindowBand` from `user32.dll`.
    unsafe {
        let mut target = GetFocus();
        if target.is_null() {
            target = GetForegroundWindow();
        }
        if target.is_null() {
            return (ZBID_DESKTOP, ptr::null_mut());
        }
        let root = GetAncestor(target, GA_ROOT);
        let host_root = if !root.is_null() { root } else { target };
        let proc = load_user32_proc(b"GetWindowBand\0");
        if proc.is_null() {
            return (ZBID_DESKTOP, host_root);
        }
        let get_window_band: GetWindowBandFn = std::mem::transmute(proc);
        let mut band: DWORD = 0;
        if get_window_band(host_root, &mut band) != 0 {
            (resolve_candidate_band(band), host_root)
        } else {
            (ZBID_DESKTOP, host_root)
        }
    }
}

fn same_ui_thread(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: Queries read-only thread IDs for the window and current thread.
    unsafe {
        let tid = GetWindowThreadProcessId(hwnd, ptr::null_mut());
        tid != 0 && tid == GetCurrentThreadId()
    }
}

struct Inner {
    hwnd: HWND,
    owner_hwnd: HWND,
    band_target: u32,
    style: Style,
    style_loaded: bool,
    layout: CandidateLayout,
    preedit_highlight: i32,
    cursor: i32,
    caret: Rect,
    word: String,
    wheel: i32,
    noticing: bool,
    pill_border: u32,
    expanded: ExpandedGridState,
    expanded_items: Vec<Candidate>,
    expanded_has_more: bool,
    last_highlighted: i32,
    last_page_size: i32,
    d2d: *mut ID2D1Factory,
    dwrite: *mut IDWriteFactory,
    format: *mut IDWriteTextFormat,
    target: *mut ID2D1DCRenderTarget,
    round: *mut ID2D1StrokeStyle,
    pig: *mut ID2D1Bitmap,
    format_px: f32,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            hwnd: ptr::null_mut(),
            owner_hwnd: ptr::null_mut(),
            band_target: ZBID_DESKTOP,
            style: Style::default(),
            style_loaded: false,
            layout: CandidateLayout::default(),
            preedit_highlight: -1,
            cursor: -1,
            caret: Rect::default(),
            word: String::new(),
            wheel: 0,
            noticing: false,
            pill_border: 0,
            expanded: ExpandedGridState::new(),
            expanded_items: Vec::new(),
            expanded_has_more: false,
            last_highlighted: -1,
            last_page_size: 6,
            d2d: ptr::null_mut(),
            dwrite: ptr::null_mut(),
            format: ptr::null_mut(),
            target: ptr::null_mut(),
            round: ptr::null_mut(),
            pig: ptr::null_mut(),
            format_px: 0.0,
        }
    }
}

impl Inner {
    fn ensure_window(&mut self, owner_ptr: *const CandidateWindow) -> bool {
        let (target_band, host_root) = resolve_target_band_and_root();
        let desired_owner =
            if target_band > ZBID_DESKTOP && !host_root.is_null() && same_ui_thread(host_root) {
                host_root
            } else {
                ptr::null_mut()
            };
        // SAFETY: `IsWindow` safely validates whether a previously created HWND is still alive.
        let hwnd_alive = !self.hwnd.is_null() && unsafe { IsWindow(self.hwnd) != 0 };
        if hwnd_alive
            && self.band_target == target_band
            && (self.owner_hwnd.is_null() || self.owner_hwnd == desired_owner)
        {
            return true;
        }
        // SAFETY: Registers the candidate popup class and creates a layered no-activate popup
        // window whose `GWLP_USERDATA` points to the heap-boxed `CandidateWindow` (cleared before
        // destruction, in `WM_NCDESTROY`, and in `Drop`).
        unsafe {
            if !self.hwnd.is_null() {
                if hwnd_alive {
                    KillTimer(self.hwnd, K_NOTICE_TIMER);
                    SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                    DestroyWindow(self.hwnd);
                }
                self.hwnd = ptr::null_mut();
                self.owner_hwnd = ptr::null_mut();
                self.band_target = ZBID_DESKTOP;
                self.discard_device_resources();
            }
            let wc = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as UINT,
                lpfn_wnd_proc: Some(CandidateWindow::wnd_proc),
                h_instance: dll_instance(),
                h_cursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                lpsz_class_name: K_WINDOW_CLASS_W.as_ptr(),
                ..WndClassExW::default()
            };
            RegisterClassExW(&wc);
            let empty_w = [0u16; 1];
            let ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            let mut created_owner: HWND = ptr::null_mut();
            if target_band > ZBID_DESKTOP {
                let proc = load_user32_proc(b"CreateWindowInBand\0");
                if !proc.is_null() {
                    let create_in_band: CreateWindowInBandFn = std::mem::transmute(proc);
                    let h = create_in_band(
                        ex_style,
                        K_WINDOW_CLASS_W.as_ptr(),
                        empty_w.as_ptr(),
                        WS_POPUP,
                        0,
                        0,
                        0,
                        0,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        dll_instance(),
                        ptr::null_mut(),
                        target_band,
                    );
                    if !h.is_null() {
                        self.hwnd = h;
                    }
                }
            }
            if self.hwnd.is_null() {
                // Keep normal desktop windows unowned; only fall back to owning to `host_root`
                // for elevated-band hosts on the exact same UI thread when `CreateWindowInBand` fails.
                let owner = desired_owner;
                self.hwnd = CreateWindowExW(
                    ex_style,
                    K_WINDOW_CLASS_W.as_ptr(),
                    empty_w.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    owner,
                    ptr::null_mut(),
                    dll_instance(),
                    ptr::null_mut(),
                );
                if !self.hwnd.is_null() {
                    created_owner = owner;
                }
            }
            if self.hwnd.is_null() {
                return false;
            }
            self.owner_hwnd = created_owner;
            self.band_target = target_band;
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, owner_ptr as isize);
            true
        }
    }

    fn ensure_graphics(&mut self) -> bool {
        // SAFETY: Lazily initializes COM Direct2D/DirectWrite factories, stroke style, and DC
        // render target owned by `Inner` and released in `discard_device_resources` / `Drop`.
        unsafe {
            if self.d2d.is_null() {
                let mut d2d_raw: *mut c_void = ptr::null_mut();
                if failed(D2D1CreateFactory(
                    D2D1_FACTORY_TYPE_SINGLE_THREADED,
                    &IID_ID2D1_FACTORY,
                    ptr::null(),
                    &mut d2d_raw,
                )) || d2d_raw.is_null()
                {
                    com_release(d2d_raw as *mut IUnknown);
                    return false;
                }
                self.d2d = d2d_raw as *mut ID2D1Factory;
            }
            if self.dwrite.is_null() {
                let mut dw_raw: *mut c_void = ptr::null_mut();
                if failed(DWriteCreateFactory(
                    DWRITE_FACTORY_TYPE_SHARED,
                    &IID_IDWRITE_FACTORY,
                    &mut dw_raw,
                )) || dw_raw.is_null()
                {
                    com_release(dw_raw as *mut IUnknown);
                    return false;
                }
                self.dwrite = dw_raw as *mut IDWriteFactory;
            }
            if self.round.is_null() {
                let round_props = D2D1StrokeStyleProperties {
                    start_cap: D2D1_CAP_STYLE_ROUND,
                    end_cap: D2D1_CAP_STYLE_ROUND,
                    dash_cap: D2D1_CAP_STYLE_ROUND,
                    line_join: 0,
                    miter_limit: 10.0,
                    dash_style: 0,
                    dash_offset: 0.0,
                };
                if failed(ID2D1Factory::create_stroke_style(
                    self.d2d,
                    &round_props,
                    &mut self.round,
                )) || self.round.is_null()
                {
                    com_release(self.round);
                    self.round = ptr::null_mut();
                    return false;
                }
            }
            if self.target.is_null() {
                let props = D2D1RenderTargetProperties {
                    r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                    pixel_format: D2D1PixelFormat {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alpha_mode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpi_x: 96.0,
                    dpi_y: 96.0,
                    usage: 0,
                    min_level: 0,
                };
                if failed(ID2D1Factory::create_dc_render_target(
                    self.d2d,
                    &props,
                    &mut self.target,
                )) || self.target.is_null()
                {
                    com_release(self.target);
                    self.target = ptr::null_mut();
                    return false;
                }
            }
            true
        }
    }

    fn discard_device_resources(&mut self) {
        // SAFETY: Releases device-dependent COM resources owned by `Inner` and nulls them out.
        unsafe {
            com_release(self.pig);
            self.pig = ptr::null_mut();
            com_release(self.target);
            self.target = ptr::null_mut();
        }
    }

    fn create(&mut self, owner_ptr: *const CandidateWindow) -> bool {
        self.ensure_window(owner_ptr) && self.ensure_graphics()
    }

    fn monitor_scale_changed(&self, dpi: UINT, work: &Rect) -> bool {
        let target_dpi = if dpi >= 72 { dpi } else { 96 };
        let probe = resolve_candidate_scale(DEFAULT_FONT_SIZE, target_dpi, to_rect_i(work));
        target_dpi != self.style.dpi
            || (probe.compact_scale - self.style.compact_scale).abs() > 1e-3
    }

    fn load_style(&mut self, dpi: UINT, work: &Rect) {
        let s = read_settings();
        let safe_dpi = if dpi >= 72 { dpi } else { 96 };
        let rs = resolve_candidate_scale(s.font_size, safe_dpi, to_rect_i(work));
        self.style.vertical = s.vertical;
        self.style.picnic = s.picnic;
        self.style.dpi = safe_dpi;
        self.style.compact_scale = rs.compact_scale;
        self.style.scale = rs.layout_scale;
        self.style.font_px = rs.font_px;
        self.style.colors = if s.picnic {
            picnic_palette()
        } else {
            system_palette(&system_colors())
        };
        if !self.format.is_null() && self.format_px != self.style.font_px {
            // SAFETY: Releases the previous `IDWriteTextFormat` owned by `Inner`.
            unsafe { com_release(self.format) };
            self.format = ptr::null_mut();
        }
        if self.format.is_null() && !self.dwrite.is_null() {
            let font_w = to_wide_str(K_FONT);
            let locale_w = [0u16; 1];
            // SAFETY: `self.dwrite` is a valid `IDWriteFactory`, and `font_w`/`locale_w` are NUL-terminated UTF-16.
            let fmt_hr = unsafe {
                IDWriteFactory::create_text_format(
                    self.dwrite,
                    font_w.as_ptr(),
                    ptr::null_mut(),
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    self.style.font_px,
                    locale_w.as_ptr(),
                    &mut self.format,
                )
            };
            if succeeded(fmt_hr) && !self.format.is_null() {
                // SAFETY: `self.format` was just created and verified non-null.
                unsafe {
                    IDWriteTextFormat::set_word_wrapping(self.format, DWRITE_WORD_WRAPPING_NO_WRAP);
                }
                self.format_px = self.style.font_px;
            }
        }
        self.style_loaded = true;
    }

    unsafe fn text_layout_w(
        dwrite: *mut IDWriteFactory,
        format: *mut IDWriteTextFormat,
        text_w: &[u16],
        max_width: f32,
        ellipsis: bool,
    ) -> *mut IDWriteTextLayout {
        if dwrite.is_null() || format.is_null() {
            return ptr::null_mut();
        }
        let mut layout: *mut IDWriteTextLayout = ptr::null_mut();
        if succeeded(IDWriteFactory::create_text_layout(
            dwrite,
            text_w.as_ptr(),
            text_w.len() as u32,
            format,
            max_width,
            1e5,
            &mut layout,
        )) && !layout.is_null()
            && ellipsis
        {
            IDWriteTextLayout::set_word_wrapping(layout, DWRITE_WORD_WRAPPING_NO_WRAP);
            let mut sign: *mut c_void = ptr::null_mut();
            if succeeded(IDWriteFactory::create_ellipsis_trimming_sign(
                dwrite, format, &mut sign,
            )) && !sign.is_null()
            {
                let trimming = DWriteTrimming {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiter_count: 0,
                };
                IDWriteTextLayout::set_trimming(layout, &trimming, sign);
                com_release(sign as *mut IUnknown);
            }
        }
        layout
    }

    unsafe fn measure_raw(
        dwrite: *mut IDWriteFactory,
        format: *mut IDWriteTextFormat,
        text: &str,
        x: f32,
        y: f32,
    ) -> LayoutBox {
        let mut m = DWriteTextMetrics::default();
        let w = to_wide_units(text);
        let tl = Self::text_layout_w(dwrite, format, &w, 1e5, false);
        if !tl.is_null() {
            IDWriteTextLayout::get_metrics(tl, &mut m);
            com_release(tl);
        }
        LayoutBox::new(
            x,
            y,
            x + m.width_including_trailing_whitespace.ceil(),
            y + m.height.ceil(),
        )
    }

    fn run_layout(&mut self, work: &Rect) {
        let dwrite = self.dwrite;
        let format = self.format;
        self.layout.vertical = self.style.vertical;
        self.layout.picnic = self.style.picnic;
        self.layout.scale = self.style.scale;
        self.layout.dpi_scale = if self.style.dpi >= 72 {
            self.style.dpi as f32 / 96.0
        } else {
            1.0
        };
        self.layout.max_width = (work.right - work.left).max(1) as f32;
        self.layout.max_height = (work.bottom - work.top).max(1) as f32;
        self.layout.run(|text, x, y| {
            // SAFETY: `dwrite` and `format` remain owned and valid throughout `run_layout`.
            unsafe { Self::measure_raw(dwrite, format, text, x, y) }
        });
    }

    fn update_active_row(&mut self, cursor: i32) {
        let dwrite = self.dwrite;
        let format = self.format;
        self.layout.update_active_row(cursor, |text, x, y| {
            // SAFETY: `dwrite` and `format` remain owned and valid throughout `update_active_row`.
            unsafe { Self::measure_raw(dwrite, format, text, x, y) }
        });
    }

    fn pig(&mut self) -> *mut ID2D1Bitmap {
        if !self.pig.is_null() {
            return self.pig;
        }
        // SAFETY: Loads the embedded `IDR_PIG` PNG resource from `dll_instance()`, decodes it
        // via WIC into a Direct2D bitmap bound to `self.target`, and releases all temporary COM objects.
        unsafe {
            let res = FindResourceW(dll_instance(), make_int_resource(IDR_PIG), RT_RCDATA);
            if res.is_null() {
                return ptr::null_mut();
            }
            let data = LoadResource(dll_instance(), res);
            if data.is_null() {
                return ptr::null_mut();
            }
            let ptr_data = LockResource(data) as *const u8;
            let size = SizeofResource(dll_instance(), res);
            if ptr_data.is_null() || size == 0 {
                return ptr::null_mut();
            }
            let stream = SHCreateMemStream(ptr_data, size);
            let mut wic_raw: *mut c_void = ptr::null_mut();
            let mut decoder: *mut IWICBitmapDecoder = ptr::null_mut();
            let mut frame: *mut c_void = ptr::null_mut();
            let mut converter: *mut IWICFormatConverter = ptr::null_mut();
            if !stream.is_null()
                && succeeded(CoCreateInstance(
                    &CLSID_WIC_IMAGING_FACTORY,
                    ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_IWIC_IMAGING_FACTORY,
                    &mut wic_raw,
                ))
                && !wic_raw.is_null()
            {
                let wic = wic_raw as *mut IWICImagingFactory;
                if succeeded(IWICImagingFactory::create_decoder_from_stream(
                    wic,
                    stream,
                    WIC_DECODE_METADATA_CACHE_ON_LOAD,
                    &mut decoder,
                )) && !decoder.is_null()
                    && succeeded(IWICBitmapDecoder::get_frame(decoder, 0, &mut frame))
                    && !frame.is_null()
                    && succeeded(IWICImagingFactory::create_format_converter(
                        wic,
                        &mut converter,
                    ))
                    && !converter.is_null()
                    && succeeded(IWICFormatConverter::initialize(
                        converter,
                        frame,
                        &GUID_WIC_PIXEL_FORMAT_32BPP_PBGRA,
                        WIC_BITMAP_DITHER_TYPE_NONE,
                        ptr::null_mut(),
                        0.0,
                        WIC_BITMAP_PALETTE_TYPE_CUSTOM,
                    ))
                {
                    ID2D1DCRenderTarget::create_bitmap_from_wic_bitmap(
                        self.target,
                        converter as *mut c_void,
                        &mut self.pig,
                    );
                }
            }
            com_release(converter);
            com_release(frame as *mut IUnknown);
            com_release(decoder);
            com_release(wic_raw as *mut IUnknown);
            com_release(stream as *mut IUnknown);
        }
        self.pig
    }

    fn trim_for_ellipsis(&self, text: &str, max_w: f32) -> Vec<u16> {
        let dwrite = self.dwrite;
        let format = self.format;
        let measure_w = |w: &[u16]| -> f32 {
            let mut m = DWriteTextMetrics::default();
            // SAFETY: `dwrite` and `format` are valid for `&self`; the temporary `IDWriteTextLayout`
            // is released immediately after reading metrics.
            unsafe {
                let tl = Self::text_layout_w(dwrite, format, w, 1e5, false);
                if !tl.is_null() {
                    IDWriteTextLayout::get_metrics(tl, &mut m);
                    com_release(tl);
                }
            }
            m.width_including_trailing_whitespace
        };

        let t = to_wide_units(text);
        if measure_w(&t) <= max_w + 0.5 {
            return t;
        }
        let ellipsis = [0x2026u16];
        if measure_w(&ellipsis) > max_w + 0.5 {
            return Vec::new();
        }
        let mut bounds = vec![0usize];
        // SAFETY: Queries DirectWrite cluster metrics for `&t` and releases the temporary layout.
        unsafe {
            let full = Self::text_layout_w(dwrite, format, &t, 1e5, false);
            if !full.is_null() {
                let mut count: u32 = 0;
                IDWriteTextLayout::get_cluster_metrics(full, ptr::null_mut(), 0, &mut count);
                if count > 0 {
                    let mut clusters = vec![DWriteClusterMetrics::default(); count as usize];
                    if succeeded(IDWriteTextLayout::get_cluster_metrics(
                        full,
                        clusters.as_mut_ptr(),
                        count,
                        &mut count,
                    )) {
                        let mut pos = 0usize;
                        for c in clusters.iter().take(count as usize) {
                            if pos >= t.len() {
                                break;
                            }
                            pos = (pos + c.length as usize).min(t.len());
                            if pos > *bounds.last().unwrap() {
                                bounds.push(pos);
                            }
                        }
                    }
                }
                com_release(full);
            }
        }
        if *bounds.last().unwrap() < t.len() {
            bounds.truncate(1);
            let mut i = 0usize;
            while i < t.len() {
                let step =
                    if i + 1 < t.len() && is_high_surrogate(t[i]) && is_low_surrogate(t[i + 1]) {
                        2
                    } else {
                        1
                    };
                i += step;
                bounds.push(i);
            }
        }

        let mut lo = 0usize;
        let mut hi = bounds.len() - 1;
        let mut cand = Vec::with_capacity(t.len() + 1);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            cand.clear();
            cand.extend_from_slice(&t[..bounds[mid]]);
            cand.push(0x2026);
            if measure_w(&cand) <= max_w + 0.5 {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let mut prefix = t[..bounds[lo]].to_vec();
        while let Some(&back) = prefix.last() {
            if matches!(back, 0x0020 | 0x0009 | 0x002D | 0x2010 | 0x2013 | 0x2014) {
                prefix.pop();
            } else {
                break;
            }
        }
        prefix.push(0x2026);
        prefix
    }

    fn draw(&mut self) {
        let w = self.layout.width.ceil() as i32;
        let h = self.layout.height.ceil() as i32;
        if self.hwnd.is_null() || w <= 0 || h <= 0 {
            return;
        }
        for attempt in 0..2 {
            if !self.ensure_graphics() {
                return;
            }
            // Lazily load pig bitmap before borrowing self.layout.
            let pig_bmp = if !self.layout.pig_box.is_empty() {
                self.pig()
            } else {
                ptr::null_mut()
            };

            let mut retry_recreate = false;
            // SAFETY: Creates a 32-bit premultiplied DIB section, binds `self.target` to render the
            // candidate card into it, pushes it via `UpdateLayeredWindow` on success, and cleans up
            // all GDI/COM objects.
            unsafe {
                let bi = BitmapInfo {
                    bmi_header: BitmapInfoHeader {
                        bi_size: std::mem::size_of::<BitmapInfoHeader>() as DWORD,
                        bi_width: w,
                        bi_height: -h,
                        bi_planes: 1,
                        bi_bit_count: 32,
                        bi_compression: BI_RGB,
                        ..BitmapInfoHeader::default()
                    },
                    bmi_colors: [0],
                };
                let mut bits: *mut c_void = ptr::null_mut();
                let screen = GetDC(ptr::null_mut());
                let dc = if !screen.is_null() {
                    CreateCompatibleDC(screen)
                } else {
                    ptr::null_mut()
                };
                let bitmap = if !dc.is_null() {
                    CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0)
                } else {
                    ptr::null_mut()
                };
                let old = if !bitmap.is_null() {
                    SelectObject(dc, bitmap)
                } else {
                    ptr::null_mut()
                };
                let all = Rect {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                };

                let mut drawn_ok = false;
                if !bitmap.is_null() && !old.is_null() {
                    let bind_hr = ID2D1DCRenderTarget::bind_dc(self.target, dc, &all);
                    if bind_hr == D2DERR_RECREATE_TARGET {
                        self.discard_device_resources();
                        retry_recreate = attempt == 0;
                    } else if succeeded(bind_hr) {
                        let s = self.style.scale;
                        let base_border = if self.style.picnic {
                            K_PICNIC_BORDER
                        } else {
                            K_SYSTEM_BORDER
                        };
                        let border = (base_border * s).round().max(1.0);
                        let pad = hilite_padding(s);
                        let mut brush: *mut ID2D1SolidColorBrush = ptr::null_mut();
                        ID2D1DCRenderTarget::begin_draw(self.target);
                        let clear = D2D1ColorF::from_rgb(0, 0.0);
                        ID2D1DCRenderTarget::clear(self.target, &clear);
                        let back_c = D2D1ColorF::from_rgb(self.style.colors.back, 1.0);
                        ID2D1DCRenderTarget::create_solid_color_brush(
                            self.target,
                            &back_c,
                            &mut brush,
                        );

                        let brush_ok = !brush.is_null();
                        if brush_ok {
                            let target = self.target;
                            let round_stroke = self.round;
                            let set_color = |rgb: u32| {
                                let c = D2D1ColorF::from_rgb(rgb, 1.0);
                                ID2D1SolidColorBrush::set_color(brush, &c);
                            };
                            let fill_pill = |b: &LayoutBox, inflate: f32, radius: f32, rgb: u32| {
                                set_color(rgb);
                                let rr = D2D1RoundedRect {
                                    rect: D2D1RectF {
                                        left: b.l - inflate,
                                        top: b.t - inflate,
                                        right: b.r + inflate,
                                        bottom: b.b + inflate,
                                    },
                                    radius_x: radius,
                                    radius_y: radius,
                                };
                                ID2D1DCRenderTarget::fill_rounded_rectangle(target, &rr, brush);
                            };
                            let draw_text = |t: &str, b: &LayoutBox, rgb: u32, constrain: bool| {
                                if constrain && b.is_empty() {
                                    return;
                                }
                                let w_units = if constrain {
                                    let trimmed = self.trim_for_ellipsis(t, (b.r - b.l).max(0.0));
                                    if trimmed.is_empty() {
                                        return;
                                    }
                                    trimmed
                                } else {
                                    to_wide_units(t)
                                };
                                let tl = if constrain {
                                    Self::text_layout_w(
                                        self.dwrite,
                                        self.format,
                                        &w_units,
                                        (b.r - b.l).max(0.0),
                                        true,
                                    )
                                } else {
                                    Self::text_layout_w(
                                        self.dwrite,
                                        self.format,
                                        &w_units,
                                        1e5,
                                        false,
                                    )
                                };
                                if tl.is_null() {
                                    return;
                                }
                                set_color(rgb);
                                let opts = if constrain {
                                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT
                                        | D2D1_DRAW_TEXT_OPTIONS_CLIP
                                } else {
                                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT
                                };
                                ID2D1DCRenderTarget::draw_text_layout(
                                    target,
                                    D2D1Point2F { x: b.l, y: b.t },
                                    tl,
                                    brush,
                                    opts,
                                );
                                com_release(tl);
                            };

                            // Card and border
                            let card = D2D1RoundedRect {
                                rect: D2D1RectF {
                                    left: border / 2.0,
                                    top: border / 2.0,
                                    right: self.layout.width - border / 2.0,
                                    bottom: self.layout.height - border / 2.0,
                                },
                                radius_x: K_CORNER_RADIUS * s,
                                radius_y: K_CORNER_RADIUS * s,
                            };
                            set_color(self.style.colors.back);
                            ID2D1DCRenderTarget::fill_rounded_rectangle(target, &card, brush);
                            set_color(if self.pill_border != 0 {
                                self.pill_border
                            } else {
                                self.style.colors.border
                            });
                            ID2D1DCRenderTarget::draw_rounded_rectangle(
                                target,
                                &card,
                                brush,
                                border,
                                ptr::null_mut(),
                            );

                            // Preedit row
                            for (i, seg) in self.layout.preedit.iter().enumerate() {
                                let hi = i as i32 == self.preedit_highlight;
                                if hi {
                                    fill_pill(
                                        &self.layout.preedit_boxes[i],
                                        pad,
                                        K_ROUND_CORNER * s,
                                        self.style.colors.hilite_back,
                                    );
                                }
                                draw_text(
                                    seg,
                                    &self.layout.preedit_boxes[i],
                                    if hi {
                                        self.style.colors.hilite_text
                                    } else {
                                        self.style.colors.text
                                    },
                                    false,
                                );
                            }
                            if !self.layout.aux.is_empty() {
                                draw_text(
                                    &self.layout.aux,
                                    &self.layout.aux_box,
                                    self.style.colors.text,
                                    true,
                                );
                            }
                            if !self.layout.divider_box.is_empty() {
                                let div_c = D2D1ColorF::from_rgb(
                                    self.style.colors.text,
                                    if self.style.picnic { 0.20 } else { 0.16 },
                                );
                                ID2D1SolidColorBrush::set_color(brush, &div_c);
                                let dr = D2D1RectF {
                                    left: self.layout.divider_box.l,
                                    top: self.layout.divider_box.t,
                                    right: self.layout.divider_box.r,
                                    bottom: self.layout.divider_box.b,
                                };
                                ID2D1DCRenderTarget::fill_rectangle(target, &dr, brush);
                            }

                            // Candidates
                            for (i, c) in self.layout.cells.iter().enumerate() {
                                let hi = i as i32 == self.cursor;
                                if hi {
                                    let hb = self.layout.highlight_box(i);
                                    fill_pill(
                                        &hb,
                                        pad,
                                        K_ROUND_CORNER * s,
                                        self.style.colors.cand_hilite_back,
                                    );
                                }
                                let fg = if hi {
                                    self.style.colors.cand_hilite_text
                                } else {
                                    self.style.colors.cand_text
                                };
                                let label_fg = if self.layout.expanded && !hi {
                                    self.style.colors.comment
                                } else {
                                    fg
                                };
                                if !c.label.is_empty() {
                                    draw_text(&c.label, &c.label_box, label_fg, false);
                                }
                                draw_text(&c.text, &c.text_box, fg, c.ellipsize_text);
                                let dot = c.marker_box(self.layout.scale);
                                if !dot.is_empty() {
                                    let color = if hi { fg } else { self.style.colors.learned };
                                    fill_pill(&dot, 0.0, (dot.r - dot.l) * 0.5, color);
                                }
                                if !c.comment.is_empty() && !c.comment_box.is_empty() {
                                    draw_text(
                                        &c.comment,
                                        &c.comment_box,
                                        if hi { fg } else { self.style.colors.comment },
                                        c.ellipsize_comment,
                                    );
                                }
                            }

                            // Page arrows
                            let draw_chevron = |b: &LayoutBox, right: bool, there: bool| {
                                if b.is_empty() {
                                    return;
                                }
                                let half = ((b.b - b.t) * K_CHEVRON_HEIGHT / 2.0).round();
                                let cx = (b.l + b.r) / 2.0;
                                let cy = (b.t + b.b) / 2.0;
                                let dx = (half / 2.0) * if right { 1.0 } else { -1.0 };
                                set_color(if there {
                                    self.style.colors.text
                                } else {
                                    self.style.colors.faint
                                });
                                let stroke = (self.style.font_px * K_CHEVRON_STROKE).max(1.5);
                                ID2D1DCRenderTarget::draw_line(
                                    target,
                                    D2D1Point2F {
                                        x: cx - dx,
                                        y: cy - half,
                                    },
                                    D2D1Point2F { x: cx + dx, y: cy },
                                    brush,
                                    stroke,
                                    round_stroke,
                                );
                                ID2D1DCRenderTarget::draw_line(
                                    target,
                                    D2D1Point2F { x: cx + dx, y: cy },
                                    D2D1Point2F {
                                        x: cx - dx,
                                        y: cy + half,
                                    },
                                    brush,
                                    stroke,
                                    round_stroke,
                                );
                            };
                            draw_chevron(&self.layout.prev_box, false, self.layout.has_prev);
                            draw_chevron(&self.layout.next_box, true, self.layout.has_next);

                            // Expand / collapse chevron
                            if !self.layout.expand_box.is_empty() {
                                let b = &self.layout.expand_box;
                                let half = ((b.b - b.t) * K_CHEVRON_HEIGHT / 2.0).round();
                                let cx = (b.l + b.r) / 2.0;
                                let cy = (b.t + b.b) / 2.0;
                                let dy =
                                    (half / 2.0) * if self.layout.expanded { -1.0 } else { 1.0 };
                                set_color(self.style.colors.text);
                                let stroke = (self.style.font_px * K_CHEVRON_STROKE).max(1.5);
                                ID2D1DCRenderTarget::draw_line(
                                    target,
                                    D2D1Point2F {
                                        x: cx - half,
                                        y: cy - dy,
                                    },
                                    D2D1Point2F { x: cx, y: cy + dy },
                                    brush,
                                    stroke,
                                    round_stroke,
                                );
                                ID2D1DCRenderTarget::draw_line(
                                    target,
                                    D2D1Point2F { x: cx, y: cy + dy },
                                    D2D1Point2F {
                                        x: cx + half,
                                        y: cy - dy,
                                    },
                                    brush,
                                    stroke,
                                    round_stroke,
                                );
                            }

                            // Picnic pig
                            if !self.layout.pig_box.is_empty() && !pig_bmp.is_null() {
                                let dest = D2D1RectF {
                                    left: self.layout.pig_box.l,
                                    top: self.layout.pig_box.t,
                                    right: self.layout.pig_box.r,
                                    bottom: self.layout.pig_box.b,
                                };
                                ID2D1DCRenderTarget::draw_bitmap(
                                    target,
                                    pig_bmp,
                                    &dest,
                                    1.0,
                                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                );
                            }
                            com_release(brush);
                        }

                        let end_hr = ID2D1DCRenderTarget::end_draw(self.target);
                        if end_hr == D2DERR_RECREATE_TARGET {
                            self.discard_device_resources();
                            retry_recreate = attempt == 0;
                        } else if succeeded(end_hr) && brush_ok {
                            drawn_ok = true;
                        }
                    }
                }

                if drawn_ok {
                    let mut r = Rect::default();
                    GetWindowRect(self.hwnd, &mut r);
                    let src = Point { x: 0, y: 0 };
                    let pos = Point {
                        x: r.left,
                        y: r.top,
                    };
                    let size = Size { cx: w, cy: h };
                    let blend = BlendFunction {
                        blend_op: AC_SRC_OVER,
                        blend_flags: 0,
                        source_constant_alpha: 255,
                        alpha_format: AC_SRC_ALPHA,
                    };
                    UpdateLayeredWindow(
                        self.hwnd, screen, &pos, &size, dc, &src, 0, &blend, ULW_ALPHA,
                    );
                }
                if !old.is_null() {
                    SelectObject(dc, old);
                }
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                if !dc.is_null() {
                    DeleteDC(dc);
                }
                if !screen.is_null() {
                    ReleaseDC(ptr::null_mut(), screen);
                }
            }
            if !retry_recreate {
                break;
            }
        }
    }

    fn place_args(&self, caret: &Rect, work: &Rect) -> (HWND, i32, i32, i32, i32) {
        let w = self.layout.width.ceil() as i32;
        let h = self.layout.height.ceil() as i32;
        let x = caret.left.clamp(work.left, work.left.max(work.right - w));
        let mut y = caret.bottom;
        if y + h > work.bottom {
            y = caret.top - h;
        }
        y = y.clamp(work.top, work.top.max(work.bottom - h));
        (self.hwnd, x, y, w, h)
    }

    fn expanded_metrics(&self) -> ExpandedGridMetrics {
        ExpandedGridMetrics {
            visible_count: self.layout.cells.len() as i32,
            grid_cols: self.layout.grid_cols,
            rows: self
                .layout
                .rows
                .iter()
                .map(|r| ExpandedRow {
                    start: r.start,
                    end: r.end,
                })
                .collect(),
            cell_center_x: self
                .layout
                .cells
                .iter()
                .map(|c| (c.all.l + c.all.r) * 0.5)
                .collect(),
        }
    }

    fn collapse_inner(&mut self, clear_swallow: bool) {
        self.expanded.collapse(!clear_swallow);
        self.expanded_items.clear();
        self.expanded_has_more = false;
    }
}

pub struct CandidateWindow {
    service: *const TextService,
    inner: RefCell<Inner>,
}

impl CandidateWindow {
    pub fn new(service: *const TextService) -> Rc<Self> {
        Rc::new(Self {
            service,
            inner: RefCell::new(Inner::default()),
        })
    }

    pub(crate) fn destroy_window(&self) {
        let mut g = self.inner.borrow_mut();
        // SAFETY: Clears `GWLP_USERDATA`, destroys the popup HWND if alive, and releases device resources.
        unsafe {
            if !g.hwnd.is_null() {
                if IsWindow(g.hwnd) != 0 {
                    KillTimer(g.hwnd, K_NOTICE_TIMER);
                    SetWindowLongPtrW(g.hwnd, GWLP_USERDATA, 0);
                    DestroyWindow(g.hwnd);
                }
                g.hwnd = ptr::null_mut();
                g.owner_hwnd = ptr::null_mut();
                g.band_target = ZBID_DESKTOP;
                g.discard_device_resources();
            }
        }
    }

    unsafe fn service(&self) -> &TextService {
        &*self.service
    }

    pub fn noticing(&self) -> bool {
        self.inner.borrow().noticing
    }

    pub fn has_expanded_key(&self) -> bool {
        let g = self.inner.borrow();
        g.expanded.active() || g.expanded.has_swallowed()
    }

    pub fn expanded_page_start(&self) -> i32 {
        self.inner.borrow().expanded.page_start()
    }

    pub fn expanded_fetch_count(&self) -> i32 {
        self.inner.borrow().expanded.fetch_count()
    }

    pub fn collapse(&self, clear_swallow: bool) {
        self.inner.borrow_mut().collapse_inner(clear_swallow);
    }

    pub fn hide(&self) {
        self.hide_window(true);
        // SAFETY: `self.service` outlives `CandidateWindow` (owned by `TextService`).
        unsafe { self.service().end_ui_element() };
    }

    pub(crate) fn hide_visual(&self) {
        self.hide_window(false);
    }

    pub(crate) fn show_visual_only(&self, reply: &Reply, preedit_row: bool, caret: &Rect) {
        self.show_impl(reply, preedit_row, caret, false);
    }

    fn hide_window(&self, clear_swallow: bool) {
        let hwnd = {
            let mut g = self.inner.borrow_mut();
            g.collapse_inner(clear_swallow);
            g.noticing = false;
            g.word.clear();
            g.wheel = 0;
            g.hwnd
        };
        if !hwnd.is_null() {
            // SAFETY: `hwnd` is owned by `self` and lives on the UI thread.
            unsafe {
                KillTimer(hwnd, K_NOTICE_TIMER);
                ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    pub fn show(&self, reply: &Reply, preedit_row: bool, caret: &Rect) {
        self.show_impl(reply, preedit_row, caret, true);
    }

    fn show_impl(&self, reply: &Reply, preedit_row: bool, caret: &Rect, notify_ui_element: bool) {
        let self_ptr = self as *const Self;
        let mut fetch_expanded: Option<(i32, i32)> = None;
        let mut hide_empty = false;
        let mut show_args: Option<(HWND, i32, i32, i32, i32)> = None;

        // Publish candidates to `ITfUIElementMgr` BEFORE creating native HWND/D2D resources so
        // UI-less hosts still receive candidates even if native graphics initialization fails.
        if notify_ui_element {
            let items: Vec<String> = reply.page.items.iter().map(|c| c.text.clone()).collect();
            let expanded_active = self.inner.borrow().expanded.active();
            if !expanded_active {
                if !items.is_empty() {
                    // SAFETY: `self.service` outlives `CandidateWindow` (and defers drop during callback).
                    let show_self = unsafe {
                        self.service()
                            .update_ui_element_items(items, reply.page.cursor)
                    };
                    if !show_self {
                        self.hide_window(false);
                        return;
                    }
                } else {
                    // Clear stale candidates in an active UI-less host without ending host ownership.
                    // SAFETY: `self.service` outlives active `CandidateWindow` usage.
                    let show_self = unsafe { self.service().clear_ui_element_items() };
                    if !show_self {
                        self.hide_window(false);
                        return;
                    }
                }
            }
        }

        {
            let _screen = ScreenPixels::enter();
            let mut g = self.inner.borrow_mut();
            g.pill_border = 0;
            if reply.page_size > 0 {
                g.last_page_size = reply.page_size;
            }
            g.last_highlighted = reply.highlighted;

            let mut segments = Vec::with_capacity(reply.preedit.segments.len());
            let mut highlight = -1i32;
            for seg in &reply.preedit.segments {
                if seg.highlight {
                    highlight = segments.len() as i32;
                }
                segments.push(seg.text.clone());
            }
            let w = page_word(
                &segments,
                highlight,
                matches!(reply.lang, Lang::Chinese | Lang::Wubi),
            );

            if g.expanded.active() {
                if !g.style.vertical && !reply.page.is_empty() && w == g.word {
                    g.caret = *caret;
                    fetch_expanded = Some((g.expanded.page_start(), g.expanded.fetch_count()));
                } else {
                    g.collapse_inner(false);
                }
            }

            if fetch_expanded.is_none() {
                g.layout.expanded = false;
                g.layout.max_rows = 0;
                g.layout.forced_cols = 0;
                g.layout.cursor = -1;
                g.layout.preedit.clear();
                g.preedit_highlight = -1;
                if preedit_row {
                    for seg in &reply.preedit.segments {
                        if seg.highlight {
                            g.preedit_highlight = g.layout.preedit.len() as i32;
                        }
                        g.layout.preedit.push(seg.text.clone());
                    }
                }
                g.layout.aux = reply.aux.clone();
                g.layout.cells.clear();
                for (i, item) in reply.page.items.iter().enumerate() {
                    let mut label = String::new();
                    if let Some(raw_lbl) = reply.page.labels.get(i) {
                        label = raw_lbl.trim_end_matches(' ').to_owned();
                        if !label.is_empty() && !label.ends_with('.') {
                            label.push('.');
                        }
                    }
                    g.layout.cells.push(LayoutCell::from_candidate(label, item));
                }
                g.layout.has_prev = reply.page.has_prev;
                g.layout.has_next = reply.page.has_next;
                g.cursor = reply.page.cursor;
                if g.layout.cells.is_empty()
                    && g.layout.preedit.is_empty()
                    && g.layout.aux.is_empty()
                {
                    hide_empty = true;
                } else if g.create(self_ptr) {
                    // SAFETY: `g.hwnd` was just verified created and owned by `self`.
                    unsafe { KillTimer(g.hwnd, K_NOTICE_TIMER) };
                    g.noticing = false;
                    // SAFETY: `g.hwnd` is a valid window handle owned by `self`.
                    let shown = unsafe { IsWindowVisible(g.hwnd) != 0 };
                    let mon = monitor_metrics(caret);
                    let rescaled = shown && g.monitor_scale_changed(mon.dpi, &mon.work);
                    if !g.style_loaded || !shown || rescaled {
                        g.load_style(mon.dpi, &mon.work);
                    }
                    g.layout.keep_width = if shown && !rescaled && w == g.word {
                        g.layout.width
                    } else {
                        0.0
                    };
                    g.word = w;
                    g.caret = *caret;
                    g.run_layout(&mon.work);
                    show_args = Some(g.place_args(caret, &mon.work));
                }
            }
        }

        if let Some((off, cnt)) = fetch_expanded {
            // SAFETY: `self.service` outlives `CandidateWindow` (owned by `TextService`).
            unsafe { self.service().fetch_expanded(off, cnt) };
            return;
        }
        if hide_empty {
            self.hide_window(false);
            if notify_ui_element {
                // SAFETY: `self.service` outlives `CandidateWindow` (owned by `TextService`).
                unsafe { self.service().end_ui_element() };
            }
            return;
        }
        if let Some((hwnd, x, y, w, h)) = show_args {
            // SAFETY: Re-check activation in case a reentrant host callback deactivated us.
            if !unsafe { self.service().is_activated() } {
                self.hide_window(false);
                return;
            }
            let _screen = ScreenPixels::enter();
            // SAFETY: `hwnd` is the valid popup window handle owned by `self`.
            unsafe {
                SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
            }
            self.inner.borrow_mut().draw();
            // SAFETY: `hwnd` is the valid popup window handle owned by `self`.
            unsafe {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }

    pub fn show_expanded(&self, reply: &Reply, preedit_row: bool, caret: &Rect) {
        let self_ptr = self as *const Self;
        let mut refetch_zero: Option<i32> = None;
        let mut ui_snapshot: Option<(Vec<String>, i32)> = None;
        let mut show_args: Option<(HWND, i32, i32, i32, i32)> = None;

        {
            let _screen = ScreenPixels::enter();
            let mut g = self.inner.borrow_mut();
            if !g.expanded.active() {
                return;
            }
            if reply.page_size > 0 {
                g.last_page_size = reply.page_size;
            }
            g.last_highlighted = reply.highlighted;
            if reply.page.items.is_empty() {
                if g.expanded.page_start() > 0 {
                    let locked = g.expanded.locked_width();
                    g.expanded.enter(0, 0, locked);
                    refetch_zero = Some(g.expanded.fetch_count());
                } else {
                    g.collapse_inner(false);
                }
            } else {
                g.expanded_items = reply.page.items.clone();
                g.expanded_has_more = reply.has_more;
                let fetched_len = g.expanded_items.len() as i32;
                let has_more = g.expanded_has_more;
                g.expanded.set_fetch_result(fetched_len, has_more);

                g.pill_border = 0;
                g.layout.expanded = true;
                g.layout.max_rows = EXPANDED_ROWS;
                g.layout.forced_cols = g.expanded.forced_cols();
                g.layout.cursor = g.expanded.cursor();
                g.layout.preedit.clear();
                g.preedit_highlight = -1;
                if preedit_row {
                    for seg in &reply.preedit.segments {
                        if seg.highlight {
                            g.preedit_highlight = g.layout.preedit.len() as i32;
                        }
                        g.layout.preedit.push(seg.text.clone());
                    }
                }
                g.layout.aux = reply.aux.clone();

                if g.create(self_ptr) {
                    // SAFETY: `g.hwnd` was just verified created and owned by `self`.
                    unsafe { KillTimer(g.hwnd, K_NOTICE_TIMER) };
                    g.noticing = false;
                    let mon = monitor_metrics(caret);
                    let mut aborted = false;
                    if !g.style_loaded || g.monitor_scale_changed(mon.dpi, &mon.work) {
                        let old_scale = if g.style.scale > 0.0 {
                            g.style.scale
                        } else {
                            1.0
                        };
                        g.load_style(mon.dpi, &mon.work);
                        if g.style.vertical {
                            g.collapse_inner(false);
                            aborted = true;
                        } else if old_scale > 0.0 && g.style.scale != old_scale {
                            let new_w = g.expanded.locked_width() * g.style.scale / old_scale;
                            g.expanded.set_locked_width(new_w);
                        }
                    }
                    if !aborted {
                        g.caret = *caret;
                        for _ in 0..8 {
                            g.layout.cells = g
                                .expanded_items
                                .iter()
                                .map(|item| LayoutCell::from_candidate("", item))
                                .collect();
                            g.layout.has_prev = g.expanded.has_prev();
                            g.layout.has_next = g.expanded_has_more;
                            g.layout.keep_width = g.expanded.locked_width();
                            g.run_layout(&mon.work);
                            let vis = g.layout.cells.len() as i32;
                            let trim = g.expanded.align_backward_trim(vis);
                            if trim <= 0 || trim >= g.expanded_items.len() as i32 {
                                break;
                            }
                            g.expanded_items.drain(0..trim as usize);
                        }
                        let metrics = g.expanded_metrics();
                        let cur = g.expanded.apply_metrics(&metrics);
                        g.cursor = cur;
                        g.update_active_row(cur);
                        let visible_items = g
                            .expanded_items
                            .iter()
                            .take(g.layout.cells.len())
                            .map(|c| c.text.clone())
                            .collect();
                        ui_snapshot = Some((visible_items, cur));
                        show_args = Some(g.place_args(caret, &mon.work));
                    }
                }
            }
        }

        if let Some(cnt) = refetch_zero {
            // SAFETY: `self.service` outlives `CandidateWindow` (owned by `TextService`).
            unsafe { self.service().fetch_expanded(0, cnt) };
            return;
        }
        if let Some((items, cur)) = ui_snapshot {
            // SAFETY: `self.service` outlives `CandidateWindow` (and defers drop during callback).
            let show_self = unsafe { self.service().update_ui_element_items(items, cur) };
            if !show_self {
                self.hide_window(false);
                return;
            }
        }
        if let Some((hwnd, x, y, w, h)) = show_args {
            let _screen = ScreenPixels::enter();
            // SAFETY: `hwnd` is the valid popup window handle owned by `self`.
            unsafe {
                SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
            }
            self.inner.borrow_mut().draw();
            // SAFETY: `hwnd` is the valid popup window handle owned by `self`.
            unsafe {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }

    pub fn handle_expanded_key(&self, key: &Key) -> ExpandedKeyResult {
        let (res, ui_snapshot) = {
            let mut g = self.inner.borrow_mut();
            if !g.expanded.active() && !g.expanded.has_swallowed() {
                return ExpandedKeyResult::default();
            }
            let metrics = g.expanded_metrics();
            let fallback = g.last_page_size.max(1);
            let res = g.expanded.handle_key(key, &metrics, fallback);
            let mut snap = None;
            if res.kind == ExpandedKeyKind::Redraw {
                let cur = g.expanded.cursor();
                g.cursor = cur;
                let items: Vec<String> = g
                    .expanded_items
                    .iter()
                    .take(g.layout.cells.len())
                    .map(|c| c.text.clone())
                    .collect();
                snap = Some((items, cur));
            } else if res.kind == ExpandedKeyKind::PassThrough
                && !key.release
                && !is_modifier(key.sym)
            {
                g.collapse_inner(false);
            }
            (res, snap)
        };
        if let Some((items, cur)) = ui_snapshot {
            // SAFETY: `self.service` outlives `CandidateWindow` (and defers drop during callback).
            let show_self = unsafe { self.service().update_ui_element_items(items, cur) };
            if show_self {
                let _screen = ScreenPixels::enter();
                let mut g = self.inner.borrow_mut();
                g.update_active_row(cur);
                g.draw();
            } else {
                self.hide_window(false);
            }
        }
        res
    }

    pub fn notice(&self, text: &str, icon: &str, caret: &Rect) {
        let self_ptr = self as *const Self;
        let show_args = {
            let _screen = ScreenPixels::enter();
            let mut g = self.inner.borrow_mut();
            g.collapse_inner(false);
            if text.is_empty() || !g.create(self_ptr) {
                return;
            }
            let mon = monitor_metrics(caret);
            g.load_style(mon.dpi, &mon.work);
            g.pill_border = if g.style.picnic {
                keycap::base(icon)
            } else {
                0
            };
            g.layout.expanded = false;
            g.layout.max_rows = 0;
            g.layout.forced_cols = 0;
            g.layout.cursor = -1;
            g.layout.preedit = vec![text.to_owned()];
            g.preedit_highlight = -1;
            g.layout.aux.clear();
            g.layout.cells.clear();
            g.layout.has_prev = false;
            g.layout.has_next = false;
            g.layout.keep_width = 0.0;
            g.word.clear();
            g.caret = *caret;
            g.run_layout(&mon.work);
            g.noticing = true;
            g.place_args(caret, &mon.work)
        };
        let (hwnd, x, y, w, h) = show_args;
        let _screen = ScreenPixels::enter();
        // SAFETY: `hwnd` is the valid popup window handle owned by `self`.
        unsafe {
            SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
        }
        self.inner.borrow_mut().draw();
        // SAFETY: `hwnd` is the valid popup window handle owned by `self`.
        unsafe {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetTimer(hwnd, K_NOTICE_TIMER, K_NOTICE_MS, None);
        }
    }

    fn rescale(&self, dpi: UINT) {
        let show_args = {
            let mut g = self.inner.borrow_mut();
            let caret = g.caret;
            let mon = monitor_metrics(&caret);
            let target_dpi = if dpi >= 72 { dpi } else { mon.dpi };
            if !g.monitor_scale_changed(target_dpi, &mon.work) {
                return;
            }
            let old_scale = if g.style.scale > 0.0 {
                g.style.scale
            } else {
                1.0
            };
            g.load_style(target_dpi, &mon.work);
            // SAFETY: `g.hwnd` is checked non-null before querying visibility.
            if g.hwnd.is_null() || unsafe { IsWindowVisible(g.hwnd) == 0 } {
                return;
            }
            if g.expanded.active() {
                if g.style.vertical {
                    g.collapse_inner(false);
                    return;
                }
                let new_w = g.expanded.locked_width() * g.style.scale / old_scale;
                g.expanded.set_locked_width(new_w);
                g.layout.cells = g
                    .expanded_items
                    .iter()
                    .map(|item| LayoutCell::from_candidate("", item))
                    .collect();
                g.layout.has_prev = g.expanded.has_prev();
                g.layout.has_next = g.expanded_has_more;
                g.layout.forced_cols = g.expanded.forced_cols();
                g.layout.keep_width = g.expanded.locked_width();
                g.run_layout(&mon.work);
                let metrics = g.expanded_metrics();
                let cur = g.expanded.apply_metrics(&metrics);
                g.cursor = cur;
                g.update_active_row(cur);
            } else {
                g.layout.keep_width = 0.0;
                g.run_layout(&mon.work);
            }
            g.place_args(&caret, &mon.work)
        };
        let (hwnd, x, y, w, h) = show_args;
        // SAFETY: `hwnd` is the valid popup window handle owned by `self`.
        unsafe {
            SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
        }
        self.inner.borrow_mut().draw();
    }

    fn page(&self, next: bool) {
        let action = {
            let mut g = self.inner.borrow_mut();
            if g.expanded.active() {
                let visible = g.layout.cells.len() as i32;
                let cols = g.layout.grid_cols;
                let fallback = g.last_page_size.max(1);
                let moved = if next {
                    g.expanded.page_next(visible, cols)
                } else {
                    g.expanded.page_prev(visible, fallback)
                };
                if moved {
                    Some((true, g.expanded.page_start(), g.expanded.fetch_count()))
                } else {
                    None
                }
            } else if (next && g.layout.has_next) || (!next && g.layout.has_prev) {
                Some((false, 0, 0))
            } else {
                None
            }
        };
        if let Some((is_expanded, start, count)) = action {
            // SAFETY: `self.service` outlives `CandidateWindow` (owned by `TextService`).
            unsafe {
                if is_expanded {
                    self.service().fetch_expanded(start, count);
                } else {
                    self.service().page(next);
                }
            }
        }
    }

    fn enter_expanded(&self) {
        let fetch = {
            let mut g = self.inner.borrow_mut();
            if g.style.vertical || g.layout.cells.is_empty() {
                return;
            }
            let ps = g.last_page_size.max(1);
            let h = if g.last_highlighted >= 0 {
                g.last_highlighted
            } else {
                g.cursor.max(0)
            };
            let collapsed_start = (h / ps) * ps;
            let width = g.layout.width;
            g.expanded.enter(collapsed_start, h, width);
            (g.expanded.page_start(), g.expanded.fetch_count())
        };
        // SAFETY: `self.service` outlives `CandidateWindow` (owned by `TextService`).
        unsafe { self.service().fetch_expanded(fetch.0, fetch.1) };
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: UINT,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        // SAFETY: `GWLP_USERDATA` is always populated from a live `Rc<CandidateWindow>` owned
        // by `TextService`, and cleared before `DestroyWindow`, in `WM_NCDESTROY`, and in `Drop`.
        let clone_this = || -> Option<Rc<CandidateWindow>> {
            let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const CandidateWindow;
            if raw.is_null() {
                None
            } else {
                Rc::increment_strong_count(raw);
                Some(Rc::from_raw(raw))
            }
        };

        match msg {
            WM_MOUSEACTIVATE => return MA_NOACTIVATE,
            WM_NCDESTROY => {
                // Do not increment the Rc here: `WM_NCDESTROY` can run while `Drop` is tearing
                // down the final owner. Just detach `hwnd` and clear `GWLP_USERDATA`.
                let self_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const CandidateWindow;
                if !self_ptr.is_null() {
                    let mut g = (*self_ptr).inner.borrow_mut();
                    if g.hwnd == hwnd {
                        g.hwnd = ptr::null_mut();
                        g.owner_hwnd = ptr::null_mut();
                        g.band_target = ZBID_DESKTOP;
                        g.discard_device_resources();
                    }
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return DefWindowProcW(hwnd, msg, w_param, l_param);
            }
            WM_DPICHANGED => {
                if let Some(this) = clone_this() {
                    let _screen = ScreenPixels::enter();
                    this.rescale((w_param & 0xffff) as UINT);
                }
                return 0;
            }
            WM_TIMER => {
                if w_param == K_NOTICE_TIMER {
                    if let Some(this) = clone_this() {
                        if let Some(_svc) = ServiceRefGuard::try_acquire(this.service) {
                            this.hide();
                        }
                    }
                }
                return 0;
            }
            WM_LBUTTONUP => {
                if let Some(this) = clone_this() {
                    let Some(svc) = ServiceRefGuard::try_acquire(this.service) else {
                        return 0;
                    };
                    if !svc.get().is_activated() {
                        return 0;
                    }
                    let x = (l_param as u16 as i16) as f32;
                    let y = ((l_param >> 16) as u16 as i16) as f32;
                    let (at, active, global_cur, page_start) = {
                        let g = this.inner.borrow();
                        (
                            g.layout.hit(x, y),
                            g.expanded.active(),
                            g.expanded.global_cursor(),
                            g.expanded.page_start(),
                        )
                    };
                    if at == HIT_EXPAND {
                        if !active {
                            this.enter_expanded();
                        } else {
                            this.collapse(false);
                            svc.get().collapse_expanded(global_cur);
                        }
                    } else if active {
                        if at >= 0 {
                            this.collapse(false);
                            svc.get().select_at(page_start + at);
                        } else if at == HIT_PREV || at == HIT_NEXT {
                            this.page(at == HIT_NEXT);
                        }
                    } else if at >= 0 {
                        svc.get().select(at);
                    } else if at == HIT_PREV || at == HIT_NEXT {
                        this.page(at == HIT_NEXT);
                    }
                }
                return 0;
            }
            WM_MOUSEWHEEL => {
                if let Some(this) = clone_this() {
                    let Some(svc) = ServiceRefGuard::try_acquire(this.service) else {
                        return 0;
                    };
                    let delta = ((w_param >> 16) as u16 as i16) as i32;
                    let mut steps = Vec::new();
                    {
                        let mut g = this.inner.borrow_mut();
                        g.wheel += delta;
                        while g.wheel >= WHEEL_DELTA || g.wheel <= -WHEEL_DELTA {
                            let next = g.wheel < 0;
                            g.wheel += if next { WHEEL_DELTA } else { -WHEEL_DELTA };
                            steps.push(next);
                        }
                    }
                    for next in steps {
                        if !svc.get().is_activated() {
                            break;
                        }
                        this.page(next);
                    }
                }
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, w_param, l_param)
    }
}

impl Drop for CandidateWindow {
    fn drop(&mut self) {
        let g = self.inner.get_mut();
        // SAFETY: Clears `GWLP_USERDATA`, destroys the popup HWND, and releases all COM objects
        // owned by `Inner` in reverse dependency order.
        unsafe {
            if !g.hwnd.is_null() {
                SetWindowLongPtrW(g.hwnd, GWLP_USERDATA, 0);
                DestroyWindow(g.hwnd);
                g.hwnd = ptr::null_mut();
            }
            com_release(g.pig);
            com_release(g.target);
            com_release(g.round);
            com_release(g.format);
            com_release(g.dwrite);
            com_release(g.d2d);
        }
    }
}
