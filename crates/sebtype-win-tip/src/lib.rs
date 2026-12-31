//! SebType Windows TSF text services (`sebtype.dll` and `sebtype-en.dll`).
//!
//! Portable layout, tray-menu, and Win32 `.res` modules compile and test on both
//! Linux and Windows; COM/TSF, Direct2D/DirectWrite, and Win32 tray modules
//! compile on Windows targets.

pub mod candidate_layout;
pub mod res_writer;
pub mod resource;
pub mod surrounding;
pub mod tray_util;
pub mod ui_element;

#[cfg(feature = "full")]
pub use sebtype_win_server::protocol;

#[cfg(windows)]
pub(crate) mod com;
#[cfg(windows)]
pub mod en_service;
#[cfg(windows)]
pub mod guids;
#[cfg(windows)]
pub(crate) mod reg_util;
#[cfg(windows)]
pub mod win32;

#[cfg(all(windows, feature = "full"))]
pub(crate) mod candidate_window;
#[cfg(all(windows, feature = "full"))]
pub mod dll;
#[cfg(all(windows, feature = "full"))]
pub(crate) mod edit;
#[cfg(all(windows, feature = "full"))]
pub(crate) mod edit_session;
#[cfg(all(windows, feature = "full"))]
pub(crate) mod langbar;
#[cfg(all(windows, feature = "full"))]
pub(crate) mod textservice;
