// SebType Windows TSF text services (`sebtype.dll` and `sebtype-en.dll`, #870 Phase 4B).
// Portable layout, tray-menu, and Win32 .res modules compile and test on both Linux and Windows;
// COM/TSF, Direct2D/DirectWrite, and Win32 tray modules compile on Windows.
// Apache-2.0, SebType.

pub mod candidate_layout;
pub mod res_writer;
pub mod resource;
pub mod tray_util;

#[cfg(feature = "full")]
pub use sebtype_win_server::protocol;

#[cfg(windows)]
pub mod com;
#[cfg(windows)]
pub mod en_service;
#[cfg(windows)]
pub mod guids;
#[cfg(windows)]
pub mod reg_util;
#[cfg(windows)]
pub mod win32;

#[cfg(all(windows, feature = "full"))]
pub mod candidate_window;
#[cfg(all(windows, feature = "full"))]
pub mod dll;
#[cfg(all(windows, feature = "full"))]
pub mod edit;
#[cfg(all(windows, feature = "full"))]
pub mod edit_session;
#[cfg(all(windows, feature = "full"))]
pub mod langbar;
#[cfg(all(windows, feature = "full"))]
pub mod textservice;
