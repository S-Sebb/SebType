//! Desktop-only window configuration helpers (`#[cfg(not(target_os = "android"))]`),
//! including Windows RDP / software-only VM detection (#471), Windows 11 DWM square-corner &
//! border-none styling, and platform app/taskbar icon setup.

use rune::{WindowHandle, WindowOptions};

/// Returns `true` when the desktop host should create an opaque borderless window
/// (`transparent(false)`) instead of a transparent frameless window (`transparent(true)`).
///
/// Why this matters on Windows (#471, Phase 0 §2.2):
/// - Opaque Windows main windows open on Rune's `CpuPainter` (`CpuFirst::Auto`), detect
///   software-only DXGI adapters (WARP / RDP / GPU-less VMs), and stay permanently on GDI
///   `CpuPainter`.
/// - Transparent Windows main windows skip `CpuPainter` and require DX12 + DirectComposition,
///   which on GPU-less RDP or local VM sessions can hit `d3d10warp.dll` issues or fail without a
///   hardware GPU.
/// - `SEBTYPE_SOFTWARE_CHROME=1` (or `true`) forces opaque chrome for testing; `=0` forces
///   transparent chrome.
pub fn prefer_opaque_chrome() -> bool {
    if let Ok(val) = std::env::var("SEBTYPE_SOFTWARE_CHROME") {
        let v = val.trim();
        if v == "1" || v.eq_ignore_ascii_case("true") {
            return true;
        }
        if v == "0" || v.eq_ignore_ascii_case("false") {
            return false;
        }
    }
    #[cfg(windows)]
    {
        is_windows_remote_session() || !has_windows_hardware_dxgi_adapter()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Registers SebType's native application & taskbar icon before opening windows:
/// - On Windows, loads the multi-resolution icon resource embedded by `pc/configurator/build.rs`
///   at ordinal `1` so both `ICON_SMALL` and `ICON_BIG` (taskbar / Alt-Tab) render crisp sizes.
/// - On Linux (X11 / WMs that inspect `_NET_WM_ICON`), supplies SebType's PNG mascot.
pub fn configure_app_icon() {
    #[cfg(windows)]
    {
        rune::set_app_icon_resource(1);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = rune::set_app_icon(crate::art::MASCOT_PNG);
    }
}

/// Applies Windows 11 DWM frameless window styling on creation/recreation:
/// - `DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND` so Windows 11 does not clip our custom
///   notched Picnic frame or transparent shadow margins.
/// - `DWMWA_BORDER_COLOR = DWMWA_COLOR_NONE` so Windows 11 does not paint a 1 px grey border
///   around our transparent outer margins.
///
/// Harmlessly ignored on Windows 10 / Server 2022 and a no-op on non-Windows platforms.
pub fn apply_windows_chrome(handle: &WindowHandle) {
    #[cfg(windows)]
    {
        use rune::raw_window_handle::RawWindowHandle;
        let _ = handle.with_raw_handle(|raw| {
            if let RawWindowHandle::Win32(win32) = raw.as_raw() {
                apply_win32_dwm_attributes(win32.hwnd.get());
            }
        });
    }
    #[cfg(not(windows))]
    {
        let _ = handle;
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn is_windows_remote_session() -> bool {
    // Win32 `SM_REMOTESESSION = 0x1000` (user32.dll).
    const SM_REMOTESESSION: i32 = 0x1000;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetSystemMetrics(index: i32) -> i32;
    }
    // SAFETY: `GetSystemMetrics` is a pure read-only Win32 query taking a constant metric ID.
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win32_ffi {
    use std::ffi::{CStr, c_char, c_void};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryA(name: *const c_char) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, proc_name: *const c_char) -> *const c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }

    /// RAII guard for a Win32 `HMODULE` returned by `LoadLibraryA`.
    pub(super) struct LoadedLibrary(*mut c_void);

    impl LoadedLibrary {
        pub(super) fn load(name: &CStr) -> Option<Self> {
            // SAFETY: `name` is a valid NUL-terminated C string.
            let module = unsafe { LoadLibraryA(name.as_ptr()) };
            if module.is_null() {
                None
            } else {
                Some(Self(module))
            }
        }

        pub(super) fn symbol(&self, name: &CStr) -> Option<*const c_void> {
            // SAFETY: `self.0` is a live `HMODULE` owned by `self` and `name` is NUL-terminated.
            let proc = unsafe { GetProcAddress(self.0, name.as_ptr()) };
            if proc.is_null() { None } else { Some(proc) }
        }
    }

    impl Drop for LoadedLibrary {
        fn drop(&mut self) {
            // SAFETY: `self.0` was returned non-null by `LoadLibraryA` and is freed once here.
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }

    type ReleaseFn = unsafe extern "system" fn(this: *mut c_void) -> u32;

    /// Minimal RAII guard for an owning COM `IUnknown*` interface pointer (`Release` = vtable slot 2).
    pub(super) struct ComObject(*mut c_void);

    impl ComObject {
        /// Takes ownership of a non-null COM interface pointer.
        ///
        /// # Safety
        /// `ptr` must be a valid COM object pointer whose vtable implements `IUnknown`
        /// (`Release` at slot 2) and whose refcount is owned by the caller.
        pub(super) unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
            if ptr.is_null() { None } else { Some(Self(ptr)) }
        }

        #[inline]
        pub(super) fn as_ptr(&self) -> *mut c_void {
            self.0
        }

        /// Reads function pointer at `slot` from this COM object's vtable.
        ///
        /// # Safety
        /// `slot` must be within the object's COM interface vtable.
        pub(super) unsafe fn vtable_slot(&self, slot: usize) -> *const c_void {
            // SAFETY: COM objects begin with a pointer to a static vtable array; caller ensures `slot` is in bounds.
            unsafe {
                let vtbl = *(self.0 as *const *const *const c_void);
                *vtbl.add(slot)
            }
        }
    }

    impl Drop for ComObject {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a live COM `IUnknown*` owned by `self`; slot 2 is `IUnknown::Release`.
            unsafe {
                let release: ReleaseFn = std::mem::transmute(self.vtable_slot(2));
                release(self.0);
            }
        }
    }
}

/// Returns `true` if DXGI reports at least one hardware (non-WARP, non-remote) display adapter.
/// Loads `dxgi.dll` dynamically so GPU-less environments lacking DXGI stay on GDI `CpuPainter`.
#[cfg(windows)]
#[allow(unsafe_code)]
fn has_windows_hardware_dxgi_adapter() -> bool {
    use std::ffi::c_void;
    use win32_ffi::{ComObject, LoadedLibrary};

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    // IID_IDXGIFactory1 = {770aae78-f26f-4dba-a829-253c83d1b387}
    const IID_IDXGI_FACTORY1: Guid = Guid {
        data1: 0x770a_ae78,
        data2: 0xf26f,
        data3: 0x4dba,
        data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    };

    const DXGI_ADAPTER_FLAG_REMOTE: u32 = 1;
    const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;

    #[repr(C)]
    struct Luid {
        low_part: u32,
        high_part: i32,
    }

    #[repr(C)]
    struct DxgiAdapterDesc1 {
        description: [u16; 128],
        vendor_id: u32,
        device_id: u32,
        sub_sys_id: u32,
        revision: u32,
        dedicated_video_memory: usize,
        dedicated_system_memory: usize,
        shared_system_memory: usize,
        adapter_luid: Luid,
        flags: u32,
    }

    type CreateDxgiFactory1Fn =
        unsafe extern "system" fn(riid: *const Guid, factory: *mut *mut c_void) -> i32;
    type EnumAdapters1Fn =
        unsafe extern "system" fn(this: *mut c_void, adapter: u32, out: *mut *mut c_void) -> i32;
    type GetDesc1Fn =
        unsafe extern "system" fn(this: *mut c_void, desc: *mut DxgiAdapterDesc1) -> i32;

    let Some(module) = LoadedLibrary::load(c"dxgi.dll") else {
        return false;
    };
    let Some(proc) = module.symbol(c"CreateDXGIFactory1") else {
        return false;
    };

    // SAFETY: `CreateDXGIFactory1` has the documented Win32 DXGI signature and returns an owning
    // `IDXGIFactory1*` wrapped immediately in `ComObject` (released before `module` drops).
    let Some(factory) = (unsafe {
        let create_factory: CreateDxgiFactory1Fn = std::mem::transmute(proc);
        let mut raw_factory: *mut c_void = std::ptr::null_mut();
        if create_factory(&IID_IDXGI_FACTORY1, &mut raw_factory) < 0 {
            return false;
        }
        ComObject::from_raw(raw_factory)
    }) else {
        return false;
    };

    // SAFETY: `IDXGIFactory1::EnumAdapters1` is vtable slot 12 and `IDXGIAdapter1::GetDesc1` is
    // vtable slot 10. Each returned `IDXGIAdapter1*` is wrapped in `ComObject` for RAII release.
    unsafe {
        let enum_adapters1: EnumAdapters1Fn = std::mem::transmute(factory.vtable_slot(12));
        let mut index = 0u32;
        loop {
            let mut raw_adapter: *mut c_void = std::ptr::null_mut();
            if enum_adapters1(factory.as_ptr(), index, &mut raw_adapter) < 0 {
                break;
            }
            let Some(adapter) = ComObject::from_raw(raw_adapter) else {
                break;
            };
            let get_desc1: GetDesc1Fn = std::mem::transmute(adapter.vtable_slot(10));
            let mut desc: DxgiAdapterDesc1 = std::mem::zeroed();
            if get_desc1(adapter.as_ptr(), &mut desc) >= 0 {
                let sw_or_remote =
                    (desc.flags & (DXGI_ADAPTER_FLAG_SOFTWARE | DXGI_ADAPTER_FLAG_REMOTE)) != 0;
                // Microsoft Basic Render Driver uses vendor 0x1414, device 0x008C.
                let basic_render = desc.vendor_id == 0x1414 && desc.device_id == 0x008C;
                if !sw_or_remote && !basic_render {
                    return true;
                }
            }
            index = index.saturating_add(1);
        }
    }
    false
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn apply_win32_dwm_attributes(hwnd: isize) {
    use std::ffi::c_void;
    use win32_ffi::LoadedLibrary;

    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_DONOTROUND: u32 = 1;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;

    type DwmSetWindowAttributeFn = unsafe extern "system" fn(
        hwnd: *mut c_void,
        attr: u32,
        value: *const c_void,
        size: u32,
    ) -> i32;

    let Some(module) = LoadedLibrary::load(c"dwmapi.dll") else {
        return;
    };
    let Some(proc) = module.symbol(c"DwmSetWindowAttribute") else {
        return;
    };

    // SAFETY: `DwmSetWindowAttribute` has the documented Win32 DWM signature and receives valid
    // 4-byte stack attribute values for the live `hwnd`. `module` stays loaded for the call.
    unsafe {
        let set_attr: DwmSetWindowAttributeFn = std::mem::transmute(proc);
        let hwnd_ptr = hwnd as *mut c_void;
        let corner = DWMWCP_DONOTROUND;
        let _ = set_attr(
            hwnd_ptr,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        let border = DWMWA_COLOR_NONE;
        let _ = set_attr(
            hwnd_ptr,
            DWMWA_BORDER_COLOR,
            (&raw const border).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

/// Builds SebType's desktop [`WindowOptions`], keeping frameless Picnic chrome while switching
/// cleanly to `transparent(false)` on Windows RDP / GPU-less VM sessions.
pub fn window_options(min_size: (f32, f32), opaque_chrome: bool) -> WindowOptions {
    WindowOptions::default()
        .borderless(true)
        .transparent(!opaque_chrome)
        .resizable(true)
        .min_size(min_size)
        .windows(|w| w.undecorated_shadow(false))
}
