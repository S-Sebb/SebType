//! Desktop-only window configuration helpers (`#[cfg(not(target_os = "android"))]`),
//! including Windows RDP / software-only chrome detection (#471).

use rune::WindowOptions;

/// Returns `true` when the desktop host should create an opaque borderless window
/// (`transparent(false)`) instead of a transparent frameless window (`transparent(true)`).
///
/// Why this matters on Windows (#471, Phase 0 §2.2):
/// - Opaque Windows main windows open on Rune's `CpuPainter` (`CpuFirst::Auto`), detect
///   software-only DXGI adapters (WARP / RDP), and stay permanently on GDI `CpuPainter`.
/// - Transparent Windows main windows skip `CpuPainter` and require DX12 + DirectComposition,
///   which on GPU-less RDP/VM sessions can hit `d3d10warp.dll` issues or fail without a GPU.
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
        is_windows_remote_session()
    }
    #[cfg(not(windows))]
    {
        false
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

/// Builds SebType's desktop [`WindowOptions`], keeping frameless Picnic chrome while switching
/// cleanly to `transparent(false)` on Windows RDP / software-only sessions.
pub fn window_options(min_size: (f32, f32), opaque_chrome: bool) -> WindowOptions {
    WindowOptions::default()
        .borderless(true)
        .transparent(!opaque_chrome)
        .resizable(true)
        .min_size(min_size)
        .windows(|w| w.undecorated_shadow(false))
}
