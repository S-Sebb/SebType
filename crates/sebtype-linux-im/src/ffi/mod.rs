// Thin FFI bindings to ABI-stable Linux/Fedora system libraries. Zero third-party crates.
// Apache-2.0, SebType.

pub mod libc_sys;

#[cfg(has_system_libs)]
pub mod cairo_pango;
#[cfg(has_system_libs)]
pub mod png;
#[cfg(has_system_libs)]
pub mod systemd;
#[cfg(has_system_libs)]
pub mod wayland;
#[cfg(has_system_libs)]
pub mod xcb;
#[cfg(has_system_libs)]
pub mod xkb;
