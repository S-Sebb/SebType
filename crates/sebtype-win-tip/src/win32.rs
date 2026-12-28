//! Minimal Win32 FFI bindings for `sebtype.dll` and `sebtype-en.dll`.
//!
//! Graphics/D2D/DWrite/SHCore/SHLwapi imports are gated behind `feature = "full"`
//! so `sebtype-en.dll` links only `kernel32`, `user32`, `advapi32`, `ole32`, and `oleaut32`.

#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::ffi::c_void;

use crate::guids::Guid;

pub type HANDLE = *mut c_void;
pub type HINSTANCE = *mut c_void;
pub type HMODULE = *mut c_void;
pub type HWND = *mut c_void;
pub type HICON = *mut c_void;
pub type HCURSOR = *mut c_void;
pub type HBRUSH = *mut c_void;
pub type HMENU = *mut c_void;
pub type HBITMAP = *mut c_void;
pub type HDC = *mut c_void;
pub type HGDIOBJ = *mut c_void;
pub type HHOOK = *mut c_void;
pub type HKL = *mut c_void;
pub type HKEY = *mut c_void;
pub type HMONITOR = *mut c_void;
pub type HRSRC = *mut c_void;
pub type HGLOBAL = *mut c_void;
pub type DPI_AWARENESS_CONTEXT = *mut c_void;
pub type BSTR = *mut u16;
pub type WPARAM = usize;
pub type LPARAM = isize;
pub type LRESULT = isize;
pub type BOOL = i32;
pub type DWORD = u32;
pub type ULONG = u32;
pub type LONG = i32;
pub type UINT = u32;
pub type WORD = u16;
pub type LANGID = u16;
pub type HRESULT = i32;
pub type COLORREF = u32;

pub const MAX_PATH: usize = 260;

// --- HRESULTs ---
pub const S_OK: HRESULT = 0x0000_0000_u32 as i32;
pub const S_FALSE: HRESULT = 0x0000_0001_u32 as i32;
pub const E_FAIL: HRESULT = 0x8000_4005_u32 as i32;
pub const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
pub const E_INVALIDARG: HRESULT = 0x8007_0057_u32 as i32;
pub const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;
pub const E_NOTIMPL: HRESULT = 0x8000_4001_u32 as i32;
pub const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;
pub const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110_u32 as i32;
pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111_u32 as i32;
pub const CONNECT_E_NOCONNECTION: HRESULT = 0x8004_0200_u32 as i32;
pub const CONNECT_E_ADVISELIMIT: HRESULT = 0x8004_0201_u32 as i32;
pub const CONNECT_E_CANNOTCONNECT: HRESULT = 0x8004_0202_u32 as i32;
pub const D2DERR_RECREATE_TARGET: HRESULT = 0x8899_000C_u32 as i32;

#[inline]
pub const fn succeeded(hr: HRESULT) -> bool {
    hr >= 0
}

#[inline]
pub const fn failed(hr: HRESULT) -> bool {
    hr < 0
}

#[inline]
pub const fn hresult_from_win32(err: u32) -> HRESULT {
    if err == 0 {
        0
    } else {
        ((err & 0x0000_FFFF) | (7 << 16) | 0x8000_0000) as i32
    }
}

// --- DLL / COM / Registry / Process / Token constants ---
pub const DLL_PROCESS_ATTACH: DWORD = 1;
pub const DLL_PROCESS_DETACH: DWORD = 0;

pub const CLSCTX_INPROC_SERVER: DWORD = 1;

const HKEY_CLASSES_ROOT_BITS: isize = 0x8000_0000_u32 as i32 as isize;
const HKEY_CURRENT_USER_BITS: isize = 0x8000_0001_u32 as i32 as isize;
const HKEY_LOCAL_MACHINE_BITS: isize = 0x8000_0002_u32 as i32 as isize;

pub const HKEY_CLASSES_ROOT: HKEY = HKEY_CLASSES_ROOT_BITS as HKEY;
pub const HKEY_CURRENT_USER: HKEY = HKEY_CURRENT_USER_BITS as HKEY;
pub const HKEY_LOCAL_MACHINE: HKEY = HKEY_LOCAL_MACHINE_BITS as HKEY;

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(HKEY_CLASSES_ROOT_BITS as usize == 0xFFFF_FFFF_8000_0000);
    assert!(HKEY_CURRENT_USER_BITS as usize == 0xFFFF_FFFF_8000_0001);
    assert!(HKEY_LOCAL_MACHINE_BITS as usize == 0xFFFF_FFFF_8000_0002);
};

