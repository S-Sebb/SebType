//! SebType XIM server (`XMODIFIERS=@im=sebtype` over raw `libxcb` + `libxkbcommon`).

pub mod xim;

mod handler;
mod session;

#[cfg(has_system_libs)]
pub mod live;

pub use session::{XimProtocol, XimTransportSink};

#[cfg(has_system_libs)]
pub use live::XimServer;
