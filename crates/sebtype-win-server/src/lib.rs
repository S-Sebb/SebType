//! SebType Windows input method server (`sebtype-server.exe`).
//!
//! Portable protocol, gate, server-context, and legacy Rime migration modules compile and test on
//! both Linux and Windows; Win32 named-pipe transport and the server runtime compile on Windows.

pub mod gate;
pub mod protocol;
pub mod rime_migrate;
pub mod server_context;

#[cfg(windows)]
pub mod pipe;
#[cfg(all(windows, feature = "server"))]
pub mod server;
#[cfg(windows)]
pub(crate) mod win32;