#[cfg(target_pointer_width = "32")]
const _: () = {
    assert!(HKEY_CLASSES_ROOT_BITS as usize == 0x8000_0000);
    assert!(HKEY_CURRENT_USER_BITS as usize == 0x8000_0001);
    assert!(HKEY_LOCAL_MACHINE_BITS as usize == 0x8000_0002);
};
pub const ERROR_SUCCESS: i32 = 0;
pub const ERROR_TIMEOUT: DWORD = 1460;
pub const KEY_SET_VALUE: DWORD = 0x0002;
pub const KEY_WRITE: DWORD = 0x20006;
pub const KEY_WOW64_64KEY: DWORD = 0x0100;
pub const REG_SZ: DWORD = 1;
pub const RRF_RT_REG_DWORD: DWORD = 0x0000_0010;
pub const RRF_RT_REG_BINARY: DWORD = 0x0000_0008;

pub const TOKEN_QUERY: DWORD = 0x0008;
pub const TOKEN_ELEVATION_TYPE: DWORD = 18;
pub const TOKEN_ELEVATION: DWORD = 20;
pub const TOKEN_IS_APP_CONTAINER: DWORD = 29;
pub const TOKEN_ELEVATION_TYPE_DEFAULT: u32 = 1;
pub const TOKEN_ELEVATION_TYPE_FULL: u32 = 2;

pub const INVALID_FILE_ATTRIBUTES: DWORD = 0xFFFF_FFFF;
pub const FILE_ATTRIBUTE_DIRECTORY: DWORD = 0x0000_0010;
pub const CREATE_NO_WINDOW: DWORD = 0x0800_0000;
pub const DETACHED_PROCESS: DWORD = 0x0000_0008;
pub const WAIT_OBJECT_0: DWORD = 0;

// --- DPI / Window / Menu / Message / Input constants ---
pub const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE: DPI_AWARENESS_CONTEXT =
    (-3isize) as DPI_AWARENESS_CONTEXT;
pub const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: DPI_AWARENESS_CONTEXT =
    (-4isize) as DPI_AWARENESS_CONTEXT;
pub const MDT_EFFECTIVE_DPI: i32 = 0;
pub const MONITOR_DEFAULTTOPRIMARY: DWORD = 1;
pub const MONITOR_DEFAULTTONEAREST: DWORD = 2;

pub const SM_CXSMICON: i32 = 49;
pub const IMAGE_ICON: UINT = 1;
pub const LR_DEFAULTCOLOR: UINT = 0x0000;

pub const WS_POPUP: DWORD = 0x8000_0000;
pub const WS_EX_TOPMOST: DWORD = 0x0000_0008;
pub const WS_EX_TOOLWINDOW: DWORD = 0x0000_0080;
pub const WS_EX_LAYERED: DWORD = 0x0008_0000;
pub const WS_EX_NOACTIVATE: DWORD = 0x0800_0000;
pub const HWND_MESSAGE: HWND = (-3isize) as HWND;
pub const HWND_TOPMOST: HWND = (-1isize) as HWND;
pub const GA_ROOT: UINT = 2;
pub const GWLP_USERDATA: i32 = -21;
pub const SW_HIDE: i32 = 0;
pub const SW_SHOWNOACTIVATE: i32 = 4;
pub const SWP_NOACTIVATE: UINT = 0x0010;
pub const MA_NOACTIVATE: LRESULT = 3;
pub const IDC_ARROW: *const u16 = 32512usize as *const u16;
pub const RT_RCDATA: *const u16 = 10usize as *const u16;

pub const MF_STRING: UINT = 0x0000;
pub const MF_CHECKED: UINT = 0x0008;
pub const MF_SEPARATOR: UINT = 0x0800;
pub const TPM_RIGHTBUTTON: UINT = 0x0002;
pub const TPM_BOTTOMALIGN: UINT = 0x0020;
pub const TPM_NONOTIFY: UINT = 0x0080;
pub const TPM_RETURNCMD: UINT = 0x0100;

pub const WM_NULL: UINT = 0x0000;
pub const WM_MOUSEACTIVATE: UINT = 0x0021;
pub const WM_NCDESTROY: UINT = 0x0082;
pub const WM_KEYDOWN: UINT = 0x0100;
pub const WM_KEYUP: UINT = 0x0101;
pub const WM_SYSKEYDOWN: UINT = 0x0104;
pub const WM_SYSKEYUP: UINT = 0x0105;
pub const WM_TIMER: UINT = 0x0113;
pub const WM_LBUTTONUP: UINT = 0x0202;
pub const WM_LBUTTONDOWN: UINT = 0x0201;
pub const WM_RBUTTONDOWN: UINT = 0x0204;
pub const WM_MBUTTONDOWN: UINT = 0x0207;
pub const WM_MOUSEWHEEL: UINT = 0x020A;
pub const WM_XBUTTONDOWN: UINT = 0x020B;
pub const WM_MOUSEHWHEEL: UINT = 0x020E;
pub const WM_NCLBUTTONDOWN: UINT = 0x00A1;
pub const WM_NCRBUTTONDOWN: UINT = 0x00A4;
pub const WM_NCMBUTTONDOWN: UINT = 0x00A7;
pub const WM_NCXBUTTONDOWN: UINT = 0x00AB;
pub const WM_DPICHANGED: UINT = 0x02E0;
pub const WM_APP: UINT = 0x8000;
pub const WHEEL_DELTA: i32 = 120;
pub const WH_MOUSE: i32 = 7;

