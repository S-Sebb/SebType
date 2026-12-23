// SebType Apache-2.0 system tray (org.kde.StatusNotifierItem + com.canonical.dbusmenu over sd-bus).
// Written from scratch for SebType. Apache-2.0, SebType.
use std::path::Path;

use sebtype_core::{MenuItem, MenuItemKind};

#[cfg(has_system_libs)]
use std::cell::RefCell;
#[cfg(has_system_libs)]
use std::collections::{HashMap, HashSet};
#[cfg(has_system_libs)]
use std::ffi::{c_char, c_int, c_void, CStr, CString};
#[cfg(has_system_libs)]
use std::fmt::Write as _;
#[cfg(has_system_libs)]
use std::fs;
#[cfg(has_system_libs)]
use std::ptr;
#[cfg(has_system_libs)]
use std::rc::Rc;

#[cfg(has_system_libs)]
use sebtype_core::lang_name;

#[cfg(has_system_libs)]
use crate::app::SebTypeApp;
#[cfg(has_system_libs)]
use crate::ffi::libc_sys;
#[cfg(has_system_libs)]
use crate::ffi::png::{
    png_image, png_image_begin_read_from_file, png_image_finish_read, png_image_free,
    PNG_FORMAT_RGBA,
};
#[cfg(has_system_libs)]
use crate::ffi::systemd::{
    self, sd_bus, sd_bus_add_object_vtable, sd_bus_attach_event, sd_bus_call_method_async,
    sd_bus_detach_event, sd_bus_emit_signal, sd_bus_error, sd_bus_error_set,
    sd_bus_flush_close_unref, sd_bus_get_unique_name, sd_bus_match_signal, sd_bus_message,
    sd_bus_message_append_array, sd_bus_message_append_basic, sd_bus_message_close_container,
    sd_bus_message_enter_container, sd_bus_message_exit_container, sd_bus_message_get_error,
    sd_bus_message_is_method_error, sd_bus_message_new_method_return,
    sd_bus_message_open_container, sd_bus_message_read, sd_bus_message_read_basic,
    sd_bus_message_skip, sd_bus_message_unref, sd_bus_open_user, sd_bus_reply_method_return,
    sd_bus_send, sd_bus_slot, sd_bus_vtable, sd_event, sd_event_add_time, sd_event_now,
    sd_event_source, sd_event_source_set_enabled, sd_event_source_set_time, vtable_end,
    vtable_method, vtable_property, vtable_signal, vtable_start, SD_BUS_ERROR_INVALID_ARGS,
    SD_BUS_ERROR_UNKNOWN_PROPERTY, SD_BUS_VTABLE_PROPERTY_CONST, SD_BUS_VTABLE_UNPRIVILEGED,
    SD_EVENT_ONESHOT,
};

/// Decoded PNG pixmap in SNI network-byte-order straight ARGB32 (A, R, G, B).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TrayPixmap {
    pub width: i32,
    pub height: i32,
    pub argb: Vec<u8>,
}

/// Loads a single PNG file and converts it to straight ARGB32 (big-endian: A, R, G, B per pixel).
#[cfg(has_system_libs)]
pub fn load_png_as_argb32(png_path: &Path) -> Option<TrayPixmap> {
    let c_path = CString::new(png_path.to_string_lossy().as_bytes()).ok()?;
    let mut img = png_image::default();
    // SAFETY: `img` is zero-initialized with `version = PNG_IMAGE_VERSION`, `c_path` is NUL-terminated,
    // and `png_image_free` is called on every exit path.
    let ok = unsafe { png_image_begin_read_from_file(&mut img, c_path.as_ptr()) };
    if ok == 0 {
        // SAFETY: Releases libpng resources allocated by `png_image_begin_read_from_file`.
        unsafe { png_image_free(&mut img) };
        return None;
    }
    let width = img.width;
    let height = img.height;
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        // SAFETY: Releases libpng resources allocated by `png_image_begin_read_from_file`.
        unsafe { png_image_free(&mut img) };
        return None;
    }
    img.format = PNG_FORMAT_RGBA;
    let byte_count = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let mut rgba = vec![0u8; byte_count];
    // SAFETY: `rgba` has exact size `width * height * 4` matching `PNG_FORMAT_RGBA`; `png_image_free`
    // is invoked unconditionally right after.
    let ok = unsafe {
        let r = png_image_finish_read(
            &mut img,
            ptr::null(),
            rgba.as_mut_ptr() as *mut c_void,
            0,
            ptr::null_mut(),
        );
        png_image_free(&mut img);
        r
    };
    if ok == 0 {
        return None;
    }

    let mut argb = vec![0u8; byte_count];
    for (src, dst) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(argb.as_chunks_mut::<4>().0.iter_mut())
    {
        dst[0] = src[3]; // A
        dst[1] = src[0]; // R
        dst[2] = src[1]; // G
        dst[3] = src[2]; // B
    }
    Some(TrayPixmap {
        width: width as i32,
        height: height as i32,
        argb,
    })
}

#[cfg(not(has_system_libs))]
pub fn load_png_as_argb32(_png_path: &Path) -> Option<TrayPixmap> {
    None
}

/// Loads all multi-DPI sizes of `<trayDir>/<size>/<iconName>.png`, sorted ascending by size.
#[cfg(has_system_libs)]
pub fn load_tray_pixmaps_for_icon(tray_dir: &Path, icon_name: &str) -> Vec<TrayPixmap> {
    if !tray_dir.is_dir() {
        return Vec::new();
    }
    let mut sized_files: Vec<(i32, std::path::PathBuf)> = Vec::new();
    let Ok(entries) = fs::read_dir(tray_dir) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(size) = name.parse::<i32>() else {
            continue;
        };
        if size <= 0 {
            continue;
        }
        let png_path = path.join(format!("{icon_name}.png"));
        if png_path.is_file() {
            sized_files.push((size, png_path));
        }
    }
    sized_files.sort_by_key(|(size, _)| *size);
    let mut pixmaps = Vec::with_capacity(sized_files.len());
    for (_, path) in sized_files {
        if let Some(pm) = load_png_as_argb32(&path) {
            pixmaps.push(pm);
        }
    }
    pixmaps
}

