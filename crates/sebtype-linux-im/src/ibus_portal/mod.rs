//! SebType IBus Portal frontend (`org.freedesktop.portal.IBus` over `sd-bus`).
//!
//! Exports the `org.freedesktop.IBus.Portal` factory and per-client
//! `org.freedesktop.IBus.InputContext` / `org.freedesktop.IBus.Service` D-Bus objects.

mod bus;
mod context;
mod portal;
#[cfg(has_system_libs)]
mod signals;
pub mod ibus;

pub use crate::app::EventLoopPtr;
pub use bus::BusPtr;
pub use context::IbusContext;
pub use portal::IbusPortal;