pub const MAPVK_VSC_TO_VK_EX: UINT = 3;

// Virtual key codes
pub const VK_LBUTTON: usize = 0x01;
pub const VK_RBUTTON: usize = 0x02;
pub const VK_MBUTTON: usize = 0x04;
pub const VK_XBUTTON1: usize = 0x05;
pub const VK_XBUTTON2: usize = 0x06;
pub const VK_BACK: u32 = 0x08;
pub const VK_TAB: u32 = 0x09;
pub const VK_RETURN: u32 = 0x0D;
pub const VK_SHIFT: u32 = 0x10;
pub const VK_CONTROL: u32 = 0x11;
pub const VK_MENU: u32 = 0x12;
pub const VK_CAPITAL: u32 = 0x14;
pub const VK_KANJI: u32 = 0x19;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_SPACE: u32 = 0x20;
pub const VK_PRIOR: u32 = 0x21;
pub const VK_NEXT: u32 = 0x22;
pub const VK_END: u32 = 0x23;
pub const VK_HOME: u32 = 0x24;
pub const VK_LEFT: u32 = 0x25;
pub const VK_UP: u32 = 0x26;
pub const VK_RIGHT: u32 = 0x27;
pub const VK_DOWN: u32 = 0x28;
pub const VK_INSERT: u32 = 0x2D;
pub const VK_DELETE: u32 = 0x2E;
pub const VK_LWIN: u32 = 0x5B;
pub const VK_RWIN: u32 = 0x5C;
pub const VK_NUMPAD0: u32 = 0x60;
pub const VK_NUMPAD9: u32 = 0x69;
pub const VK_MULTIPLY: u32 = 0x6A;
pub const VK_ADD: u32 = 0x6B;
pub const VK_SUBTRACT: u32 = 0x6D;
pub const VK_DECIMAL: u32 = 0x6E;
pub const VK_DIVIDE: u32 = 0x6F;
pub const VK_F1: u32 = 0x70;
pub const VK_F24: u32 = 0x87;
pub const VK_LSHIFT: u32 = 0xA0;
pub const VK_RSHIFT: u32 = 0xA1;
pub const VK_LCONTROL: u32 = 0xA2;
pub const VK_RCONTROL: u32 = 0xA3;
pub const VK_LMENU: u32 = 0xA4;
pub const VK_RMENU: u32 = 0xA5;
pub const VK_PROCESSKEY: u32 = 0xE5;
pub const VK_PACKET: u32 = 0xE7;

// Language primary IDs
pub const LANG_CHINESE: u16 = 0x04;
pub const LANG_JAPANESE: u16 = 0x11;

// System colors & High Contrast
pub const SPI_GETWORKAREA: UINT = 0x0030;
pub const SPI_GETHIGHCONTRAST: UINT = 0x0042;
pub const HCF_HIGHCONTRASTON: DWORD = 0x0000_0001;
pub const COLOR_WINDOW: i32 = 5;
pub const COLOR_WINDOWTEXT: i32 = 8;
pub const COLOR_HIGHLIGHT: i32 = 13;
pub const COLOR_HIGHLIGHTTEXT: i32 = 14;
pub const COLOR_GRAYTEXT: i32 = 17;

// GDI / Layered window
pub const BI_RGB: DWORD = 0;
pub const DIB_RGB_COLORS: UINT = 0;
pub const AC_SRC_OVER: u8 = 0x00;
pub const AC_SRC_ALPHA: u8 = 0x01;
pub const ULW_ALPHA: DWORD = 0x0000_0002;