#[cfg(not(has_system_libs))]
pub fn load_tray_pixmaps_for_icon(_tray_dir: &Path, _icon_name: &str) -> Vec<TrayPixmap> {
    Vec::new()
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum TrayMenuEntryKind {
    CoreItem,
    Separator,
    Restart,
    Exit,
}

#[derive(Debug, Clone)]
pub struct TrayMenuEntry {
    pub id: i32,
    pub kind: TrayMenuEntryKind,
    pub core_item: MenuItem,
    pub label: String,
    pub icon_name: String,
    pub is_radio: bool,
    pub checked: bool,
    pub enabled: bool,
}

impl PartialEq for TrayMenuEntry {
    fn eq(&self, o: &Self) -> bool {
        self.id == o.id
            && self.kind == o.kind
            && self.label == o.label
            && self.icon_name == o.icon_name
            && self.is_radio == o.is_radio
            && self.checked == o.checked
            && self.enabled == o.enabled
            && self.core_item.kind == o.core_item.kind
            && self.core_item.lang == o.core_item.lang
    }
}
impl Eq for TrayMenuEntry {}

/// Pure DBusMenu state model: converts Core::menu() into numbered menu entries and tracks revision increments.
#[derive(Debug, Default)]
pub struct TrayMenuModel {
    revision: u32,
    entries: Vec<TrayMenuEntry>,
}

impl TrayMenuModel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn rebuild(&mut self, core_menu: &[MenuItem]) -> bool {
        let mut next: Vec<TrayMenuEntry> = Vec::with_capacity(core_menu.len() + 3);
        let push_sep = |v: &mut Vec<TrayMenuEntry>| {
            if let Some(last) = v.last() {
                if last.kind != TrayMenuEntryKind::Separator {
                    v.push(TrayMenuEntry {
                        id: 0,
                        kind: TrayMenuEntryKind::Separator,
                        core_item: MenuItem::separator(),
                        label: String::new(),
                        icon_name: String::new(),
                        is_radio: false,
                        checked: false,
                        enabled: true,
                    });
                }
            }
        };

        for item in core_menu {
            if item.kind == MenuItemKind::Separator {
                push_sep(&mut next);
                continue;
            }
            let (icon_name, is_radio, checked) = if item.kind == MenuItemKind::Language {
                (format!("sebtype-{}", item.icon), true, item.checked)
            } else {
                (String::new(), false, false)
            };
            next.push(TrayMenuEntry {
                id: 0,
                kind: TrayMenuEntryKind::CoreItem,
                core_item: item.clone(),
                label: item.label.clone(),
                icon_name,
                is_radio,
                checked,
                enabled: true,
            });
        }

        push_sep(&mut next);

        next.push(TrayMenuEntry {
            id: 0,
            kind: TrayMenuEntryKind::Restart,
            core_item: MenuItem::separator(),
            label: "Restart".to_string(),
            icon_name: "view-refresh".to_string(),
            is_radio: false,
            checked: false,
            enabled: true,
        });
        next.push(TrayMenuEntry {
            id: 0,
            kind: TrayMenuEntryKind::Exit,
            core_item: MenuItem::separator(),
            label: "Exit".to_string(),
            icon_name: "application-exit".to_string(),
            is_radio: false,
            checked: false,
            enabled: true,
        });

        for (i, entry) in next.iter_mut().enumerate() {
            entry.id = (i + 1) as i32;
        }

        if next == self.entries && self.revision > 0 {
            return false;
        }
        self.entries = next;
        self.revision += 1;
        true
    }

    pub fn revision(&self) -> u32 {
        self.revision
    }

    pub fn entries(&self) -> &[TrayMenuEntry] {
        &self.entries
    }

    pub fn find_by_id(&self, id: i32) -> Option<&TrayMenuEntry> {
        self.entries.iter().find(|e| e.id == id)
    }
}

/// Accumulates StatusNotifierItem::Scroll deltas (120 units per detent on vertical axis).
#[derive(Debug, Default)]
pub struct ScrollAccumulator {
    accum: i32,
}

impl ScrollAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, delta: i32, orientation: &str) -> i32 {
        if !orientation.eq_ignore_ascii_case("vertical") {
            return 0;
        }
        self.accum += delta;
        let steps = self.accum / 120;
        self.accum -= steps * 120;
        steps
    }

    pub fn reset(&mut self) {
        self.accum = 0;
    }
}

#[cfg(has_system_libs)]
pub mod live {
    use super::*;

    const WATCHER_SERVICE: &[u8] = b"org.kde.StatusNotifierWatcher\0";
    const WATCHER_PATH: &[u8] = b"/StatusNotifierWatcher\0";
    const WATCHER_INTERFACE: &[u8] = b"org.kde.StatusNotifierWatcher\0";
    const SNI_PATH: &[u8] = b"/StatusNotifierItem\0";
    const SNI_INTERFACE: &[u8] = b"org.kde.StatusNotifierItem\0";
    const MENU_PATH: &[u8] = b"/MenuBar\0";
    const MENU_INTERFACE: &[u8] = b"com.canonical.dbusmenu\0";

    const WATCHER_REGISTER_DELAY_MS: u64 = 300;
    const MENU_CLICK_DELAY_US: u64 = 30_000;

    fn wants_property(filter: &HashSet<String>, name: &str) -> bool {
        filter.is_empty() || filter.contains(name)
    }

    unsafe fn append_string_prop(reply: *mut sd_bus_message, key: &[u8], val: &str) -> c_int {
        let mut r = sd_bus_message_open_container(reply, b'e' as c_char, c"sv".as_ptr());
        if r < 0 {
            return r;
        }
        r = sd_bus_message_append_basic(reply, b's' as c_char, key.as_ptr() as *const c_void);
        if r < 0 {
            return r;
        }
        r = sd_bus_message_open_container(reply, b'v' as c_char, c"s".as_ptr());
        if r < 0 {
            return r;
        }
        let cval = CString::new(val).unwrap_or_default();
        r = sd_bus_message_append_basic(reply, b's' as c_char, cval.as_ptr() as *const c_void);
        if r < 0 {
            return r;
        }
        r = sd_bus_message_close_container(reply);
        if r < 0 {
            return r;
        }
        sd_bus_message_close_container(reply)
    }

    unsafe fn append_bool_prop(reply: *mut sd_bus_message, key: &[u8], val: bool) -> c_int {
        let mut r = sd_bus_message_open_container(reply, b'e' as c_char, c"sv".as_ptr());
        if r < 0 {
            return r;
        }
        r = sd_bus_message_append_basic(reply, b's' as c_char, key.as_ptr() as *const c_void);
        if r < 0 {
            return r;
        }
        r = sd_bus_message_open_container(reply, b'v' as c_char, c"b".as_ptr());
        if r < 0 {
            return r;
        }
        let b: c_int = if val { 1 } else { 0 };
        r = sd_bus_message_append_basic(
            reply,
            b'b' as c_char,
            (&b as *const c_int) as *const c_void,
        );
        if r < 0 {
            return r;
        }
        r = sd_bus_message_close_container(reply);
        if r < 0 {
            return r;
        }
        sd_bus_message_close_container(reply)
    }

    unsafe fn append_int_prop(reply: *mut sd_bus_message, key: &[u8], val: i32) -> c_int {
        let mut r = sd_bus_message_open_container(reply, b'e' as c_char, c"sv".as_ptr());
        if r < 0 {
            return r;
        }
        r = sd_bus_message_append_basic(reply, b's' as c_char, key.as_ptr() as *const c_void);
        if r < 0 {
            return r;
        }
        r = sd_bus_message_open_container(reply, b'v' as c_char, c"i".as_ptr());
        if r < 0 {
            return r;
        }
        r = sd_bus_message_append_basic(
            reply,
            b'i' as c_char,
            (&val as *const i32) as *const c_void,
        );
        if r < 0 {
            return r;
        }
        r = sd_bus_message_close_container(reply);
        if r < 0 {
            return r;
        }
        sd_bus_message_close_container(reply)
    }

    unsafe fn append_entry_properties(
        reply: *mut sd_bus_message,
        entry: &TrayMenuEntry,
        filter: &HashSet<String>,
    ) -> c_int {
        let mut r = sd_bus_message_open_container(reply, b'a' as c_char, c"{sv}".as_ptr());
        if r < 0 {
            return r;
        }

        if entry.kind == TrayMenuEntryKind::Separator {
            if wants_property(filter, "type") {
                r = append_string_prop(reply, b"type\0", "separator");
                if r < 0 {
                    return r;
                }
            }
            if wants_property(filter, "visible") {
                r = append_bool_prop(reply, b"visible\0", true);
                if r < 0 {
                    return r;
                }
            }
        } else {
            if wants_property(filter, "label") {
                r = append_string_prop(reply, b"label\0", &entry.label);
                if r < 0 {
                    return r;
                }
            }
            if !entry.icon_name.is_empty() && wants_property(filter, "icon-name") {
                r = append_string_prop(reply, b"icon-name\0", &entry.icon_name);
                if r < 0 {
                    return r;
                }
            }
            if entry.is_radio {
                if wants_property(filter, "toggle-type") {
                    r = append_string_prop(reply, b"toggle-type\0", "radio");
                    if r < 0 {
                        return r;
                    }
                }
                if wants_property(filter, "toggle-state") {
                    r = append_int_prop(
                        reply,
                        b"toggle-state\0",
                        if entry.checked { 1 } else { 0 },
                    );
                    if r < 0 {
                        return r;
                    }
                }
            }
            if wants_property(filter, "enabled") {
                r = append_bool_prop(reply, b"enabled\0", entry.enabled);
                if r < 0 {
                    return r;
                }
            }
            if wants_property(filter, "visible") {
                r = append_bool_prop(reply, b"visible\0", true);
                if r < 0 {
                    return r;
                }
            }
        }

        sd_bus_message_close_container(reply)
    }

