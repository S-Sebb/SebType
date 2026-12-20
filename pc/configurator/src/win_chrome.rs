//! Windows-specific chrome setup for SebType's custom Picnic title bar (#847).

use slint::winit_030::winit::{
    platform::windows::{CornerPreference, IconExtWindows, WindowAttributesExtWindows},
    window::{Icon, WindowAttributes},
};

/// Selects Slint's winit backend with Windows window attributes suited to SebType's
/// transparent frameless `WindowFrame`.
pub fn select_backend() -> Result<(), slint::PlatformError> {
    slint::BackendSelector::new()
        .with_winit_window_attributes_hook(configure_window_attributes)
        .select()
}

fn configure_window_attributes(attrs: WindowAttributes) -> WindowAttributes {
    // Picnic draws its own notched outline and hard drop shadow (and System style draws its own
    // frame) on a transparent surface. On Windows 11, disable DWM's automatic corner rounding and
    // 1 px window border so they don't clip or outline the transparent outer margins; on
    // Windows 10 / Server 2022, DwmSetWindowAttribute ignores those attributes harmlessly.
    // Also populate ICON_BIG (taskbar / Alt+Tab) from the multi-resolution icon resource embedded
    // by build.rs (ordinal 1), since Slint's pre-creation window icon only sets ICON_SMALL.
    let mut attrs = attrs
        .with_undecorated_shadow(false)
        .with_corner_preference(CornerPreference::DoNotRound)
        .with_border_color(None);
    if let Ok(icon) = Icon::from_resource(1, None) {
        attrs = attrs.with_taskbar_icon(Some(icon));
    }
    attrs
}