// TSF constants (verified against windows-0.62.2)
pub const TF_INVALID_COOKIE: DWORD = 0xFFFF_FFFF;
pub const TF_CLIENTID_NULL: DWORD = 0;
pub const TF_INVALID_GUIDATOM: DWORD = 0;
pub const TF_PROFILETYPE_INPUTPROCESSOR: DWORD = 1;
pub const TF_IPP_FLAG_ENABLED: DWORD = 2;
pub const TF_IPPMF_FORPROCESS: DWORD = 0x1000_0000;
pub const TF_TMAE_SECUREMODE: DWORD = 0x0000_0002;
pub const TF_IPSINK_FLAG_ACTIVE: DWORD = 1;
pub const TF_LBI_STYLE_BTN_BUTTON: DWORD = 0x0001_0000;
pub const TF_LBI_STYLE_BTN_MENU: DWORD = 0x0002_0000;
pub const TF_LBI_STYLE_SHOWNINTRAY: DWORD = 0x0000_0002;
pub const TF_LBI_CLK_RIGHT: i32 = 1;
pub const TF_LBI_CLK_LEFT: i32 = 2;
pub const TF_LBI_ICON: DWORD = 1;
pub const TF_LBI_TEXT: DWORD = 2;
pub const TF_LBI_TOOLTIP: DWORD = 4;
pub const TF_LBMENUF_CHECKED: UINT = 1;
pub const TF_LBMENUF_SEPARATOR: UINT = 4;
pub const TF_ES_ASYNCDONTCARE: DWORD = 0;
pub const TF_ES_SYNC: DWORD = 1;
pub const TF_ES_READ: DWORD = 2;
pub const TF_ES_READWRITE: DWORD = 6;
pub const TF_DEFAULT_SELECTION: DWORD = 0xFFFF_FFFF;
pub const TF_ANCHOR_START: i32 = 0;
pub const TF_ANCHOR_END: i32 = 1;
pub const TF_AE_NONE: i32 = 0;
pub const TF_ST_CORRECTION: DWORD = 1;
pub const TF_IAS_QUERYONLY: DWORD = 2;
pub const TF_LS_SOLID: i32 = 1;
pub const TF_LS_DOT: i32 = 2;
pub const TF_ATTR_INPUT: i32 = 0;
pub const TF_ATTR_TARGET_CONVERTED: i32 = 1;
pub const IS_PASSWORD: i32 = 31;
pub const IS_PRIVATE: i32 = 61;

// Variant constants
pub const VT_I4: u16 = 3;
pub const VT_UNKNOWN: u16 = 13;

// Direct2D / DirectWrite / WIC constants
pub const D2D1_FACTORY_TYPE_SINGLE_THREADED: i32 = 0;
pub const D2D1_RENDER_TARGET_TYPE_DEFAULT: i32 = 0;
pub const DXGI_FORMAT_B8G8R8A8_UNORM: i32 = 87;
pub const D2D1_ALPHA_MODE_PREMULTIPLIED: i32 = 1;
pub const D2D1_CAP_STYLE_ROUND: i32 = 2;
pub const D2D1_DRAW_TEXT_OPTIONS_CLIP: u32 = 2;
pub const D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT: u32 = 4;
pub const D2D1_BITMAP_INTERPOLATION_MODE_LINEAR: i32 = 1;
pub const DWRITE_FACTORY_TYPE_SHARED: i32 = 0;
pub const DWRITE_FONT_WEIGHT_NORMAL: i32 = 400;
pub const DWRITE_FONT_STYLE_NORMAL: i32 = 0;
pub const DWRITE_FONT_STRETCH_NORMAL: i32 = 5;
pub const DWRITE_WORD_WRAPPING_NO_WRAP: i32 = 1;
pub const DWRITE_TRIMMING_GRANULARITY_CHARACTER: i32 = 1;
pub const WIC_DECODE_METADATA_CACHE_ON_LOAD: i32 = 1;
pub const WIC_BITMAP_DITHER_TYPE_NONE: i32 = 0;
pub const WIC_BITMAP_PALETTE_TYPE_CUSTOM: i32 = 0;