    unsafe fn append_root_properties(
        reply: *mut sd_bus_message,
        filter: &HashSet<String>,
    ) -> c_int {
        let mut r = sd_bus_message_open_container(reply, b'a' as c_char, c"{sv}".as_ptr());
        if r < 0 {
            return r;
        }
        if wants_property(filter, "children-display") {
            r = append_string_prop(reply, b"children-display\0", "submenu");
            if r < 0 {
                return r;
            }
        }
        sd_bus_message_close_container(reply)
    }

    unsafe fn append_entry_layout(
        reply: *mut sd_bus_message,
        entry: &TrayMenuEntry,
        filter: &HashSet<String>,
    ) -> c_int {
        let mut r = sd_bus_message_open_container(reply, b'r' as c_char, c"ia{sv}av".as_ptr());
        if r < 0 {
            return r;
        }
        r = sd_bus_message_append_basic(
            reply,
            b'i' as c_char,
            (&entry.id as *const i32) as *const c_void,
        );
        if r < 0 {
            return r;
        }
        r = append_entry_properties(reply, entry, filter);
        if r < 0 {
            return r;
        }
        r = sd_bus_message_open_container(reply, b'a' as c_char, c"v".as_ptr());
        if r < 0 {
            return r;
        }
        r = sd_bus_message_close_container(reply);
        if r < 0 {
            return r;
        }
        sd_bus_message_close_container(reply)
    }

    unsafe fn read_string_array(m: *mut sd_bus_message, out: &mut HashSet<String>) -> c_int {
        let mut r = sd_bus_message_enter_container(m, b'a' as c_char, c"s".as_ptr());
        if r < 0 {
            return r;
        }
        let mut s: *const c_char = ptr::null();
        loop {
            r = sd_bus_message_read_basic(
                m,
                b's' as c_char,
                (&mut s as *mut *const c_char) as *mut c_void,
            );
            if r <= 0 {
                break;
            }
            if !s.is_null() {
                out.insert(CStr::from_ptr(s).to_string_lossy().into_owned());
            }
        }
        if r < 0 {
            return r;
        }
        sd_bus_message_exit_container(m)
    }

    static SNI_VTABLE: [sd_bus_vtable; 27] = [
        vtable_start(0),
        vtable_property(
            b"Category\0",
            b"s\0",
            TrayService::get_sni_category,
            SD_BUS_VTABLE_PROPERTY_CONST,
        ),
        vtable_property(
            b"Id\0",
            b"s\0",
            TrayService::get_sni_id,
            SD_BUS_VTABLE_PROPERTY_CONST,
        ),
        vtable_property(
            b"Title\0",
            b"s\0",
            TrayService::get_sni_title,
            SD_BUS_VTABLE_PROPERTY_CONST,
        ),
        vtable_property(b"Status\0", b"s\0", TrayService::get_sni_status, 0),
        vtable_property(
            b"WindowId\0",
            b"i\0",
            TrayService::get_sni_window_id,
            SD_BUS_VTABLE_PROPERTY_CONST,
        ),
        vtable_property(b"IconName\0", b"s\0", TrayService::get_sni_empty_string, 0),
        vtable_property(
            b"IconPixmap\0",
            b"a(iiay)\0",
            TrayService::get_sni_icon_pixmap,
            0,
        ),
        vtable_property(
            b"OverlayIconName\0",
            b"s\0",
            TrayService::get_sni_empty_string,
            0,
        ),
        vtable_property(
            b"OverlayIconPixmap\0",
            b"a(iiay)\0",
            TrayService::get_sni_empty_pixmaps,
            0,
        ),
        vtable_property(
            b"AttentionIconName\0",
            b"s\0",
            TrayService::get_sni_empty_string,
            0,
        ),
        vtable_property(
            b"AttentionIconPixmap\0",
            b"a(iiay)\0",
            TrayService::get_sni_empty_pixmaps,
            0,
        ),
        vtable_property(
            b"AttentionMovieName\0",
            b"s\0",
            TrayService::get_sni_empty_string,
            0,
        ),
        vtable_property(
            b"ToolTip\0",
            b"(sa(iiay)ss)\0",
            TrayService::get_sni_tooltip,
            0,
        ),
        vtable_property(
            b"ItemIsMenu\0",
            b"b\0",
            TrayService::get_sni_item_is_menu,
            SD_BUS_VTABLE_PROPERTY_CONST,
        ),
        vtable_property(
            b"Menu\0",
            b"o\0",
            TrayService::get_sni_menu,
            SD_BUS_VTABLE_PROPERTY_CONST,
        ),
        vtable_property(
            b"IconThemePath\0",
            b"s\0",
            TrayService::get_sni_empty_string,
            SD_BUS_VTABLE_PROPERTY_CONST,
        ),
        vtable_method(
            b"Activate\0",
            b"ii\0",
            b"\0",
            TrayService::on_sni_activate,
            SD_BUS_VTABLE_UNPRIVILEGED,
        ),
        vtable_method(
            b"SecondaryActivate\0",
            b"ii\0",
            b"\0",
            TrayService::on_sni_noop_point,
            SD_BUS_VTABLE_UNPRIVILEGED,
        ),
        vtable_method(
            b"ContextMenu\0",
            b"ii\0",
            b"\0",
            TrayService::on_sni_noop_point,
            SD_BUS_VTABLE_UNPRIVILEGED,
        ),
        vtable_method(
            b"ProvideXdgActivationToken\0",
            b"s\0",
            b"\0",
            TrayService::on_sni_provide_token,
            SD_BUS_VTABLE_UNPRIVILEGED,
        ),
        vtable_method(
            b"Scroll\0",
            b"is\0",
            b"\0",
            TrayService::on_sni_scroll,
            SD_BUS_VTABLE_UNPRIVILEGED,
        ),
        vtable_signal(b"NewIcon\0", b"\0", 0),
        vtable_signal(b"NewToolTip\0", b"\0", 0),
        vtable_signal(b"NewStatus\0", b"s\0", 0),
        vtable_signal(b"NewTitle\0", b"\0", 0),
        vtable_end(),
    ];

    static MENU_VTABLE: [sd_bus_vtable; 13] = [
        vtable_start(0),
        vtable_property(
            b"Version\0",
            b"u\0",
            TrayService::get_menu_version,
            SD_BUS_VTABLE_PROPERTY_CONST,
        ),
        vtable_property(
            b"Status\0",
            b"s\0",
            TrayService::get_menu_status,
            SD_BUS_VTABLE_PROPERTY_CONST,
        ),
        vtable_property(
            b"TextDirection\0",
            b"s\0",
            TrayService::get_menu_text_direction,
            SD_BUS_VTABLE_PROPERTY_CONST,
        ),
        vtable_property(
            b"IconThemePath\0",
            b"as\0",
            TrayService::get_menu_icon_theme_path,
            SD_BUS_VTABLE_PROPERTY_CONST,
        ),
        vtable_method(
            b"GetLayout\0",
            b"iias\0",
            b"u(ia{sv}av)\0",
            TrayService::on_menu_get_layout,
            SD_BUS_VTABLE_UNPRIVILEGED,
        ),
        vtable_method(
            b"GetGroupProperties\0",
            b"aias\0",
            b"a(ia{sv})\0",
            TrayService::on_menu_get_group_properties,
            SD_BUS_VTABLE_UNPRIVILEGED,
        ),
        vtable_method(
            b"GetProperty\0",
            b"is\0",
            b"v\0",
            TrayService::on_menu_get_property,
            SD_BUS_VTABLE_UNPRIVILEGED,
        ),
        vtable_method(
            b"AboutToShow\0",
            b"i\0",
            b"b\0",
            TrayService::on_menu_about_to_show,
            SD_BUS_VTABLE_UNPRIVILEGED,
        ),
        vtable_method(
            b"Event\0",
            b"isvu\0",
            b"\0",
            TrayService::on_menu_event,
            SD_BUS_VTABLE_UNPRIVILEGED,
        ),
        vtable_signal(b"LayoutUpdated\0", b"ui\0", 0),
        vtable_signal(b"ItemsPropertiesUpdated\0", b"a(ia{sv})a(ias)\0", 0),
        vtable_end(),
    ];

