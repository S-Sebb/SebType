// SebType Windows input method server crate (#870 Phase 4A).
// Portable protocol, gate, server-context, and Rime migration modules compile and test on both
// Linux and Windows; Win32 named-pipe transport and server runtime compile on Windows.
// Apache-2.0, SebType.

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