// --- Structs ---

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: LONG,
    pub y: LONG,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: LONG,
    pub top: LONG,
    pub right: LONG,
    pub bottom: LONG,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Size {
    pub cx: LONG,
    pub cy: LONG,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TokenElevation {
    pub token_is_elevated: DWORD,
}

#[repr(C)]
pub struct StartupInfoW {
    pub cb: DWORD,
    pub lp_reserved: *mut u16,
    pub lp_desktop: *mut u16,
    pub lp_title: *mut u16,
    pub dw_x: DWORD,
    pub dw_y: DWORD,
    pub dw_x_size: DWORD,
    pub dw_y_size: DWORD,
    pub dw_x_count_chars: DWORD,
    pub dw_y_count_chars: DWORD,
    pub dw_fill_attribute: DWORD,
    pub dw_flags: DWORD,
    pub w_show_window: WORD,
    pub cb_reserved2: WORD,
    pub lp_reserved2: *mut u8,
    pub h_std_input: HANDLE,
    pub h_std_output: HANDLE,
    pub h_std_error: HANDLE,
}

impl Default for StartupInfoW {
    fn default() -> Self {
        // SAFETY: `StartupInfoW` is a `#[repr(C)]` POD Win32 struct where all-zeroes is valid.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct ProcessInformation {
    pub h_process: HANDLE,
    pub h_thread: HANDLE,
    pub dw_process_id: DWORD,
    pub dw_thread_id: DWORD,
}

impl Default for ProcessInformation {
    fn default() -> Self {
        // SAFETY: `ProcessInformation` is a `#[repr(C)]` POD Win32 struct where all-zeroes is valid.
        unsafe { std::mem::zeroed() }
    }
}

pub type WndProc = unsafe extern "system" fn(HWND, UINT, WPARAM, LPARAM) -> LRESULT;
pub type TimerProc = unsafe extern "system" fn(HWND, UINT, usize, DWORD);
pub type HookProc = unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT;

#[repr(C)]
pub struct WndClassExW {
    pub cb_size: UINT,
    pub style: UINT,
    pub lpfn_wnd_proc: Option<WndProc>,
    pub cb_cls_extra: i32,
    pub cb_wnd_extra: i32,
    pub h_instance: HINSTANCE,
    pub h_icon: HICON,
    pub h_cursor: HCURSOR,
    pub hbr_background: HBRUSH,
    pub lpsz_menu_name: *const u16,
    pub lpsz_class_name: *const u16,
    pub h_icon_sm: HICON,
}

impl Default for WndClassExW {
    fn default() -> Self {
        // SAFETY: `WndClassExW` contains only scalars, nullable pointers, and `Option<fn>` (null-niche).
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct GuiThreadInfo {
    pub cb_size: DWORD,
    pub flags: DWORD,
    pub hwnd_active: HWND,
    pub hwnd_focus: HWND,
    pub hwnd_capture: HWND,
    pub hwnd_menu_owner: HWND,
    pub hwnd_move_size: HWND,
    pub hwnd_caret: HWND,
    pub rc_caret: Rect,
}

impl Default for GuiThreadInfo {
    fn default() -> Self {
        // SAFETY: `GuiThreadInfo` is a `#[repr(C)]` POD Win32 struct where all-zeroes is valid.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct MonitorInfo {
    pub cb_size: DWORD,
    pub rc_monitor: Rect,
    pub rc_work: Rect,
    pub dw_flags: DWORD,
}

impl Default for MonitorInfo {
    fn default() -> Self {
        // SAFETY: `MonitorInfo` is a `#[repr(C)]` POD Win32 struct where all-zeroes is valid.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct HighContrastW {
    pub cb_size: UINT,
    pub dw_flags: DWORD,
    pub lpsz_default_scheme: *mut u16,
}

impl Default for HighContrastW {
    fn default() -> Self {
        // SAFETY: `HighContrastW` is a `#[repr(C)]` POD Win32 struct where all-zeroes is valid.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BitmapInfoHeader {
    pub bi_size: DWORD,
    pub bi_width: LONG,
    pub bi_height: LONG,
    pub bi_planes: WORD,
    pub bi_bit_count: WORD,
    pub bi_compression: DWORD,
    pub bi_size_image: DWORD,
    pub bi_x_pels_per_meter: LONG,
    pub bi_y_pels_per_meter: LONG,
    pub bi_clr_used: DWORD,
    pub bi_clr_important: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BitmapInfo {
    pub bmi_header: BitmapInfoHeader,
    pub bmi_colors: [DWORD; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BlendFunction {
    pub blend_op: u8,
    pub blend_flags: u8,
    pub source_constant_alpha: u8,
    pub alpha_format: u8,
}

/// Exact Windows SDK `VARIANT` layout (16 bytes on x86, 24 bytes on x64, 8-byte aligned).
#[repr(C)]
#[derive(Clone, Copy)]
pub union VariantData {
    pub l_val: i32,
    pub punk_val: *mut c_void,
    pub _pad: [*mut c_void; 2],
    pub _align: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Variant {
    pub vt: u16,
    pub w_reserved1: u16,
    pub w_reserved2: u16,
    pub w_reserved3: u16,
    pub data: VariantData,
}

impl Default for Variant {
    fn default() -> Self {
        // SAFETY: An all-zero `Variant` represents `VT_EMPTY` per the Windows `VARIANT` ABI.
        unsafe { std::mem::zeroed() }
    }
}

impl Variant {
    pub fn i4(val: i32) -> Self {
        Self {
            vt: VT_I4,
            data: VariantData { l_val: val },
            ..Self::default()
        }
    }
}

// Compile-time verification of VARIANT size on x86 (16) and x64 (24).
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<Variant>() == 24);
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<Variant>() == 16);

// --- Always-linked Win32 libraries (sebtype.dll & sebtype-en.dll) ---

#[link(name = "kernel32")]
extern "system" {
    pub fn DisableThreadLibraryCalls(hLibModule: HINSTANCE) -> BOOL;
    pub fn GetModuleHandleW(lpModuleName: *const u16) -> HMODULE;
    pub fn GetProcAddress(hModule: HMODULE, lpProcName: *const u8) -> *mut c_void;
    pub fn GetModuleFileNameW(hModule: HINSTANCE, lpFilename: *mut u16, nSize: DWORD) -> DWORD;
    pub fn GetFileAttributesW(lpFileName: *const u16) -> DWORD;
    pub fn GetCurrentProcess() -> HANDLE;
    pub fn GetCurrentProcessId() -> DWORD;
    pub fn GetCurrentThreadId() -> DWORD;
    pub fn GetTickCount64() -> u64;
    pub fn CloseHandle(hObject: HANDLE) -> BOOL;
    pub fn CreateProcessW(
        lpApplicationName: *const u16,
        lpCommandLine: *mut u16,
        lpProcessAttributes: *const c_void,
        lpThreadAttributes: *const c_void,
        bInheritHandles: BOOL,
        dwCreationFlags: DWORD,
        lpEnvironment: *const c_void,
        lpCurrentDirectory: *const u16,
        lpStartupInfo: *const StartupInfoW,
        lpProcessInformation: *mut ProcessInformation,
    ) -> BOOL;
    pub fn WaitForSingleObject(hHandle: HANDLE, dwMilliseconds: DWORD) -> DWORD;
    pub fn GetUserDefaultUILanguage() -> LANGID;
    pub fn GetEnvironmentVariableW(lpName: *const u16, lpBuffer: *mut u16, nSize: DWORD) -> DWORD;
    pub fn GetPrivateProfileIntW(
        lpAppName: *const u16,
        lpKeyName: *const u16,
        nDefault: i32,
        lpFileName: *const u16,
    ) -> UINT;
    pub fn FindResourceW(hModule: HINSTANCE, lpName: *const u16, lpType: *const u16) -> HRSRC;
    pub fn LoadResource(hModule: HINSTANCE, hResInfo: HRSRC) -> HGLOBAL;
    pub fn LockResource(hResData: HGLOBAL) -> *const c_void;
    pub fn SizeofResource(hModule: HINSTANCE, hResInfo: HRSRC) -> DWORD;
}

#[link(name = "user32")]
extern "system" {
    pub fn SetThreadDpiAwarenessContext(dpiContext: DPI_AWARENESS_CONTEXT)
        -> DPI_AWARENESS_CONTEXT;
    pub fn FindWindowW(lpClassName: *const u16, lpWindowName: *const u16) -> HWND;
    pub fn GetDpiForWindow(hwnd: HWND) -> UINT;
    pub fn GetDpiForSystem() -> UINT;
    pub fn GetSystemMetricsForDpi(nIndex: i32, dpi: UINT) -> i32;
    pub fn LoadImageW(
        hInst: HINSTANCE,
        name: *const u16,
        r#type: UINT,
        cx: i32,
        cy: i32,
        fuLoad: UINT,
    ) -> HANDLE;
    pub fn CreatePopupMenu() -> HMENU;
    pub fn AppendMenuW(
        hMenu: HMENU,
        uFlags: UINT,
        uIDNewItem: usize,
        lpNewItem: *const u16,
    ) -> BOOL;
    pub fn DestroyMenu(hMenu: HMENU) -> BOOL;
    pub fn TrackPopupMenuEx(
        hMenu: HMENU,
        uFlags: UINT,
        x: i32,
        y: i32,
        hwnd: HWND,
        lptpm: *const c_void,
    ) -> BOOL;
    pub fn GetCursorPos(lpPoint: *mut Point) -> BOOL;
    pub fn CreateWindowExW(
        dwExStyle: DWORD,
        lpClassName: *const u16,
        lpWindowName: *const u16,
        dwStyle: DWORD,
        X: i32,
        Y: i32,
        nWidth: i32,
        nHeight: i32,
        hWndParent: HWND,
        hMenu: HMENU,
        hInstance: HINSTANCE,
        lpParam: *mut c_void,
    ) -> HWND;
    pub fn DestroyWindow(hWnd: HWND) -> BOOL;
    pub fn GetAncestor(hwnd: HWND, gaFlags: UINT) -> HWND;
    pub fn GetWindowThreadProcessId(hWnd: HWND, lpdwProcessId: *mut DWORD) -> DWORD;
    pub fn GetForegroundWindow() -> HWND;
    pub fn SetForegroundWindow(hWnd: HWND) -> BOOL;
    pub fn IsWindow(hWnd: HWND) -> BOOL;
    pub fn PostMessageW(hWnd: HWND, Msg: UINT, wParam: WPARAM, lParam: LPARAM) -> BOOL;
    pub fn RegisterClassExW(lpwcx: *const WndClassExW) -> WORD;
    pub fn UnregisterClassW(lpClassName: *const u16, hInstance: HINSTANCE) -> BOOL;
    pub fn DefWindowProcW(hWnd: HWND, Msg: UINT, wParam: WPARAM, lParam: LPARAM) -> LRESULT;
    pub fn LoadCursorW(hInstance: HINSTANCE, lpCursorName: *const u16) -> HCURSOR;
    pub fn ShowWindow(hWnd: HWND, nCmdShow: i32) -> BOOL;
    pub fn IsWindowVisible(hWnd: HWND) -> BOOL;
    pub fn SetWindowPos(
        hWnd: HWND,
        hWndInsertAfter: HWND,
        X: i32,
        Y: i32,
        cx: i32,
        cy: i32,
        uFlags: UINT,
    ) -> BOOL;
    pub fn GetWindowRect(hWnd: HWND, lpRect: *mut Rect) -> BOOL;
    pub fn SetTimer(
        hWnd: HWND,
        nIDEvent: usize,
        uElapse: UINT,
        lpTimerFunc: Option<TimerProc>,
    ) -> usize;
    pub fn KillTimer(hWnd: HWND, uIDEvent: usize) -> BOOL;
    pub fn GetFocus() -> HWND;
    pub fn GetKeyState(nVirtKey: i32) -> i16;
    pub fn GetAsyncKeyState(vKey: i32) -> i16;
    pub fn GetKeyboardState(lpKeyState: *mut u8) -> BOOL;
    pub fn SetKeyboardState(lpKeyState: *const u8) -> BOOL;
    pub fn GetKeyboardLayout(idThread: DWORD) -> HKL;
    pub fn MapVirtualKeyW(uCode: UINT, uMapType: UINT) -> UINT;
    pub fn ToUnicodeEx(
        wVirtKey: UINT,
        wScanCode: UINT,
        lpKeyState: *const u8,
        pwszBuff: *mut u16,
        cchBuff: i32,
        wFlags: UINT,
        dwhkl: HKL,
    ) -> i32;
    pub fn SetWindowsHookExW(
        idHook: i32,
        lpfn: HookProc,
        hmod: HINSTANCE,
        dwThreadId: DWORD,
    ) -> HHOOK;
    pub fn UnhookWindowsHookEx(hhk: HHOOK) -> BOOL;
    pub fn CallNextHookEx(hhk: HHOOK, nCode: i32, wParam: WPARAM, lParam: LPARAM) -> LRESULT;
    pub fn GetGUIThreadInfo(idThread: DWORD, pgui: *mut GuiThreadInfo) -> BOOL;
    pub fn MapWindowPoints(
        hWndFrom: HWND,
        hWndTo: HWND,
        lpPoints: *mut Point,
        cPoints: UINT,
    ) -> i32;
    pub fn LogicalToPhysicalPointForPerMonitorDPI(hWnd: HWND, lpPoint: *mut Point) -> BOOL;
    pub fn MonitorFromPoint(pt: Point, dwFlags: DWORD) -> HMONITOR;
    pub fn MonitorFromRect(lprc: *const Rect, dwFlags: DWORD) -> HMONITOR;
    pub fn MonitorFromWindow(hwnd: HWND, dwFlags: DWORD) -> HMONITOR;
    pub fn GetMonitorInfoW(hMonitor: HMONITOR, lpmi: *mut MonitorInfo) -> BOOL;
    pub fn SystemParametersInfoW(
        uiAction: UINT,
        uiParam: UINT,
        pvParam: *mut c_void,
        fWinIni: UINT,
    ) -> BOOL;
    pub fn GetSysColor(nIndex: i32) -> DWORD;
    pub fn GetDC(hWnd: HWND) -> HDC;
    pub fn ReleaseDC(hWnd: HWND, hDC: HDC) -> i32;
    pub fn UpdateLayeredWindow(
        hWnd: HWND,
        hdcDst: HDC,
        pptDst: *const Point,
        psize: *const Size,
        hdcSrc: HDC,
        pptSrc: *const Point,
        crKey: COLORREF,
        pblend: *const BlendFunction,
        dwFlags: DWORD,
    ) -> BOOL;
}

#[cfg(target_pointer_width = "64")]
#[link(name = "user32")]
extern "system" {
    pub fn SetWindowLongPtrW(hWnd: HWND, nIndex: i32, dwNewLong: isize) -> isize;
    pub fn GetWindowLongPtrW(hWnd: HWND, nIndex: i32) -> isize;
}

#[cfg(target_pointer_width = "32")]
#[link(name = "user32")]
extern "system" {
    #[link_name = "SetWindowLongW"]
    pub fn SetWindowLongPtrW(hWnd: HWND, nIndex: i32, dwNewLong: isize) -> isize;
    #[link_name = "GetWindowLongW"]
    pub fn GetWindowLongPtrW(hWnd: HWND, nIndex: i32) -> isize;
}

#[link(name = "advapi32")]
extern "system" {
    pub fn OpenProcessToken(
        ProcessHandle: HANDLE,
        DesiredAccess: DWORD,
        TokenHandle: *mut HANDLE,
    ) -> BOOL;
    pub fn GetTokenInformation(
        TokenHandle: HANDLE,
        TokenInformationClass: DWORD,
        TokenInformation: *mut c_void,
        TokenInformationLength: DWORD,
        ReturnLength: *mut DWORD,
    ) -> BOOL;
    pub fn RegCreateKeyExW(
        hKey: HKEY,
        lpSubKey: *const u16,
        Reserved: DWORD,
        lpClass: *mut u16,
        dwOptions: DWORD,
        samDesired: DWORD,
        lpSecurityAttributes: *const c_void,
        phkResult: *mut HKEY,
        lpdwDisposition: *mut DWORD,
    ) -> i32;
    pub fn RegOpenKeyExW(
        hKey: HKEY,
        lpSubKey: *const u16,
        ulOptions: DWORD,
        samDesired: DWORD,
        phkResult: *mut HKEY,
    ) -> i32;
    pub fn RegSetValueExW(
        hKey: HKEY,
        lpValueName: *const u16,
        Reserved: DWORD,
        dwType: DWORD,
        lpData: *const u8,
        cbData: DWORD,
    ) -> i32;
    pub fn RegDeleteValueW(hKey: HKEY, lpValueName: *const u16) -> i32;
    pub fn RegDeleteTreeW(hKey: HKEY, lpSubKey: *const u16) -> i32;
    pub fn RegCloseKey(hKey: HKEY) -> i32;
    pub fn RegGetValueW(
        hkey: HKEY,
        lpSubKey: *const u16,
        lpValue: *const u16,
        dwFlags: DWORD,
        pdwType: *mut DWORD,
        pvData: *mut c_void,
        pcbData: *mut DWORD,
    ) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    pub fn CoCreateInstance(
        rclsid: *const Guid,
        pUnkOuter: *mut c_void,
        dwClsContext: DWORD,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT;
    pub fn CoTaskMemFree(pv: *mut c_void);
    pub fn StringFromGUID2(rguid: *const Guid, lpsz: *mut u16, cchMax: i32) -> i32;
}

#[link(name = "oleaut32")]
extern "system" {
    pub fn SysAllocString(psz: *const u16) -> BSTR;
    pub fn VariantInit(pvarg: *mut Variant);
    pub fn VariantClear(pvarg: *mut Variant) -> HRESULT;
}

// --- Full-only Win32 libraries (sebtype.dll only, omitted from sebtype-en.dll) ---

#[cfg(feature = "full")]
#[link(name = "gdi32")]
extern "system" {
    pub fn CreateCompatibleDC(hdc: HDC) -> HDC;
    pub fn DeleteDC(hdc: HDC) -> BOOL;
    pub fn CreateDIBSection(
        hdc: HDC,
        pbmi: *const BitmapInfo,
        usage: UINT,
        ppvBits: *mut *mut c_void,
        hSection: HANDLE,
        offset: DWORD,
    ) -> HBITMAP;
    pub fn SelectObject(hdc: HDC, h: HGDIOBJ) -> HGDIOBJ;
    pub fn DeleteObject(ho: HGDIOBJ) -> BOOL;
}

#[cfg(feature = "full")]
#[link(name = "d2d1")]
extern "system" {
    pub fn D2D1CreateFactory(
        factoryType: i32,
        riid: *const Guid,
        pFactoryOptions: *const c_void,
        ppIFactory: *mut *mut c_void,
    ) -> HRESULT;
}

#[cfg(feature = "full")]
#[link(name = "dwrite")]
extern "system" {
    pub fn DWriteCreateFactory(
        factoryType: i32,
        iid: *const Guid,
        factory: *mut *mut c_void,
    ) -> HRESULT;
}

#[cfg(feature = "full")]
#[link(name = "shcore")]
extern "system" {
    pub fn GetDpiForMonitor(
        hmonitor: HMONITOR,
        dpiType: i32,
        dpiX: *mut UINT,
        dpiY: *mut UINT,
    ) -> HRESULT;
}

#[cfg(feature = "full")]
#[link(name = "shlwapi")]
extern "system" {
    pub fn SHCreateMemStream(pInit: *const u8, cbInit: UINT) -> *mut c_void;
}

// --- Helper functions ---

#[inline]
pub fn make_int_resource(id: u16) -> *const u16 {
    id as usize as *const u16
}

#[inline]
pub fn primary_lang_id(lgid: u16) -> u16 {
    lgid & 0x03ff
}

pub fn to_wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn to_wide_units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

pub fn copy_wide_trunc(dst: &mut [u16], s: &str) {
    if dst.is_empty() {
        return;
    }
    let mut i = 0;
    for unit in s.encode_utf16() {
        if i + 1 >= dst.len() {
            break;
        }
        dst[i] = unit;
        i += 1;
    }
    dst[i] = 0;
}

#[inline]
pub fn is_high_surrogate(c: u16) -> bool {
    (0xD800..=0xDBFF).contains(&c)
}

#[inline]
pub fn is_low_surrogate(c: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predefined_hkeys_sign_extend_on_64bit() {
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(HKEY_CLASSES_ROOT as usize, 0xFFFF_FFFF_8000_0000);
            assert_eq!(HKEY_CURRENT_USER as usize, 0xFFFF_FFFF_8000_0001);
            assert_eq!(HKEY_LOCAL_MACHINE as usize, 0xFFFF_FFFF_8000_0002);
        }
        #[cfg(target_pointer_width = "32")]
        {
            assert_eq!(HKEY_CLASSES_ROOT as usize, 0x8000_0000);
            assert_eq!(HKEY_CURRENT_USER as usize, 0x8000_0001);
            assert_eq!(HKEY_LOCAL_MACHINE as usize, 0x8000_0002);
        }
    }
}