    struct TrayState {
        watcher_match_slot: *mut sd_bus_slot,
        has_owner_slot: *mut sd_bus_slot,
        register_timer: *mut sd_event_source,
        click_timer: *mut sd_event_source,
        tray_bus: *mut sd_bus,
        sni_slot: *mut sd_bus_slot,
        menu_slot: *mut sd_bus_slot,
        register_call_slot: *mut sd_bus_slot,
        menu_model: TrayMenuModel,
        scroll: ScrollAccumulator,
        pending_click: Option<TrayMenuEntry>,
        pixmap_cache: HashMap<String, Vec<TrayPixmap>>,
        last_icon: String,
        last_tooltip_title: String,
    }

    pub struct TrayService {
        app: Rc<SebTypeApp>,
        session_bus: *mut sd_bus,
        event: *mut sd_event,
        state: RefCell<TrayState>,
    }

    impl TrayService {
        pub fn new(
            app: Rc<SebTypeApp>,
            session_bus: *mut sd_bus,
            event: *mut sd_event,
        ) -> Rc<Self> {
            Rc::new(Self {
                app,
                session_bus,
                event,
                state: RefCell::new(TrayState {
                    watcher_match_slot: ptr::null_mut(),
                    has_owner_slot: ptr::null_mut(),
                    register_timer: ptr::null_mut(),
                    click_timer: ptr::null_mut(),
                    tray_bus: ptr::null_mut(),
                    sni_slot: ptr::null_mut(),
                    menu_slot: ptr::null_mut(),
                    register_call_slot: ptr::null_mut(),
                    menu_model: TrayMenuModel::new(),
                    scroll: ScrollAccumulator::new(),
                    pending_click: None,
                    pixmap_cache: HashMap::new(),
                    last_icon: String::new(),
                    last_tooltip_title: String::new(),
                }),
            })
        }

        pub fn is_registered(&self) -> bool {
            !self.state.borrow().tray_bus.is_null()
        }

        pub fn start(self: &Rc<Self>) {
            if self.session_bus.is_null() || self.event.is_null() {
                return;
            }
            let (menu, icon, title) = self
                .app
                .with_core_mut(|c| (c.menu(), c.icon(), lang_name(c.language()).to_string()));
            {
                let mut st = self.state.borrow_mut();
                st.menu_model.rebuild(&menu);
                st.last_icon = icon;
                st.last_tooltip_title = title;
            }

            let weak_status = Rc::downgrade(self);
            self.app.add_status_listener(Rc::new(move || {
                if let Some(s) = weak_status.upgrade() {
                    s.update();
                }
            }));

            let weak_restart = Rc::downgrade(self);
            self.app.add_restart_listener(Rc::new(move || {
                if let Some(s) = weak_restart.upgrade() {
                    s.state.borrow_mut().pixmap_cache.clear();
                    s.update();
                }
            }));

            let weak_dbg = Rc::downgrade(self);
            self.app
                .add_debug_info_contributor(Rc::new(move |out: &mut String| {
                    if let Some(s) = weak_dbg.upgrade() {
                        let _ = writeln!(
                            out,
                            "tray_registered={}",
                            if s.is_registered() { "true" } else { "false" }
                        );
                    }
                }));

            let userdata = Rc::as_ptr(self) as *mut c_void;
            let mut match_slot = ptr::null_mut();
            let mut has_owner_slot = ptr::null_mut();
            // SAFETY: `self.session_bus` is live and `stop()` unrefs both slots before drop.
            unsafe {
                sd_bus_match_signal(
                    self.session_bus,
                    &mut match_slot,
                    c"org.freedesktop.DBus".as_ptr(),
                    c"/org/freedesktop/DBus".as_ptr(),
                    c"org.freedesktop.DBus".as_ptr(),
                    c"NameOwnerChanged".as_ptr(),
                    Some(Self::on_watcher_owner_changed),
                    userdata,
                );
                sd_bus_call_method_async(
                    self.session_bus,
                    &mut has_owner_slot,
                    c"org.freedesktop.DBus".as_ptr(),
                    c"/org/freedesktop/DBus".as_ptr(),
                    c"org.freedesktop.DBus".as_ptr(),
                    c"NameHasOwner".as_ptr(),
                    Some(Self::on_name_has_owner_reply),
                    userdata,
                    c"s".as_ptr(),
                    WATCHER_SERVICE.as_ptr() as *const c_char,
                );
            }
            let mut st = self.state.borrow_mut();
            st.watcher_match_slot = match_slot;
            st.has_owner_slot = has_owner_slot;
        }

        pub fn stop(&self) {
            self.cancel_click_timer();
            self.cancel_register_timer();
            self.unregister_tray_bus();
            let mut st = self.state.borrow_mut();
            // SAFETY: Both slots are owned `sd_bus_slot*` handles or null.
            unsafe {
                systemd::unref_bus_slot(&mut st.has_owner_slot);
                systemd::unref_bus_slot(&mut st.watcher_match_slot);
            }
        }

        pub fn update(&self) {
            let (menu, icon, title) = self
                .app
                .with_core_mut(|c| (c.menu(), c.icon(), lang_name(c.language()).to_string()));
            let (tray_bus, menu_changed, rev, icon_changed, tooltip_changed) = {
                let mut st = self.state.borrow_mut();
                let menu_changed = st.menu_model.rebuild(&menu);
                let icon_changed = icon != st.last_icon;
                let tooltip_changed = icon_changed || title != st.last_tooltip_title;
                st.last_icon = icon;
                st.last_tooltip_title = title;
                (
                    st.tray_bus,
                    menu_changed,
                    st.menu_model.revision(),
                    icon_changed,
                    tooltip_changed,
                )
            };

            if tray_bus.is_null() {
                return;
            }
            // SAFETY: `tray_bus` is live and all signal names/signatures are NUL-terminated.
            unsafe {
                if menu_changed {
                    sd_bus_emit_signal(
                        tray_bus,
                        MENU_PATH.as_ptr() as *const c_char,
                        MENU_INTERFACE.as_ptr() as *const c_char,
                        c"LayoutUpdated".as_ptr(),
                        c"ui".as_ptr(),
                        rev,
                        0i32,
                    );
                }
                if icon_changed {
                    sd_bus_emit_signal(
                        tray_bus,
                        SNI_PATH.as_ptr() as *const c_char,
                        SNI_INTERFACE.as_ptr() as *const c_char,
                        c"NewIcon".as_ptr(),
                        c"".as_ptr(),
                    );
                }
                if tooltip_changed {
                    sd_bus_emit_signal(
                        tray_bus,
                        SNI_PATH.as_ptr() as *const c_char,
                        SNI_INTERFACE.as_ptr() as *const c_char,
                        c"NewToolTip".as_ptr(),
                        c"".as_ptr(),
                    );
                }
            }
        }

