//! SebType Wayland Input Method frontend (`zwp_input_method_v1` + `plasma-window-management`).

pub mod wayland;

mod keys;
mod state;
mod surrounding;

#[cfg(has_system_libs)]
pub mod live;

pub use state::{SessionClock, WaylandContextSink, WaylandImSession, LATE_APP_ID_GRACE};

#[cfg(has_system_libs)]
pub use live::{WaylandDisplaySource, WaylandIm};