        fn schedule_register(&self, delay_ms: u64) {
            if self.event.is_null() {
                return;
            }
            let mut now_us: u64 = 0;
            // SAFETY: `self.event` is live.
            unsafe {
                sd_event_now(self.event, libc_sys::CLOCK_MONOTONIC, &mut now_us);
            }
            let target_us = now_us + delay_ms * 1000;
            let mut st = self.state.borrow_mut();
            if st.register_timer.is_null() {
                let mut src = ptr::null_mut();
                // SAFETY: `self.event` is live and `stop()` unrefs `register_timer`.
                unsafe {
                    sd_event_add_time(
                        self.event,
                        &mut src,
                        libc_sys::CLOCK_MONOTONIC,
                        target_us,
                        10_000,
                        Some(Self::on_register_timer),
                        (self as *const Self) as *mut c_void,
                    );
                }
                st.register_timer = src;
            } else {
                // SAFETY: `st.register_timer` is a live `sd_event_source*`.
                unsafe {
                    sd_event_source_set_time(st.register_timer, target_us);
                    sd_event_source_set_enabled(st.register_timer, SD_EVENT_ONESHOT);
                }
            }
        }

        fn cancel_register_timer(&self) {
            let mut st = self.state.borrow_mut();
            // SAFETY: `register_timer` is an owned `sd_event_source*` or null.
            unsafe {
                systemd::unref_event_source(&mut st.register_timer);
            }
        }

        fn register_with_watcher(&self) {
            self.unregister_tray_bus();
            let mut bus: *mut sd_bus = ptr::null_mut();
            // SAFETY: `bus` is a valid out-pointer for `sd_bus_open_user`.
            let r = unsafe { sd_bus_open_user(&mut bus) };
            if r < 0 {
                eprintln!(
                    "sebtype-im: failed to open private tray D-Bus connection: {}",
                    libc_sys::strerror_string(-r)
                );
                return;
            }
            // SAFETY: `bus` and `self.event` are live libsystemd handles.
            let r = unsafe { sd_bus_attach_event(bus, self.event, 0) };
            if r < 0 {
                eprintln!(
                    "sebtype-im: failed to attach tray bus to sd-event: {}",
                    libc_sys::strerror_string(-r)
                );
                // SAFETY: Releasing `bus` after attach failure.
                unsafe { sd_bus_flush_close_unref(bus) };
                return;
            }

            let userdata = (self as *const Self) as *mut c_void;
            let mut sni_slot = ptr::null_mut();
            let mut menu_slot = ptr::null_mut();
            {
                let mut st = self.state.borrow_mut();
                st.tray_bus = bus;
            }
            // SAFETY: `bus` is live, `SNI_VTABLE` is `'static`, and `unregister_tray_bus` unrefs `sni_slot`.
            let r = unsafe {
                sd_bus_add_object_vtable(
                    bus,
                    &mut sni_slot,
                    SNI_PATH.as_ptr() as *const c_char,
                    SNI_INTERFACE.as_ptr() as *const c_char,
                    SNI_VTABLE.as_ptr(),
                    userdata,
                )
            };
            if r < 0 {
                eprintln!(
                    "sebtype-im: failed to export StatusNotifierItem vtable: {}",
                    libc_sys::strerror_string(-r)
                );
                self.unregister_tray_bus();
                return;
            }
            self.state.borrow_mut().sni_slot = sni_slot;

            // SAFETY: `bus` is live, `MENU_VTABLE` is `'static`, and `unregister_tray_bus` unrefs `menu_slot`.
            let r = unsafe {
                sd_bus_add_object_vtable(
                    bus,
                    &mut menu_slot,
                    MENU_PATH.as_ptr() as *const c_char,
                    MENU_INTERFACE.as_ptr() as *const c_char,
                    MENU_VTABLE.as_ptr(),
                    userdata,
                )
            };
            if r < 0 {
                eprintln!(
                    "sebtype-im: failed to export DBusMenu vtable: {}",
                    libc_sys::strerror_string(-r)
                );
                self.unregister_tray_bus();
                return;
            }
            self.state.borrow_mut().menu_slot = menu_slot;

            let mut unique_name: *const c_char = ptr::null();
            // SAFETY: `bus` is live; `unique_name` borrows a NUL-terminated bus name from `bus`.
            let r = unsafe { sd_bus_get_unique_name(bus, &mut unique_name) };
            // SAFETY: `unique_name` is checked non-null before dereferencing its first byte.
            if r < 0 || unique_name.is_null() || unsafe { *unique_name == 0 } {
                eprintln!("sebtype-im: failed to obtain tray bus unique name");
                self.unregister_tray_bus();
                return;
            }

            let mut call_slot = ptr::null_mut();
            // SAFETY: `bus` is live and `unregister_tray_bus` unrefs `register_call_slot`.
            let r = unsafe {
                sd_bus_call_method_async(
                    bus,
                    &mut call_slot,
                    WATCHER_SERVICE.as_ptr() as *const c_char,
                    WATCHER_PATH.as_ptr() as *const c_char,
                    WATCHER_INTERFACE.as_ptr() as *const c_char,
                    c"RegisterStatusNotifierItem".as_ptr(),
                    Some(Self::on_register_reply),
                    userdata,
                    c"s".as_ptr(),
                    unique_name,
                )
            };
            if r < 0 {
                eprintln!(
                    "sebtype-im: RegisterStatusNotifierItem failed: {}",
                    libc_sys::strerror_string(-r)
                );
                self.unregister_tray_bus();
                return;
            }
            self.state.borrow_mut().register_call_slot = call_slot;
        }

        fn unregister_tray_bus(&self) {
            let mut st = self.state.borrow_mut();
            // SAFETY: Slots and private `tray_bus` are owned by `self` and torn down in order.
            unsafe {
                systemd::unref_bus_slot(&mut st.register_call_slot);
                systemd::unref_bus_slot(&mut st.menu_slot);
                systemd::unref_bus_slot(&mut st.sni_slot);
                if !st.tray_bus.is_null() {
                    sd_bus_detach_event(st.tray_bus);
                    sd_bus_flush_close_unref(st.tray_bus);
                    st.tray_bus = ptr::null_mut();
                }
            }
        }

        fn schedule_menu_click(&self, entry: TrayMenuEntry) {
            if self.event.is_null() {
                return;
            }
            let mut now_us: u64 = 0;
            // SAFETY: `self.event` is live.
            unsafe {
                sd_event_now(self.event, libc_sys::CLOCK_MONOTONIC, &mut now_us);
            }
            let mut st = self.state.borrow_mut();
            st.pending_click = Some(entry);
            if st.click_timer.is_null() {
                let mut src = ptr::null_mut();
                // SAFETY: `self.event` is live and `stop()` unrefs `click_timer`.
                unsafe {
                    sd_event_add_time(
                        self.event,
                        &mut src,
                        libc_sys::CLOCK_MONOTONIC,
                        now_us + MENU_CLICK_DELAY_US,
                        5000,
                        Some(Self::on_click_timer),
                        (self as *const Self) as *mut c_void,
                    );
                }
                st.click_timer = src;
            } else {
                // SAFETY: `st.click_timer` is a live `sd_event_source*`.
                unsafe {
                    sd_event_source_set_time(st.click_timer, now_us + MENU_CLICK_DELAY_US);
                    sd_event_source_set_enabled(st.click_timer, SD_EVENT_ONESHOT);
                }
            }
        }

        fn cancel_click_timer(&self) {
            let mut st = self.state.borrow_mut();
            st.pending_click = None;
            // SAFETY: `click_timer` is an owned `sd_event_source*` or null.
            unsafe {
                systemd::unref_event_source(&mut st.click_timer);
            }
        }

        unsafe extern "C" fn on_watcher_owner_changed(
            m: *mut sd_bus_message,
            userdata: *mut c_void,
            _err: *mut sd_bus_error,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            let mut name: *const c_char = ptr::null();
            let mut old_owner: *const c_char = ptr::null();
            let mut new_owner: *const c_char = ptr::null();
            if sd_bus_message_read(
                m,
                c"sss".as_ptr(),
                &mut name,
                &mut old_owner,
                &mut new_owner,
            ) < 0
            {
                return 0;
            }
            if name.is_null() || CStr::from_ptr(name).to_bytes_with_nul() != WATCHER_SERVICE {
                return 0;
            }
            if !new_owner.is_null() && *new_owner != 0 {
                this.unregister_tray_bus();
                this.schedule_register(WATCHER_REGISTER_DELAY_MS);
            } else {
                this.cancel_register_timer();
                this.unregister_tray_bus();
            }
            0
        }

        unsafe extern "C" fn on_name_has_owner_reply(
            m: *mut sd_bus_message,
            userdata: *mut c_void,
            _err: *mut sd_bus_error,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            systemd::unref_bus_slot(&mut this.state.borrow_mut().has_owner_slot);
            if sd_bus_message_is_method_error(m, ptr::null()) != 0 {
                return 0;
            }
            let mut has_owner: c_int = 0;
            if sd_bus_message_read(m, c"b".as_ptr(), &mut has_owner) >= 0 && has_owner != 0 {
                this.schedule_register(WATCHER_REGISTER_DELAY_MS);
            }
            0
        }

        unsafe extern "C" fn on_register_timer(
            _src: *mut sd_event_source,
            _usec: u64,
            userdata: *mut c_void,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            this.register_with_watcher();
            0
        }

        unsafe extern "C" fn on_register_reply(
            m: *mut sd_bus_message,
            userdata: *mut c_void,
            _err: *mut sd_bus_error,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            systemd::unref_bus_slot(&mut this.state.borrow_mut().register_call_slot);
            if sd_bus_message_is_method_error(m, ptr::null()) != 0 {
                let err = sd_bus_message_get_error(m);
                let msg = if !err.is_null() && !(*err).message.is_null() {
                    CStr::from_ptr((*err).message)
                        .to_string_lossy()
                        .into_owned()
                } else {
                    "unknown error".to_string()
                };
                eprintln!("sebtype-im: StatusNotifierWatcher rejected registration: {msg}");
            }
            0
        }

        unsafe extern "C" fn on_click_timer(
            _src: *mut sd_event_source,
            _usec: u64,
            userdata: *mut c_void,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            let entry = this.state.borrow_mut().pending_click.take();
            let Some(entry) = entry else { return 0 };
            match entry.kind {
                TrayMenuEntryKind::CoreItem => this.app.activate_menu_item(&entry.core_item),
                TrayMenuEntryKind::Restart => this.app.soft_restart(),
                TrayMenuEntryKind::Exit => this.app.request_quit(),
                TrayMenuEntryKind::Separator => {}
            }
            0
        }

        // --- StatusNotifierItem callbacks ---

        unsafe extern "C" fn get_sni_category(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            _: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            sd_bus_message_append_basic(
                reply,
                b's' as c_char,
                c"SystemServices".as_ptr() as *const c_void,
            )
        }

        unsafe extern "C" fn get_sni_id(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            _: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            sd_bus_message_append_basic(reply, b's' as c_char, c"SebType".as_ptr() as *const c_void)
        }

        unsafe extern "C" fn get_sni_title(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            _: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            sd_bus_message_append_basic(reply, b's' as c_char, c"SebType".as_ptr() as *const c_void)
        }

        unsafe extern "C" fn get_sni_status(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            _: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            sd_bus_message_append_basic(reply, b's' as c_char, c"Active".as_ptr() as *const c_void)
        }

        unsafe extern "C" fn get_sni_window_id(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            _: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            let win_id: i32 = 0;
            sd_bus_message_append_basic(
                reply,
                b'i' as c_char,
                (&win_id as *const i32) as *const c_void,
            )
        }

        unsafe extern "C" fn get_sni_empty_string(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            _: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            sd_bus_message_append_basic(reply, b's' as c_char, c"".as_ptr() as *const c_void)
        }

        unsafe extern "C" fn get_sni_empty_pixmaps(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            _: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            let r = sd_bus_message_open_container(reply, b'a' as c_char, c"(iiay)".as_ptr());
            if r < 0 {
                return r;
            }
            sd_bus_message_close_container(reply)
        }

        unsafe extern "C" fn get_sni_icon_pixmap(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            userdata: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            let icon = this.app.with_core_mut(|c| c.icon());
            let dir = this.app.tray_icon_dir();
            let mut st = this.state.borrow_mut();
            let pixmaps = st
                .pixmap_cache
                .entry(icon.clone())
                .or_insert_with(|| load_tray_pixmaps_for_icon(&dir, &icon));

            let mut r = sd_bus_message_open_container(reply, b'a' as c_char, c"(iiay)".as_ptr());
            if r < 0 {
                return r;
            }
            for pm in pixmaps.iter() {
                r = sd_bus_message_open_container(reply, b'r' as c_char, c"iiay".as_ptr());
                if r < 0 {
                    return r;
                }
                r = sd_bus_message_append_basic(
                    reply,
                    b'i' as c_char,
                    (&pm.width as *const i32) as *const c_void,
                );
                if r < 0 {
                    return r;
                }
                r = sd_bus_message_append_basic(
                    reply,
                    b'i' as c_char,
                    (&pm.height as *const i32) as *const c_void,
                );
                if r < 0 {
                    return r;
                }
                r = sd_bus_message_append_array(
                    reply,
                    b'y' as c_char,
                    pm.argb.as_ptr() as *const c_void,
                    pm.argb.len(),
                );
                if r < 0 {
                    return r;
                }
                r = sd_bus_message_close_container(reply);
                if r < 0 {
                    return r;
                }
            }
            sd_bus_message_close_container(reply)
        }

        unsafe extern "C" fn get_sni_tooltip(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            userdata: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            let (icon, title) = this.app.with_core_mut(|c| {
                (
                    SebTypeApp::icon_name(&c.icon()),
                    lang_name(c.language()).to_string(),
                )
            });
            let icon_c = CString::new(icon).unwrap_or_default();
            let title_c = CString::new(title).unwrap_or_default();
            let mut r =
                sd_bus_message_open_container(reply, b'r' as c_char, c"sa(iiay)ss".as_ptr());
            if r < 0 {
                return r;
            }
            r = sd_bus_message_append_basic(
                reply,
                b's' as c_char,
                icon_c.as_ptr() as *const c_void,
            );
            if r < 0 {
                return r;
            }
            r = sd_bus_message_open_container(reply, b'a' as c_char, c"(iiay)".as_ptr());
            if r < 0 {
                return r;
            }
            r = sd_bus_message_close_container(reply);
            if r < 0 {
                return r;
            }
            r = sd_bus_message_append_basic(
                reply,
                b's' as c_char,
                title_c.as_ptr() as *const c_void,
            );
            if r < 0 {
                return r;
            }
            r = sd_bus_message_append_basic(reply, b's' as c_char, c"".as_ptr() as *const c_void);
            if r < 0 {
                return r;
            }
            sd_bus_message_close_container(reply)
        }

        unsafe extern "C" fn get_sni_item_is_menu(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            _: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            let b: c_int = 0;
            sd_bus_message_append_basic(
                reply,
                b'b' as c_char,
                (&b as *const c_int) as *const c_void,
            )
        }

        unsafe extern "C" fn get_sni_menu(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            _: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            sd_bus_message_append_basic(reply, b'o' as c_char, MENU_PATH.as_ptr() as *const c_void)
        }

        unsafe extern "C" fn on_sni_activate(
            m: *mut sd_bus_message,
            userdata: *mut c_void,
            _err: *mut sd_bus_error,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            let mut x: i32 = 0;
            let mut y: i32 = 0;
            let r = sd_bus_message_read(m, c"ii".as_ptr(), &mut x, &mut y);
            if r < 0 {
                return r;
            }
            this.app.toggle_language();
            sd_bus_reply_method_return(m, c"".as_ptr())
        }

        unsafe extern "C" fn on_sni_noop_point(
            m: *mut sd_bus_message,
            _userdata: *mut c_void,
            _err: *mut sd_bus_error,
        ) -> c_int {
            let mut x: i32 = 0;
            let mut y: i32 = 0;
            let r = sd_bus_message_read(m, c"ii".as_ptr(), &mut x, &mut y);
            if r < 0 {
                return r;
            }
            sd_bus_reply_method_return(m, c"".as_ptr())
        }

        unsafe extern "C" fn on_sni_provide_token(
            m: *mut sd_bus_message,
            _userdata: *mut c_void,
            _err: *mut sd_bus_error,
        ) -> c_int {
            let mut token: *const c_char = ptr::null();
            let r = sd_bus_message_read(m, c"s".as_ptr(), &mut token);
            if r < 0 {
                return r;
            }
            sd_bus_reply_method_return(m, c"".as_ptr())
        }

        unsafe extern "C" fn on_sni_scroll(
            m: *mut sd_bus_message,
            userdata: *mut c_void,
            _err: *mut sd_bus_error,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            let mut delta: i32 = 0;
            let mut orientation: *const c_char = ptr::null();
            let r = sd_bus_message_read(m, c"is".as_ptr(), &mut delta, &mut orientation);
            if r < 0 {
                return r;
            }
            if !orientation.is_null() {
                let ori = CStr::from_ptr(orientation).to_string_lossy();
                let steps = this.state.borrow_mut().scroll.add(delta, &ori);
                if steps != 0 {
                    this.app.cycle_language(steps);
                }
            }
            sd_bus_reply_method_return(m, c"".as_ptr())
        }

        // --- DBusMenu callbacks ---

        unsafe extern "C" fn get_menu_version(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            _: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            let ver: u32 = 2;
            sd_bus_message_append_basic(
                reply,
                b'u' as c_char,
                (&ver as *const u32) as *const c_void,
            )
        }

        unsafe extern "C" fn get_menu_status(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            _: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            sd_bus_message_append_basic(reply, b's' as c_char, c"normal".as_ptr() as *const c_void)
        }

        unsafe extern "C" fn get_menu_text_direction(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            _: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            sd_bus_message_append_basic(reply, b's' as c_char, c"ltr".as_ptr() as *const c_void)
        }

        unsafe extern "C" fn get_menu_icon_theme_path(
            _: *mut sd_bus,
            _: *const c_char,
            _: *const c_char,
            _: *const c_char,
            reply: *mut sd_bus_message,
            _: *mut c_void,
            _: *mut sd_bus_error,
        ) -> c_int {
            let r = sd_bus_message_open_container(reply, b'a' as c_char, c"s".as_ptr());
            if r < 0 {
                return r;
            }
            sd_bus_message_close_container(reply)
        }

        unsafe extern "C" fn on_menu_get_layout(
            m: *mut sd_bus_message,
            userdata: *mut c_void,
            ret_error: *mut sd_bus_error,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            let mut parent_id: i32 = 0;
            let mut recursion_depth: i32 = -1;
            let mut r =
                sd_bus_message_read(m, c"ii".as_ptr(), &mut parent_id, &mut recursion_depth);
            if r < 0 {
                return r;
            }
            let mut props = HashSet::new();
            r = read_string_array(m, &mut props);
            if r < 0 {
                return r;
            }

            let menu = this.app.with_core_mut(|c| c.menu());
            let mut st = this.state.borrow_mut();
            st.menu_model.rebuild(&menu);

            let mut reply: *mut sd_bus_message = ptr::null_mut();
            r = sd_bus_message_new_method_return(m, &mut reply);
            if r < 0 {
                return r;
            }

            let rev = st.menu_model.revision();
            r = sd_bus_message_append_basic(
                reply,
                b'u' as c_char,
                (&rev as *const u32) as *const c_void,
            );
            if r < 0 {
                sd_bus_message_unref(reply);
                return r;
            }

            if parent_id == 0 {
                r = sd_bus_message_open_container(reply, b'r' as c_char, c"ia{sv}av".as_ptr());
                if r >= 0 {
                    r = sd_bus_message_append_basic(
                        reply,
                        b'i' as c_char,
                        (&parent_id as *const i32) as *const c_void,
                    );
                }
                if r >= 0 {
                    r = append_root_properties(reply, &props);
                }
                if r >= 0 {
                    r = sd_bus_message_open_container(reply, b'a' as c_char, c"v".as_ptr());
                }
                if r >= 0 && recursion_depth != 0 {
                    for entry in st.menu_model.entries() {
                        r = sd_bus_message_open_container(
                            reply,
                            b'v' as c_char,
                            c"(ia{sv}av)".as_ptr(),
                        );
                        if r >= 0 {
                            r = append_entry_layout(reply, entry, &props);
                        }
                        if r >= 0 {
                            r = sd_bus_message_close_container(reply);
                        }
                        if r < 0 {
                            break;
                        }
                    }
                }
                if r >= 0 {
                    r = sd_bus_message_close_container(reply);
                }
                if r >= 0 {
                    r = sd_bus_message_close_container(reply);
                }
            } else if let Some(entry) = st.menu_model.find_by_id(parent_id) {
                r = append_entry_layout(reply, entry, &props);
            } else {
                sd_bus_message_unref(reply);
                return sd_bus_error_set(
                    ret_error,
                    SD_BUS_ERROR_INVALID_ARGS.as_ptr() as *const c_char,
                    c"Unknown menu item id".as_ptr(),
                );
            }

            if r < 0 {
                sd_bus_message_unref(reply);
                return r;
            }
            r = sd_bus_send(ptr::null_mut(), reply, ptr::null_mut());
            sd_bus_message_unref(reply);
            if r < 0 {
                r
            } else {
                1
            }
        }

        unsafe extern "C" fn on_menu_get_group_properties(
            m: *mut sd_bus_message,
            userdata: *mut c_void,
            _err: *mut sd_bus_error,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            let mut ids: Vec<i32> = Vec::new();
            let mut r = sd_bus_message_enter_container(m, b'a' as c_char, c"i".as_ptr());
            if r < 0 {
                return r;
            }
            let mut id: i32 = 0;
            loop {
                r = sd_bus_message_read_basic(
                    m,
                    b'i' as c_char,
                    (&mut id as *mut i32) as *mut c_void,
                );
                if r <= 0 {
                    break;
                }
                ids.push(id);
            }
            if r < 0 {
                return r;
            }
            r = sd_bus_message_exit_container(m);
            if r < 0 {
                return r;
            }

            let mut props = HashSet::new();
            r = read_string_array(m, &mut props);
            if r < 0 {
                return r;
            }

            let menu = this.app.with_core_mut(|c| c.menu());
            let mut st = this.state.borrow_mut();
            st.menu_model.rebuild(&menu);

            let mut reply: *mut sd_bus_message = ptr::null_mut();
            r = sd_bus_message_new_method_return(m, &mut reply);
            if r < 0 {
                return r;
            }

            r = sd_bus_message_open_container(reply, b'a' as c_char, c"(ia{sv})".as_ptr());
            if r >= 0 {
                let emit_id = |item_id: i32, model: &TrayMenuModel| -> c_int {
                    if item_id == 0 {
                        let mut rc = sd_bus_message_open_container(
                            reply,
                            b'r' as c_char,
                            c"ia{sv}".as_ptr(),
                        );
                        if rc >= 0 {
                            rc = sd_bus_message_append_basic(
                                reply,
                                b'i' as c_char,
                                (&item_id as *const i32) as *const c_void,
                            );
                        }
                        if rc >= 0 {
                            rc = append_root_properties(reply, &props);
                        }
                        if rc >= 0 {
                            rc = sd_bus_message_close_container(reply);
                        }
                        return rc;
                    }
                    if let Some(entry) = model.find_by_id(item_id) {
                        let mut rc = sd_bus_message_open_container(
                            reply,
                            b'r' as c_char,
                            c"ia{sv}".as_ptr(),
                        );
                        if rc >= 0 {
                            rc = sd_bus_message_append_basic(
                                reply,
                                b'i' as c_char,
                                (&entry.id as *const i32) as *const c_void,
                            );
                        }
                        if rc >= 0 {
                            rc = append_entry_properties(reply, entry, &props);
                        }
                        if rc >= 0 {
                            rc = sd_bus_message_close_container(reply);
                        }
                        return rc;
                    }
                    0
                };

                if ids.is_empty() {
                    for entry in st.menu_model.entries() {
                        r = emit_id(entry.id, &st.menu_model);
                        if r < 0 {
                            break;
                        }
                    }
                } else {
                    for req_id in ids {
                        r = emit_id(req_id, &st.menu_model);
                        if r < 0 {
                            break;
                        }
                    }
                }
            }
            if r >= 0 {
                r = sd_bus_message_close_container(reply);
            }
            if r < 0 {
                sd_bus_message_unref(reply);
                return r;
            }
            r = sd_bus_send(ptr::null_mut(), reply, ptr::null_mut());
            sd_bus_message_unref(reply);
            if r < 0 {
                r
            } else {
                1
            }
        }

        unsafe extern "C" fn on_menu_get_property(
            m: *mut sd_bus_message,
            userdata: *mut c_void,
            ret_error: *mut sd_bus_error,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            let mut id: i32 = 0;
            let mut name_ptr: *const c_char = ptr::null();
            let mut r = sd_bus_message_read(m, c"is".as_ptr(), &mut id, &mut name_ptr);
            if r < 0 {
                return r;
            }
            if name_ptr.is_null() {
                return sd_bus_error_set(
                    ret_error,
                    SD_BUS_ERROR_INVALID_ARGS.as_ptr() as *const c_char,
                    c"Missing property name".as_ptr(),
                );
            }
            let name = CStr::from_ptr(name_ptr).to_string_lossy();

            let menu = this.app.with_core_mut(|c| c.menu());
            let mut st = this.state.borrow_mut();
            st.menu_model.rebuild(&menu);

            let mut reply: *mut sd_bus_message = ptr::null_mut();
            r = sd_bus_message_new_method_return(m, &mut reply);
            if r < 0 {
                return r;
            }

            let reply_string = |v: &str| -> c_int {
                let mut rc = sd_bus_message_open_container(reply, b'v' as c_char, c"s".as_ptr());
                let c = CString::new(v).unwrap_or_default();
                if rc >= 0 {
                    rc = sd_bus_message_append_basic(
                        reply,
                        b's' as c_char,
                        c.as_ptr() as *const c_void,
                    );
                }
                if rc >= 0 {
                    rc = sd_bus_message_close_container(reply);
                }
                rc
            };
            let reply_bool = |v: bool| -> c_int {
                let b: c_int = if v { 1 } else { 0 };
                let mut rc = sd_bus_message_open_container(reply, b'v' as c_char, c"b".as_ptr());
                if rc >= 0 {
                    rc = sd_bus_message_append_basic(
                        reply,
                        b'b' as c_char,
                        (&b as *const c_int) as *const c_void,
                    );
                }
                if rc >= 0 {
                    rc = sd_bus_message_close_container(reply);
                }
                rc
            };
            let reply_int = |v: i32| -> c_int {
                let mut rc = sd_bus_message_open_container(reply, b'v' as c_char, c"i".as_ptr());
                if rc >= 0 {
                    rc = sd_bus_message_append_basic(
                        reply,
                        b'i' as c_char,
                        (&v as *const i32) as *const c_void,
                    );
                }
                if rc >= 0 {
                    rc = sd_bus_message_close_container(reply);
                }
                rc
            };

            let mut found = false;
            if id == 0 {
                if name == "children-display" {
                    r = reply_string("submenu");
                    found = true;
                }
            } else if let Some(entry) = st.menu_model.find_by_id(id) {
                if entry.kind == TrayMenuEntryKind::Separator {
                    if name == "type" {
                        r = reply_string("separator");
                        found = true;
                    } else if name == "visible" {
                        r = reply_bool(true);
                        found = true;
                    }
                } else if name == "label" {
                    r = reply_string(&entry.label);
                    found = true;
                } else if name == "icon-name" && !entry.icon_name.is_empty() {
                    r = reply_string(&entry.icon_name);
                    found = true;
                } else if name == "toggle-type" && entry.is_radio {
                    r = reply_string("radio");
                    found = true;
                } else if name == "toggle-state" && entry.is_radio {
                    r = reply_int(if entry.checked { 1 } else { 0 });
                    found = true;
                } else if name == "enabled" {
                    r = reply_bool(entry.enabled);
                    found = true;
                } else if name == "visible" {
                    r = reply_bool(true);
                    found = true;
                }
            }

            if !found {
                sd_bus_message_unref(reply);
                return sd_bus_error_set(
                    ret_error,
                    SD_BUS_ERROR_UNKNOWN_PROPERTY.as_ptr() as *const c_char,
                    c"Unknown menu property".as_ptr(),
                );
            }
            if r < 0 {
                sd_bus_message_unref(reply);
                return r;
            }
            r = sd_bus_send(ptr::null_mut(), reply, ptr::null_mut());
            sd_bus_message_unref(reply);
            if r < 0 {
                r
            } else {
                1
            }
        }

        unsafe extern "C" fn on_menu_about_to_show(
            m: *mut sd_bus_message,
            userdata: *mut c_void,
            _err: *mut sd_bus_error,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            let mut id: i32 = 0;
            let r = sd_bus_message_read(m, c"i".as_ptr(), &mut id);
            if r < 0 {
                return r;
            }
            let menu = this.app.with_core_mut(|c| c.menu());
            let changed = this.state.borrow_mut().menu_model.rebuild(&menu);
            let need_update: c_int = if changed { 1 } else { 0 };
            sd_bus_reply_method_return(m, c"b".as_ptr(), need_update)
        }

        unsafe extern "C" fn on_menu_event(
            m: *mut sd_bus_message,
            userdata: *mut c_void,
            _err: *mut sd_bus_error,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            let mut id: i32 = 0;
            let mut event_id: *const c_char = ptr::null();
            let mut r = sd_bus_message_read(m, c"is".as_ptr(), &mut id, &mut event_id);
            if r < 0 {
                return r;
            }
            r = sd_bus_message_skip(m, c"v".as_ptr());
            if r < 0 {
                return r;
            }
            let mut timestamp: u32 = 0;
            r = sd_bus_message_read(m, c"u".as_ptr(), &mut timestamp);
            if r < 0 {
                return r;
            }

            if !event_id.is_null() && CStr::from_ptr(event_id).to_bytes() == b"clicked" {
                let entry = this.state.borrow().menu_model.find_by_id(id).cloned();
                if let Some(e) = entry {
                    this.schedule_menu_click(e);
                }
            }
            sd_bus_reply_method_return(m, c"".as_ptr())
        }
    }

    impl Drop for TrayService {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(has_system_libs)]
pub use live::TrayService;
