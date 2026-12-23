// SebType Apache-2.0 IBus Portal frontend (org.freedesktop.portal.IBus over sd-bus).
// Written from scratch for SebType. Apache-2.0, SebType.
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::{Rc, Weak};

use sebtype_core::{modifier, Field, Key, Lang, Preedit};

use crate::app::{
    extract_surrounding_context as app_extract_surrounding_context, EventLoopPtr, FrontendSink,
    PanelUpdate, SebTypeApp, SurroundingContext, MAX_SURROUNDING_AFTER_BYTES,
    MAX_SURROUNDING_BEFORE_BYTES,
};
#[cfg(has_system_libs)]
use crate::ui::popup_controller::PopupBackend;
#[cfg(has_system_libs)]
use crate::ui::x11_popup::CaretRect;

#[cfg(has_system_libs)]
use std::ffi::{c_char, c_int, CStr, CString};
#[cfg(has_system_libs)]
use std::fmt::Write as _;
#[cfg(has_system_libs)]
use std::fs;
#[cfg(has_system_libs)]
use std::ptr;

#[cfg(has_system_libs)]
use sebtype_core::{is_modifier, types_text, Page};

#[cfg(has_system_libs)]
use crate::ffi::libc_sys;
#[cfg(has_system_libs)]
use crate::ffi::systemd::{
    self, sd_bus, sd_bus_add_object_vtable, sd_bus_creds, sd_bus_creds_get_comm,
    sd_bus_creds_get_pid, sd_bus_creds_unref, sd_bus_error, sd_bus_error_set, sd_bus_error_setf,
    sd_bus_get_current_message, sd_bus_match_signal, sd_bus_message, sd_bus_message_append,
    sd_bus_message_append_basic, sd_bus_message_at_end, sd_bus_message_close_container,
    sd_bus_message_enter_container, sd_bus_message_exit_container, sd_bus_message_get_sender,
    sd_bus_message_new_signal, sd_bus_message_open_container, sd_bus_message_peek_type,
    sd_bus_message_read, sd_bus_message_read_basic, sd_bus_message_set_destination,
    sd_bus_message_skip, sd_bus_message_unref, sd_bus_query_sender_creds, sd_bus_release_name,
    sd_bus_reply_method_return, sd_bus_request_name, sd_bus_send, sd_bus_slot, sd_bus_vtable,
    sd_event_add_defer, sd_event_source, sd_event_source_set_enabled, vtable_end, vtable_method,
    vtable_signal, vtable_start, vtable_writable_property, SD_BUS_CREDS_COMM, SD_BUS_CREDS_PID,
    SD_BUS_ERROR_ACCESS_DENIED, SD_BUS_ERROR_FAILED, SD_BUS_NAME_ALLOW_REPLACEMENT,
    SD_BUS_NAME_REPLACE_EXISTING, SD_BUS_VTABLE_UNPRIVILEGED, SD_EVENT_ONESHOT,
};

#[cfg(has_system_libs)]
pub type BusPtr = *mut sd_bus;
#[cfg(not(has_system_libs))]
pub type BusPtr = *mut c_void;

pub mod ibus {
    use super::*;

    pub const SHIFT_MASK: u32 = 1 << 0;
    pub const LOCK_MASK: u32 = 1 << 1;
    pub const CONTROL_MASK: u32 = 1 << 2;
    pub const MOD1_MASK: u32 = 1 << 3;
    pub const MOD4_MASK: u32 = 1 << 6;
    pub const BUTTON_MASK: u32 = 0x1f00;
    pub const SUPER_MASK: u32 = 1 << 26;
    pub const RELEASE_MASK: u32 = 1 << 30;

    pub const CAP_PREEDIT_TEXT: u32 = 1 << 0;
    pub const CAP_AUXILIARY_TEXT: u32 = 1 << 1;
    pub const CAP_LOOKUP_TABLE: u32 = 1 << 2;
    pub const CAP_FOCUS: u32 = 1 << 3;
    pub const CAP_PROPERTY: u32 = 1 << 4;
    pub const CAP_SURROUNDING_TEXT: u32 = 1 << 5;

    pub const PURPOSE_PASSWORD: u32 = 8;
    pub const PURPOSE_PIN: u32 = 9;
    pub const HINT_PRIVATE: u32 = 1 << 11;
    pub const HINT_HIDDEN_TEXT: u32 = 1 << 12;

    pub const ATTR_TYPE_UNDERLINE: u32 = 1;
    pub const ATTR_TYPE_FOREGROUND: u32 = 2;
    pub const ATTR_TYPE_BACKGROUND: u32 = 3;
    pub const ATTR_UNDERLINE_SINGLE: u32 = 1;

    pub const PREEDIT_CLEAR: u32 = 0;
    pub const PREEDIT_COMMIT: u32 = 1;

    #[derive(Debug, Copy, Clone, PartialEq, Eq)]
    pub struct ContentPolicy {
        pub bypass_ime: bool,
        pub field: Field,
        pub learning: bool,
    }

    impl Default for ContentPolicy {
        fn default() -> Self {
            Self {
                bypass_ime: false,
                field: Field::Text,
                learning: true,
            }
        }
    }

    #[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
    pub struct PreeditAttr {
        pub attr_type: u32,
        pub value: u32,
        pub start: u32,
        pub end: u32,
    }

    #[derive(Debug, Default, Clone, PartialEq, Eq)]
    pub struct PreeditData {
        pub text: String,
        pub attrs: Vec<PreeditAttr>,
        pub cursor_pos: u32,
        pub visible: bool,
    }

    pub fn key_from_ibus(keyval: u32, state: u32) -> Key {
        let mut mods = 0u32;
        if (state & SHIFT_MASK) != 0 {
            mods |= modifier::SHIFT;
        }
        if (state & LOCK_MASK) != 0 {
            mods |= modifier::LOCK;
        }
        if (state & CONTROL_MASK) != 0 {
            mods |= modifier::CTRL;
        }
        if (state & MOD1_MASK) != 0 {
            mods |= modifier::ALT;
        }
        if (state & (MOD4_MASK | SUPER_MASK)) != 0 {
            mods |= modifier::SUPER;
        }
        if (state & BUTTON_MASK) != 0 {
            mods |= modifier::NO_TAP;
        }
        Key::new(keyval, mods, (state & RELEASE_MASK) != 0)
    }

    pub fn content_policy_from_ibus(purpose: u32, hints: u32) -> ContentPolicy {
        if purpose == PURPOSE_PASSWORD || purpose == PURPOSE_PIN || (hints & HINT_HIDDEN_TEXT) != 0 {
            return ContentPolicy {
                bypass_ime: true,
                field: Field::Password,
                learning: false,
            };
        }
        if (hints & HINT_PRIVATE) != 0 {
            return ContentPolicy {
                bypass_ime: false,
                field: Field::Text,
                learning: false,
            };
        }
        ContentPolicy::default()
    }

    pub fn normalize_client_name(mut name: &str) -> &str {
        for prefix in [
            "gtk-im:",
            "gtk2-im:",
            "gtk3-im:",
            "gtk4-im:",
            "xim:",
            "ibus-x11:",
            "ibus:",
        ] {
            if let Some(rest) = name.strip_prefix(prefix) {
                name = rest;
                break;
            }
        }
        if matches!(
            name,
            "" | "(null)"
                | "QIBusInputContext"
                | "gtk-im"
                | "gtk2-im"
                | "gtk3-im"
                | "gtk4-im"
                | "xim"
                | "ibus-x11"
                | "ibus"
                | "fake"
        ) {
            return "";
        }
        name
    }

    pub fn is_generic_client_name(name: &str) -> bool {
        normalize_client_name(name).is_empty()
    }

    pub fn scope_from_authenticated_pid(pid: i32) -> String {
        if pid <= 0 {
            return String::new();
        }
        format!("ibus-pid:{pid}")
    }

    pub fn utf8_code_point_count(text: &str) -> usize {
        text.as_bytes().iter().filter(|&&c| (c & 0xc0) != 0x80).count()
    }

    pub fn utf8_byte_offset_for_code_points(text: &str, code_points: usize) -> usize {
        let bytes = text.as_bytes();
        let mut seen = 0usize;
        let mut i = 0usize;
        while i < bytes.len() && seen < code_points {
            let c = bytes[i];
            let step = if (c & 0x80) == 0 {
                1
            } else if (c & 0xe0) == 0xc0 {
                2
            } else if (c & 0xf0) == 0xe0 {
                3
            } else if (c & 0xf8) == 0xf0 {
                4
            } else {
                1
            };
            i = (i + step).min(bytes.len());
            seen += 1;
        }
        i
    }

    pub fn utf8_code_points_in_prefix(text: &str, byte_offset: usize) -> u32 {
        let clamped = byte_offset.min(text.len());
        text.as_bytes()[..clamped]
            .iter()
            .filter(|&&c| (c & 0xc0) != 0x80)
            .count() as u32
    }

    pub fn extract_surrounding_context(
        text: &str,
        cursor_code_points: u32,
        anchor_code_points: u32,
    ) -> SurroundingContext {
        let cursor_bytes = utf8_byte_offset_for_code_points(text, cursor_code_points as usize) as u32;
        let anchor_bytes = utf8_byte_offset_for_code_points(text, anchor_code_points as usize) as u32;
        app_extract_surrounding_context(
            text,
            cursor_bytes,
            anchor_bytes,
            MAX_SURROUNDING_BEFORE_BYTES,
            MAX_SURROUNDING_AFTER_BYTES,
        )
    }

    pub fn build_preedit_data(preedit: &Preedit) -> PreeditData {
        let mut out = PreeditData::default();
        let mut cp_pos: u32 = 0;
        for seg in &preedit.segments {
            let seg_len = utf8_code_point_count(&seg.text) as u32;
            out.text.push_str(&seg.text);
            if seg_len > 0 {
                if seg.underline {
                    out.attrs.push(PreeditAttr {
                        attr_type: ATTR_TYPE_UNDERLINE,
                        value: ATTR_UNDERLINE_SINGLE,
                        start: cp_pos,
                        end: cp_pos + seg_len,
                    });
                }
                if seg.highlight {
                    out.attrs.push(PreeditAttr {
                        attr_type: ATTR_TYPE_FOREGROUND,
                        value: 0x00ff_ffff,
                        start: cp_pos,
                        end: cp_pos + seg_len,
                    });
                    out.attrs.push(PreeditAttr {
                        attr_type: ATTR_TYPE_BACKGROUND,
                        value: 0x00c2_506a,
                        start: cp_pos,
                        end: cp_pos + seg_len,
                    });
                }
            }
            cp_pos += seg_len;
        }
        out.visible = !out.text.is_empty();
        if !out.visible {
            out.cursor_pos = 0;
        } else if preedit.cursor < 0 {
            out.cursor_pos = cp_pos;
        } else {
            out.cursor_pos = utf8_code_points_in_prefix(&out.text, preedit.cursor as usize);
        }
        out
    }
}

#[cfg(has_system_libs)]
const BUS_NAME: &[u8] = b"org.freedesktop.portal.IBus\0";
#[cfg(has_system_libs)]
const PORTAL_PATH: &[u8] = b"/org/freedesktop/IBus\0";
#[cfg(has_system_libs)]
const PORTAL_INTERFACE: &[u8] = b"org.freedesktop.IBus.Portal\0";
#[cfg(has_system_libs)]
const IC_INTERFACE: &[u8] = b"org.freedesktop.IBus.InputContext\0";
#[cfg(has_system_libs)]
const SERVICE_INTERFACE: &[u8] = b"org.freedesktop.IBus.Service\0";

#[cfg(has_system_libs)]
const KEY_BACKSPACE: u32 = 0xff08;
#[cfg(has_system_libs)]
const KEY_CAPS_LOCK: u32 = 0xffe5;

#[cfg(has_system_libs)]
unsafe fn append_empty_dict(m: *mut sd_bus_message) -> c_int {
    let r = sd_bus_message_open_container(m, b'a' as c_char, b"{sv}\0".as_ptr() as *const c_char);
    if r < 0 { return r; }
    sd_bus_message_close_container(m)
}

#[cfg(has_system_libs)]
unsafe fn append_ibus_attribute_variant(m: *mut sd_bus_message, attr: &ibus::PreeditAttr) -> c_int {
    let mut r = sd_bus_message_open_container(m, b'v' as c_char, b"(sa{sv}uuuu)\0".as_ptr() as *const c_char);
    if r < 0 { return r; }
    r = sd_bus_message_open_container(m, b'r' as c_char, b"sa{sv}uuuu\0".as_ptr() as *const c_char);
    if r < 0 { return r; }
    r = sd_bus_message_append_basic(m, b's' as c_char, b"IBusAttribute\0".as_ptr() as *const c_void);
    if r < 0 { return r; }
    r = append_empty_dict(m);
    if r < 0 { return r; }
    r = sd_bus_message_append(
        m,
        b"uuuu\0".as_ptr() as *const c_char,
        attr.attr_type,
        attr.value,
        attr.start,
        attr.end,
    );
    if r < 0 { return r; }
    r = sd_bus_message_close_container(m);
    if r < 0 { return r; }
    sd_bus_message_close_container(m)
}

#[cfg(has_system_libs)]
unsafe fn append_ibus_text_variant(
    m: *mut sd_bus_message,
    text: &str,
    attrs: &[ibus::PreeditAttr],
) -> c_int {
    let mut r = sd_bus_message_open_container(m, b'v' as c_char, b"(sa{sv}sv)\0".as_ptr() as *const c_char);
    if r < 0 { return r; }
    r = sd_bus_message_open_container(m, b'r' as c_char, b"sa{sv}sv\0".as_ptr() as *const c_char);
    if r < 0 { return r; }
    r = sd_bus_message_append_basic(m, b's' as c_char, b"IBusText\0".as_ptr() as *const c_void);
    if r < 0 { return r; }
    r = append_empty_dict(m);
    if r < 0 { return r; }
    let ctext = CString::new(text).unwrap_or_default();
    r = sd_bus_message_append_basic(m, b's' as c_char, ctext.as_ptr() as *const c_void);
    if r < 0 { return r; }

    r = sd_bus_message_open_container(m, b'v' as c_char, b"(sa{sv}av)\0".as_ptr() as *const c_char);
    if r < 0 { return r; }
    r = sd_bus_message_open_container(m, b'r' as c_char, b"sa{sv}av\0".as_ptr() as *const c_char);
    if r < 0 { return r; }
    r = sd_bus_message_append_basic(m, b's' as c_char, b"IBusAttrList\0".as_ptr() as *const c_void);
    if r < 0 { return r; }
    r = append_empty_dict(m);
    if r < 0 { return r; }
    r = sd_bus_message_open_container(m, b'a' as c_char, b"v\0".as_ptr() as *const c_char);
    if r < 0 { return r; }
    for attr in attrs {
        r = append_ibus_attribute_variant(m, attr);
        if r < 0 { return r; }
    }
    r = sd_bus_message_close_container(m); // av
    if r < 0 { return r; }
    r = sd_bus_message_close_container(m); // (sa{sv}av)
    if r < 0 { return r; }
    r = sd_bus_message_close_container(m); // v
    if r < 0 { return r; }
    r = sd_bus_message_close_container(m); // (sa{sv}sv)
    if r < 0 { return r; }
    sd_bus_message_close_container(m) // v
}

#[cfg(has_system_libs)]
unsafe fn append_ibus_lookup_table_variant(
    m: *mut sd_bus_message,
    page: &Page,
    page_size: u32,
) -> c_int {
    let mut r = sd_bus_message_open_container(
        m,
        b'v' as c_char,
        b"(sa{sv}uubbiavav)\0".as_ptr() as *const c_char,
    );
    if r < 0 { return r; }
    r = sd_bus_message_open_container(
        m,
        b'r' as c_char,
        b"sa{sv}uubbiavav\0".as_ptr() as *const c_char,
    );
    if r < 0 { return r; }
    r = sd_bus_message_append_basic(m, b's' as c_char, b"IBusLookupTable\0".as_ptr() as *const c_void);
    if r < 0 { return r; }
    r = append_empty_dict(m);
    if r < 0 { return r; }

    let ps = if page_size > 0 {
        page_size
    } else {
        page.items.len().max(1) as u32
    };
    let cursor_pos = if page.cursor >= 0 { page.cursor as u32 } else { 0u32 };
    let cursor_visible: c_int = if page.cursor >= 0 { 1 } else { 0 };
    let round: c_int = 0;
    let orientation: i32 = 0;
    r = sd_bus_message_append(
        m,
        b"uubbi\0".as_ptr() as *const c_char,
        ps,
        cursor_pos,
        cursor_visible,
        round,
        orientation,
    );
    if r < 0 { return r; }

    r = sd_bus_message_open_container(m, b'a' as c_char, b"v\0".as_ptr() as *const c_char);
    if r < 0 { return r; }
    for item in &page.items {
        let display = if item.comment.is_empty() {
            item.text.clone()
        } else {
            format!("{} {}", item.text, item.comment)
        };
        r = append_ibus_text_variant(m, &display, &[]);
        if r < 0 { return r; }
    }
    r = sd_bus_message_close_container(m);
    if r < 0 { return r; }

    r = sd_bus_message_open_container(m, b'a' as c_char, b"v\0".as_ptr() as *const c_char);
    if r < 0 { return r; }
    for lbl in &page.labels {
        r = append_ibus_text_variant(m, lbl, &[]);
        if r < 0 { return r; }
    }
    r = sd_bus_message_close_container(m);
    if r < 0 { return r; }

    r = sd_bus_message_close_container(m); // (sa{sv}uubbiavav)
    if r < 0 { return r; }
    sd_bus_message_close_container(m) // v
}

#[cfg(has_system_libs)]
unsafe fn read_ibus_text_variant(m: *mut sd_bus_message) -> Option<String> {
    let mut ty: c_char = 0;
    let mut contents_ptr: *const c_char = ptr::null();
    if sd_bus_message_peek_type(m, &mut ty, &mut contents_ptr) <= 0 || ty as u8 != b'v' {
        return None;
    }
    if sd_bus_message_enter_container(m, b'v' as c_char, contents_ptr) < 0 {
        return None;
    }

    let mut out = None;
    let contents = if contents_ptr.is_null() {
        ""
    } else {
        CStr::from_ptr(contents_ptr).to_str().unwrap_or("")
    };

    if contents == "s" {
        let mut s: *const c_char = ptr::null();
        if sd_bus_message_read_basic(m, b's' as c_char, (&mut s as *mut *const c_char) as *mut c_void) >= 0
            && !s.is_null()
        {
            out = Some(CStr::from_ptr(s).to_string_lossy().into_owned());
        }
    } else if contents.starts_with('(') && contents.ends_with(')') && contents.len() >= 2 {
        let inner = CString::new(&contents[1..contents.len() - 1]).unwrap_or_default();
        if sd_bus_message_enter_container(m, b'r' as c_char, inner.as_ptr()) >= 0 {
            let mut type_name: *const c_char = ptr::null();
            let mut text: *const c_char = ptr::null();
            if sd_bus_message_read_basic(m, b's' as c_char, (&mut type_name as *mut *const c_char) as *mut c_void)
                >= 0
                && sd_bus_message_skip(m, b"a{sv}\0".as_ptr() as *const c_char) >= 0
                && sd_bus_message_read_basic(m, b's' as c_char, (&mut text as *mut *const c_char) as *mut c_void) >= 0
                && !text.is_null()
            {
                out = Some(CStr::from_ptr(text).to_string_lossy().into_owned());
            }
            while sd_bus_message_at_end(m, 0) == 0 {
                if sd_bus_message_skip(m, ptr::null()) < 0 {
                    break;
                }
            }
            sd_bus_message_exit_container(m);
        }
    } else {
        sd_bus_message_skip(m, contents_ptr);
    }

    sd_bus_message_exit_container(m);
    out
}

#[cfg(has_system_libs)]
fn read_proc_comm(pid: i32) -> String {
    if pid <= 0 {
        return String::new();
    }
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .and_then(|s| s.lines().next().map(|l| l.trim_end_matches(['\r', '\n']).to_string()))
        .unwrap_or_default()
}

#[allow(dead_code)]
struct IbusContextState {
    #[cfg(has_system_libs)]
    bus: *mut sd_bus,
    #[cfg(has_system_libs)]
    ic_slot: *mut sd_bus_slot,
    #[cfg(has_system_libs)]
    service_slot: *mut sd_bus_slot,

    capabilities: u32,
    purpose: u32,
    hints: u32,
    policy: ibus::ContentPolicy,
    client_commit_preedit: bool,

    surrounding_text: String,
    surrounding_cursor: u32,
    surrounding_anchor: u32,
    has_surrounding: bool,
    surrounding_requested: bool,
    has_pushed_context: bool,
    last_context_lang: Lang,
    last_context: SurroundingContext,
    context_push_count: u64,

    cursor_x: i32,
    cursor_y: i32,
    cursor_w: i32,
    cursor_h: i32,
    has_cursor: bool,

    last_preedit: ibus::PreeditData,
    preedit_visible: bool,
    lookup_visible: bool,
    last_aux: String,
    aux_visible: bool,
}

pub struct IbusContext {
    portal: Weak<IbusPortal>,
    id: u64,
    object_path: String,
    sender: String,
    app_id: String,
    named_app: bool,
    auth_scope: String,
    state: RefCell<IbusContextState>,
}

#[cfg(has_system_libs)]
static IC_VTABLE: [sd_bus_vtable; 31] = [
    vtable_start(0),
    vtable_writable_property(
        b"ContentType\0",
        b"(uu)\0",
        IbusContext::get_content_type_prop,
        IbusContext::set_content_type_prop,
        0,
    ),
    vtable_writable_property(
        b"ClientCommitPreedit\0",
        b"(b)\0",
        IbusContext::get_client_commit_preedit_prop,
        IbusContext::set_client_commit_preedit_prop,
        0,
    ),
    vtable_method(b"ProcessKeyEvent\0", b"uuu\0", b"b\0", IbusContext::on_process_key_event, SD_BUS_VTABLE_UNPRIVILEGED),
    vtable_method(b"FocusIn\0", b"\0", b"\0", IbusContext::on_focus_in_call, SD_BUS_VTABLE_UNPRIVILEGED),
    vtable_method(b"FocusOut\0", b"\0", b"\0", IbusContext::on_focus_out_call, SD_BUS_VTABLE_UNPRIVILEGED),
    vtable_method(b"Reset\0", b"\0", b"\0", IbusContext::on_reset_call, SD_BUS_VTABLE_UNPRIVILEGED),
    vtable_method(b"SetCursorLocation\0", b"iiii\0", b"\0", IbusContext::on_set_cursor_location, SD_BUS_VTABLE_UNPRIVILEGED),
    vtable_method(b"SetCursorLocationRelative\0", b"iiii\0", b"\0", IbusContext::on_set_cursor_location_relative, SD_BUS_VTABLE_UNPRIVILEGED),
    vtable_method(b"SetCapabilities\0", b"u\0", b"\0", IbusContext::on_set_capabilities, SD_BUS_VTABLE_UNPRIVILEGED),
    vtable_method(b"SetContentType\0", b"uu\0", b"\0", IbusContext::on_set_content_type, SD_BUS_VTABLE_UNPRIVILEGED),
    vtable_method(b"SetSurroundingText\0", b"vuu\0", b"\0", IbusContext::on_set_surrounding_text, SD_BUS_VTABLE_UNPRIVILEGED),
    vtable_method(b"PropertyActivate\0", b"su\0", b"\0", IbusContext::on_property_activate, SD_BUS_VTABLE_UNPRIVILEGED),
    vtable_method(b"SetEngine\0", b"s\0", b"\0", IbusContext::on_set_engine, SD_BUS_VTABLE_UNPRIVILEGED),
    vtable_signal(b"CommitText\0", b"v\0", 0),
    vtable_signal(b"UpdatePreeditText\0", b"vub\0", 0),
    vtable_signal(b"UpdatePreeditTextWithMode\0", b"vubu\0", 0),
    vtable_signal(b"ShowPreeditText\0", b"\0", 0),
    vtable_signal(b"HidePreeditText\0", b"\0", 0),
    vtable_signal(b"UpdateAuxiliaryText\0", b"vb\0", 0),
    vtable_signal(b"ShowAuxiliaryText\0", b"\0", 0),
    vtable_signal(b"HideAuxiliaryText\0", b"\0", 0),
    vtable_signal(b"UpdateLookupTable\0", b"vb\0", 0),
    vtable_signal(b"ShowLookupTable\0", b"\0", 0),
    vtable_signal(b"HideLookupTable\0", b"\0", 0),
    vtable_signal(b"RequireSurroundingText\0", b"\0", 0),
    vtable_signal(b"DeleteSurroundingText\0", b"iu\0", 0),
    vtable_signal(b"ForwardKeyEvent\0", b"uuu\0", 0),
    vtable_signal(b"Enabled\0", b"\0", 0),
    vtable_signal(b"Disabled\0", b"\0", 0),
    vtable_end(),
];

#[cfg(has_system_libs)]
static SERVICE_VTABLE: [sd_bus_vtable; 3] = [
    vtable_start(0),
    vtable_method(b"Destroy\0", b"\0", b"\0", IbusContext::on_destroy, SD_BUS_VTABLE_UNPRIVILEGED),
    vtable_end(),
];

impl IbusContext {
    pub fn new(
        portal: &Rc<IbusPortal>,
        id: u64,
        object_path: String,
        sender: String,
        app_id: String,
        named_app: bool,
        auth_scope: String,
    ) -> Rc<Self> {
        Rc::new(Self {
            portal: Rc::downgrade(portal),
            id,
            object_path,
            sender,
            app_id,
            named_app,
            auth_scope,
            state: RefCell::new(IbusContextState {
                #[cfg(has_system_libs)]
                bus: ptr::null_mut(),
                #[cfg(has_system_libs)]
                ic_slot: ptr::null_mut(),
                #[cfg(has_system_libs)]
                service_slot: ptr::null_mut(),
                capabilities: ibus::CAP_PREEDIT_TEXT | ibus::CAP_FOCUS,
                purpose: 0,
                hints: 0,
                policy: ibus::ContentPolicy::default(),
                client_commit_preedit: false,
                surrounding_text: String::new(),
                surrounding_cursor: 0,
                surrounding_anchor: 0,
                has_surrounding: false,
                surrounding_requested: false,
                has_pushed_context: false,
                last_context_lang: Lang::English,
                last_context: SurroundingContext::default(),
                context_push_count: 0,
                cursor_x: 0,
                cursor_y: 0,
                cursor_w: 0,
                cursor_h: 0,
                has_cursor: false,
                last_preedit: ibus::PreeditData::default(),
                preedit_visible: false,
                lookup_visible: false,
                last_aux: String::new(),
                aux_visible: false,
            }),
        })
    }

    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn object_path(&self) -> &str {
        &self.object_path
    }
    pub fn sender(&self) -> &str {
        &self.sender
    }
    pub fn app_id(&self) -> &str {
        &self.app_id
    }
    pub fn auth_scope(&self) -> &str {
        &self.auth_scope
    }
    pub fn named_app(&self) -> bool {
        self.named_app
    }
    pub fn context_push_count(&self) -> u64 {
        self.state.borrow().context_push_count
    }

    fn has_trusted_scope(&self) -> bool {
        !self.auth_scope.is_empty()
    }

    fn invalidate_pushed_context(&self) {
        let mut st = self.state.borrow_mut();
        st.has_pushed_context = false;
        st.last_context = SurroundingContext::default();
    }

    fn is_focused_in(&self, portal: &IbusPortal) -> bool {
        portal
            .focused_context()
            .map(|f| f.id == self.id && std::ptr::eq(Rc::as_ptr(&f), self as *const Self))
            .unwrap_or(false)
    }

    fn forward_surrounding_context(&self, allow_start: bool) {
        let Some(portal) = self.portal.upgrade() else {
            return;
        };
        if !self.is_focused_in(&portal) {
            return;
        }
        let (has_surr, policy, text, cursor, anchor) = {
            let st = self.state.borrow();
            (
                st.has_surrounding,
                st.policy,
                st.surrounding_text.clone(),
                st.surrounding_cursor,
                st.surrounding_anchor,
            )
        };
        if !has_surr || policy.bypass_ime || policy.field == Field::Password {
            return;
        }
        let app = portal.app();
        let (field_is_pw, lang, should_skip) = app.with_core_mut(|c| {
            let field_is_pw = c.field() == Field::Password;
            let lang = c.language();
            let skip = match c.running(lang) {
                None => !allow_start || lang == Lang::English,
                Some(e) => e.composing(),
            };
            (field_is_pw, lang, skip)
        });
        if field_is_pw || should_skip {
            return;
        }

        let next = ibus::extract_surrounding_context(&text, cursor, anchor);
        {
            let mut st = self.state.borrow_mut();
            if st.has_pushed_context && lang == st.last_context_lang && next == st.last_context {
                return;
            }
            st.has_pushed_context = true;
            st.last_context_lang = lang;
            st.last_context = next.clone();
            st.context_push_count += 1;
        }
        app.with_core_mut(|c| c.set_context(&next.before, &next.after, next.selection));
    }

    pub fn on_focus_in(self: &Rc<Self>) {
        let Some(portal) = self.portal.upgrade() else {
            return;
        };
        let app = portal.app();
        let sink: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        app.set_active_frontend(&sink);
        app.focus_app(&self.app_id, false);
        let policy = self.state.borrow().policy;
        let trusted = self.has_trusted_scope();
        app.with_core_mut(|c| {
            c.set_scope(&self.auth_scope, trusted);
            c.set_field(policy.field, policy.learning);
        });
        self.invalidate_pushed_context();
        app.update_status();
        self.maybe_request_surrounding_text();
        self.forward_surrounding_context(false);
    }

    pub fn on_focus_out(self: &Rc<Self>) {
        {
            let mut st = self.state.borrow_mut();
            st.surrounding_requested = false;
            st.surrounding_text.clear();
            st.surrounding_cursor = 0;
            st.surrounding_anchor = 0;
            st.has_surrounding = false;
            st.has_pushed_context = false;
            st.last_context = SurroundingContext::default();
        }
        let Some(portal) = self.portal.upgrade() else {
            return;
        };
        let app = portal.app();
        let (lang, pinyin_row) = app.with_core(|c| (c.language(), c.settings().pinyin_row));
        let in_panel = self.wants_preedit_in_panel(lang, pinyin_row);
        let client_commit = self.state.borrow().client_commit_preedit;
        app.with_core_mut(|c| {
            if !in_panel && client_commit {
                c.clear();
            } else {
                c.focus_out();
            }
        });
        let sink: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        app.update(Some(&sink), false);
        app.with_core_mut(|c| c.set_scope("", false));
        self.hide_client_preedit();
        self.hide_lookup_table();
        self.hide_auxiliary_text();
        if let Some(popup) = app.popup_controller() {
            popup.hide(true);
        }
        app.clear_active_frontend(&sink);
    }

    pub fn on_reset(self: &Rc<Self>) {
        let Some(portal) = self.portal.upgrade() else {
            return;
        };
        if !self.is_focused_in(&portal) {
            return;
        }
        self.invalidate_pushed_context();
        let app = portal.app();
        let (lang, pinyin_row) = app.with_core(|c| (c.language(), c.settings().pinyin_row));
        let in_panel = self.wants_preedit_in_panel(lang, pinyin_row);
        let client_commit = self.state.borrow().client_commit_preedit;
        app.with_core_mut(|c| {
            if !in_panel && client_commit {
                c.clear();
            } else {
                c.focus_out();
            }
        });
        let sink: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        app.update(Some(&sink), false);
        self.hide_client_preedit();
        self.hide_lookup_table();
        self.hide_auxiliary_text();
        if let Some(popup) = app.popup_controller() {
            popup.hide(true);
        }
    }

    pub fn on_content_type(&self, purpose: u32, hints: u32) {
        let policy = ibus::content_policy_from_ibus(purpose, hints);
        {
            let mut st = self.state.borrow_mut();
            st.purpose = purpose;
            st.hints = hints;
            st.policy = policy;
            if policy.bypass_ime || policy.field == Field::Password {
                st.surrounding_requested = false;
                st.surrounding_text.clear();
                st.surrounding_cursor = 0;
                st.surrounding_anchor = 0;
                st.has_surrounding = false;
                st.has_pushed_context = false;
                st.last_context = SurroundingContext::default();
            }
        }
        let Some(portal) = self.portal.upgrade() else {
            return;
        };
        if !self.is_focused_in(&portal) {
            return;
        }
        let app = portal.app();
        app.with_core_mut(|c| c.set_field(policy.field, policy.learning));
        if policy.bypass_ime {
            app.with_core_mut(|c| c.clear());
            self.hide_client_preedit();
            self.hide_lookup_table();
            self.hide_auxiliary_text();
            if let Some(popup) = app.popup_controller() {
                popup.hide(true);
            }
        } else {
            self.maybe_request_surrounding_text();
            self.forward_surrounding_context(false);
        }
    }

    pub fn on_surrounding_text(&self, text: String, cursor_pos: u32, anchor_pos: u32) {
        {
            let mut st = self.state.borrow_mut();
            if st.policy.bypass_ime || st.policy.field == Field::Password {
                st.surrounding_text.clear();
                st.surrounding_cursor = 0;
                st.surrounding_anchor = 0;
                st.has_surrounding = false;
                st.has_pushed_context = false;
                st.last_context = SurroundingContext::default();
                return;
            }
            st.surrounding_text = text;
            st.surrounding_cursor = cursor_pos;
            st.surrounding_anchor = anchor_pos;
            st.has_surrounding = true;
        }
        if let Some(portal) = self.portal.upgrade() {
            if self.is_focused_in(&portal) {
                self.forward_surrounding_context(false);
            }
        }
    }

    fn maybe_request_surrounding_text(&self) {
        let Some(portal) = self.portal.upgrade() else {
            return;
        };
        let focused = self.is_focused_in(&portal);
        let should_emit = {
            let mut st = self.state.borrow_mut();
            if !focused || st.policy.bypass_ime || (st.capabilities & ibus::CAP_SURROUNDING_TEXT) == 0 {
                st.surrounding_requested = false;
                false
            } else if !st.surrounding_requested {
                st.surrounding_requested = true;
                true
            } else {
                false
            }
        };
        if should_emit {
            #[cfg(has_system_libs)]
            self.emit_simple_signal(b"RequireSurroundingText\0");
        }
    }

    #[cfg(has_system_libs)]
    pub fn export_on_bus(self: &Rc<Self>, bus: *mut sd_bus) -> bool {
        let path_c = CString::new(self.object_path.as_str()).unwrap_or_default();
        let userdata = Rc::as_ptr(self) as *mut c_void;
        let mut ic_slot = ptr::null_mut();
        let mut service_slot = ptr::null_mut();

        self.state.borrow_mut().bus = bus;
        let r = unsafe {
            sd_bus_add_object_vtable(
                bus,
                &mut ic_slot,
                path_c.as_ptr(),
                IC_INTERFACE.as_ptr() as *const c_char,
                IC_VTABLE.as_ptr(),
                userdata,
            )
        };
        if r < 0 {
            eprintln!(
                "sebtype-im: failed to add IBus InputContext vtable {}: {}",
                self.object_path,
                libc_sys::strerror_string(-r)
            );
            self.unexport();
            return false;
        }
        self.state.borrow_mut().ic_slot = ic_slot;

        let r = unsafe {
            sd_bus_add_object_vtable(
                bus,
                &mut service_slot,
                path_c.as_ptr(),
                SERVICE_INTERFACE.as_ptr() as *const c_char,
                SERVICE_VTABLE.as_ptr(),
                userdata,
            )
        };
        if r < 0 {
            eprintln!(
                "sebtype-im: failed to add IBus Service vtable {}: {}",
                self.object_path,
                libc_sys::strerror_string(-r)
            );
            self.unexport();
            return false;
        }
        self.state.borrow_mut().service_slot = service_slot;
        true
    }

    pub fn unexport(&self) {
        #[cfg(has_system_libs)]
        {
            let mut st = self.state.borrow_mut();
            unsafe {
                systemd::unref_bus_slot(&mut st.service_slot);
                systemd::unref_bus_slot(&mut st.ic_slot);
            }
            st.bus = ptr::null_mut();
        }
    }

    #[cfg(has_system_libs)]
    unsafe fn new_context_signal(&self, member: &[u8]) -> *mut sd_bus_message {
        let bus = self.state.borrow().bus;
        if bus.is_null() || self.sender.is_empty() {
            return ptr::null_mut();
        }
        let path_c = CString::new(self.object_path.as_str()).unwrap_or_default();
        let sender_c = CString::new(self.sender.as_str()).unwrap_or_default();
        let mut sig: *mut sd_bus_message = ptr::null_mut();
        if sd_bus_message_new_signal(
            bus,
            &mut sig,
            path_c.as_ptr(),
            IC_INTERFACE.as_ptr() as *const c_char,
            member.as_ptr() as *const c_char,
        ) < 0
        {
            return ptr::null_mut();
        }
        if sd_bus_message_set_destination(sig, sender_c.as_ptr()) < 0 {
            sd_bus_message_unref(sig);
            return ptr::null_mut();
        }
        sig
    }

    #[cfg(has_system_libs)]
    fn emit_simple_signal(&self, member: &[u8]) {
        let bus = self.state.borrow().bus;
        unsafe {
            let sig = self.new_context_signal(member);
            if sig.is_null() {
                return;
            }
            sd_bus_send(bus, sig, ptr::null_mut());
            sd_bus_message_unref(sig);
        }
    }

    #[cfg(has_system_libs)]
    unsafe fn check_owner(&self, m: *mut sd_bus_message, ret_error: *mut sd_bus_error) -> c_int {
        let caller = if m.is_null() {
            ptr::null()
        } else {
            sd_bus_message_get_sender(m)
        };
        let matches = !caller.is_null()
            && !self.sender.is_empty()
            && CStr::from_ptr(caller).to_bytes() == self.sender.as_bytes();
        if !matches {
            let path_c = CString::new(self.object_path.as_str()).unwrap_or_default();
            return sd_bus_error_setf(
                ret_error,
                SD_BUS_ERROR_ACCESS_DENIED.as_ptr() as *const c_char,
                b"InputContext %s belongs to another D-Bus connection\0".as_ptr() as *const c_char,
                path_c.as_ptr(),
            );
        }
        0
    }

    #[cfg(has_system_libs)]
    fn emit_commit_text(&self, text: &str) {
        let bus = self.state.borrow().bus;
        unsafe {
            let sig = self.new_context_signal(b"CommitText\0");
            if sig.is_null() {
                return;
            }
            if append_ibus_text_variant(sig, text, &[]) >= 0 {
                sd_bus_send(bus, sig, ptr::null_mut());
            }
            sd_bus_message_unref(sig);
        }
    }

    #[cfg(has_system_libs)]
    fn emit_delete_surrounding_text(&self, offset: i32, nchars: u32) {
        let bus = self.state.borrow().bus;
        unsafe {
            let sig = self.new_context_signal(b"DeleteSurroundingText\0");
            if sig.is_null() {
                return;
            }
            if sd_bus_message_append(sig, b"iu\0".as_ptr() as *const c_char, offset, nchars) >= 0 {
                sd_bus_send(bus, sig, ptr::null_mut());
            }
            sd_bus_message_unref(sig);
        }
    }

    #[cfg(has_system_libs)]
    fn emit_preedit(&self, data: ibus::PreeditData) {
        let (bus, was_visible, client_commit) = {
            let mut st = self.state.borrow_mut();
            if st.bus.is_null() {
                return;
            }
            let was = st.preedit_visible;
            st.preedit_visible = data.visible;
            st.last_preedit = data.clone();
            (st.bus, was, st.client_commit_preedit)
        };
        let sig_name: &[u8] = if client_commit {
            b"UpdatePreeditTextWithMode\0"
        } else {
            b"UpdatePreeditText\0"
        };
        unsafe {
            let sig = self.new_context_signal(sig_name);
            if sig.is_null() {
                return;
            }
            let mut r = append_ibus_text_variant(sig, &data.text, &data.attrs);
            let vis: c_int = if data.visible { 1 } else { 0 };
            if r >= 0 {
                if client_commit {
                    r = sd_bus_message_append(
                        sig,
                        b"ubu\0".as_ptr() as *const c_char,
                        data.cursor_pos,
                        vis,
                        ibus::PREEDIT_COMMIT,
                    );
                } else {
                    r = sd_bus_message_append(sig, b"ub\0".as_ptr() as *const c_char, data.cursor_pos, vis);
                }
            }
            if r >= 0 {
                sd_bus_send(bus, sig, ptr::null_mut());
            }
            sd_bus_message_unref(sig);
        }
        if data.visible && !was_visible {
            self.emit_simple_signal(b"ShowPreeditText\0");
        } else if !data.visible && was_visible {
            self.emit_simple_signal(b"HidePreeditText\0");
        }
    }

    fn hide_client_preedit(&self) {
        #[cfg(has_system_libs)]
        {
            let should = {
                let st = self.state.borrow();
                st.preedit_visible || !st.last_preedit.text.is_empty()
            };
            if should {
                self.emit_preedit(ibus::PreeditData::default());
            }
        }
    }

    #[cfg(has_system_libs)]
    fn emit_lookup_table(&self, page: &Page) {
        let (bus, was_visible) = {
            let mut st = self.state.borrow_mut();
            if st.bus.is_null() {
                return;
            }
            let was = st.lookup_visible;
            st.lookup_visible = true;
            (st.bus, was)
        };
        let page_size = self
            .portal
            .upgrade()
            .map(|p| p.app().with_core(|c| c.settings().page_size.max(1) as u32))
            .unwrap_or(6);
        unsafe {
            let sig = self.new_context_signal(b"UpdateLookupTable\0");
            if sig.is_null() {
                return;
            }
            let mut r = append_ibus_lookup_table_variant(sig, page, page_size);
            let vis: c_int = 1;
            if r >= 0 {
                r = sd_bus_message_append_basic(sig, b'b' as c_char, (&vis as *const c_int) as *const c_void);
            }
            if r >= 0 {
                sd_bus_send(bus, sig, ptr::null_mut());
            }
            sd_bus_message_unref(sig);
        }
        if !was_visible {
            self.emit_simple_signal(b"ShowLookupTable\0");
        }
    }

    fn hide_lookup_table(&self) {
        #[cfg(has_system_libs)]
        {
            let should = {
                let mut st = self.state.borrow_mut();
                if !st.lookup_visible || st.bus.is_null() {
                    false
                } else {
                    st.lookup_visible = false;
                    true
                }
            };
            if should {
                self.emit_simple_signal(b"HideLookupTable\0");
            }
        }
    }

    #[cfg(has_system_libs)]
    fn emit_auxiliary_text(&self, text: &str) {
        let (bus, was_visible) = {
            let mut st = self.state.borrow_mut();
            if st.bus.is_null() {
                return;
            }
            let was = st.aux_visible;
            st.last_aux = text.to_string();
            st.aux_visible = true;
            (st.bus, was)
        };
        unsafe {
            let sig = self.new_context_signal(b"UpdateAuxiliaryText\0");
            if sig.is_null() {
                return;
            }
            let mut r = append_ibus_text_variant(sig, text, &[]);
            let vis: c_int = 1;
            if r >= 0 {
                r = sd_bus_message_append_basic(sig, b'b' as c_char, (&vis as *const c_int) as *const c_void);
            }
            if r >= 0 {
                sd_bus_send(bus, sig, ptr::null_mut());
            }
            sd_bus_message_unref(sig);
        }
        if !was_visible {
            self.emit_simple_signal(b"ShowAuxiliaryText\0");
        }
    }

    fn hide_auxiliary_text(&self) {
        #[cfg(has_system_libs)]
        {
            let should = {
                let mut st = self.state.borrow_mut();
                if !st.aux_visible || st.bus.is_null() {
                    false
                } else {
                    st.aux_visible = false;
                    st.last_aux.clear();
                    true
                }
            };
            if should {
                self.emit_simple_signal(b"HideAuxiliaryText\0");
            }
        }
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_process_key_event(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(m, ret_error);
        if r < 0 { return r; }
        let mut keyval: u32 = 0;
        let mut keycode: u32 = 0;
        let mut state: u32 = 0;
        let r = sd_bus_message_read(
            m,
            b"uuu\0".as_ptr() as *const c_char,
            &mut keyval,
            &mut keycode,
            &mut state,
        );
        if r < 0 { return r; }

        let policy = this.state.borrow().policy;
        if policy.bypass_ime {
            let taken: c_int = 0;
            return sd_bus_reply_method_return(m, b"b\0".as_ptr() as *const c_char, taken);
        }

        let Some(portal) = this.portal.upgrade() else {
            return sd_bus_reply_method_return(m, b"b\0".as_ptr() as *const c_char, 0i32);
        };
        let Some(ctx_rc) = portal.get_context(this.id) else {
            return sd_bus_reply_method_return(m, b"b\0".as_ptr() as *const c_char, 0i32);
        };
        if !this.is_focused_in(&portal) {
            portal.focus_context(&ctx_rc);
        }

        let app = portal.app();
        app.with_core_mut(|c| {
            if c.field() != policy.field || c.field_learning() != policy.learning {
                c.set_field(policy.field, policy.learning);
            }
        });

        let k = ibus::key_from_ibus(keyval, state);
        let lang_before = app.with_core(|c| c.language());
        let (has_surr, caps, has_pushed, surr_text, surr_cur, surr_anch) = {
            let st = this.state.borrow();
            (
                st.has_surrounding,
                st.capabilities,
                st.has_pushed_context,
                st.surrounding_text.clone(),
                st.surrounding_cursor,
                st.surrounding_anchor,
            )
        };
        if k.sym == KEY_BACKSPACE
            && (k.mods & modifier::CTRL) != 0
            && !k.release
            && has_surr
            && (caps & ibus::CAP_SURROUNDING_TEXT) != 0
        {
            let byte_off = ibus::utf8_byte_offset_for_code_points(&surr_text, surr_cur as usize);
            this.invalidate_pushed_context();
            app.with_core_mut(|c| c.set_context(&surr_text[..byte_off], "", surr_anch != surr_cur));
        } else if !k.release && types_text(&k) && has_surr && !has_pushed {
            this.forward_surrounding_context(true);
        }
        if !k.release && !is_modifier(k.sym) {
            this.invalidate_pushed_context();
        }

        let sink: Rc<dyn FrontendSink> = ctx_rc.clone() as Rc<dyn FrontendSink>;
        let taken_bool = app.process_key(&k, Some(&sink));
        let lang_after = app.with_core(|c| c.language());
        if lang_after != lang_before {
            this.invalidate_pushed_context();
            this.forward_surrounding_context(false);
        } else if !k.release && !is_modifier(k.sym) && k.sym != KEY_CAPS_LOCK && !taken_bool {
            let mut st = this.state.borrow_mut();
            st.surrounding_text.clear();
            st.surrounding_cursor = 0;
            st.surrounding_anchor = 0;
            st.has_surrounding = false;
        }
        let taken: c_int = if taken_bool { 1 } else { 0 };
        sd_bus_reply_method_return(m, b"b\0".as_ptr() as *const c_char, taken)
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_focus_in_call(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(m, ret_error);
        if r < 0 { return r; }
        if let Some(portal) = this.portal.upgrade() {
            if let Some(ctx_rc) = portal.get_context(this.id) {
                portal.focus_context(&ctx_rc);
            }
        }
        sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char)
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_focus_out_call(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(m, ret_error);
        if r < 0 { return r; }
        if let Some(portal) = this.portal.upgrade() {
            if let Some(ctx_rc) = portal.get_context(this.id) {
                portal.unfocus_context(&ctx_rc);
            }
        }
        sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char)
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_reset_call(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(m, ret_error);
        if r < 0 { return r; }
        if let Some(portal) = this.portal.upgrade() {
            if let Some(ctx_rc) = portal.get_context(this.id) {
                ctx_rc.on_reset();
            }
        }
        sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char)
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_set_cursor_location(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(m, ret_error);
        if r < 0 { return r; }
        let (mut x, mut y, mut w, mut h) = (0i32, 0i32, 0i32, 0i32);
        let r = sd_bus_message_read(
            m,
            b"iiii\0".as_ptr() as *const c_char,
            &mut x,
            &mut y,
            &mut w,
            &mut h,
        );
        if r < 0 { return r; }
        {
            let mut st = this.state.borrow_mut();
            st.cursor_x = x;
            st.cursor_y = y;
            st.cursor_w = w;
            st.cursor_h = h;
            st.has_cursor = true;
        }
        if let Some(portal) = this.portal.upgrade() {
            if this.is_focused_in(&portal) {
                if let Some(popup) = portal.app().popup_controller() {
                    popup.reposition_x11(CaretRect { x, y, w, h, valid: true });
                }
            }
        }
        sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char)
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_set_cursor_location_relative(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(m, ret_error);
        if r < 0 { return r; }
        let (mut x, mut y, mut w, mut h) = (0i32, 0i32, 0i32, 0i32);
        let r = sd_bus_message_read(
            m,
            b"iiii\0".as_ptr() as *const c_char,
            &mut x,
            &mut y,
            &mut w,
            &mut h,
        );
        if r < 0 { return r; }
        this.state.borrow_mut().has_cursor = false;
        sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char)
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_set_capabilities(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(m, ret_error);
        if r < 0 { return r; }
        let mut caps: u32 = 0;
        let r = sd_bus_message_read(m, b"u\0".as_ptr() as *const c_char, &mut caps);
        if r < 0 { return r; }
        this.state.borrow_mut().capabilities = caps;
        this.maybe_request_surrounding_text();
        sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char)
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_set_content_type(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(m, ret_error);
        if r < 0 { return r; }
        let (mut purpose, mut hints) = (0u32, 0u32);
        let r = sd_bus_message_read(m, b"uu\0".as_ptr() as *const c_char, &mut purpose, &mut hints);
        if r < 0 { return r; }
        this.on_content_type(purpose, hints);
        sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char)
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_set_surrounding_text(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(m, ret_error);
        if r < 0 { return r; }
        let parsed = read_ibus_text_variant(m);
        let (mut cursor_pos, mut anchor_pos) = (0u32, 0u32);
        let r = sd_bus_message_read(m, b"uu\0".as_ptr() as *const c_char, &mut cursor_pos, &mut anchor_pos);
        if r < 0 { return r; }
        if let Some(text) = parsed {
            this.on_surrounding_text(text, cursor_pos, anchor_pos);
        }
        sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char)
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_property_activate(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(m, ret_error);
        if r < 0 { return r; }
        let mut name: *const c_char = ptr::null();
        let mut state: u32 = 0;
        let r = sd_bus_message_read(m, b"su\0".as_ptr() as *const c_char, &mut name, &mut state);
        if r < 0 { return r; }
        sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char)
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_set_engine(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(m, ret_error);
        if r < 0 { return r; }
        let mut name: *const c_char = ptr::null();
        let r = sd_bus_message_read(m, b"s\0".as_ptr() as *const c_char, &mut name);
        if r < 0 { return r; }
        sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char)
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_destroy(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(m, ret_error);
        if r < 0 { return r; }
        let id = this.id;
        let portal = this.portal.upgrade();
        let r = sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char);
        if let Some(p) = portal {
            p.schedule_destroy_context(id);
        }
        r
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn get_content_type_prop(
        b: *mut sd_bus, _: *const c_char, _: *const c_char, _: *const c_char,
        reply: *mut sd_bus_message, userdata: *mut c_void, err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(sd_bus_get_current_message(b), err);
        if r < 0 { return r; }
        let (purpose, hints) = {
            let st = this.state.borrow();
            (st.purpose, st.hints)
        };
        sd_bus_message_append(reply, b"(uu)\0".as_ptr() as *const c_char, purpose, hints)
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn set_content_type_prop(
        b: *mut sd_bus, _: *const c_char, _: *const c_char, _: *const c_char,
        val: *mut sd_bus_message, userdata: *mut c_void, err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(sd_bus_get_current_message(b), err);
        if r < 0 { return r; }
        let (mut purpose, mut hints) = (0u32, 0u32);
        let r = sd_bus_message_read(val, b"(uu)\0".as_ptr() as *const c_char, &mut purpose, &mut hints);
        if r < 0 { return r; }
        this.on_content_type(purpose, hints);
        0
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn get_client_commit_preedit_prop(
        b: *mut sd_bus, _: *const c_char, _: *const c_char, _: *const c_char,
        reply: *mut sd_bus_message, userdata: *mut c_void, err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(sd_bus_get_current_message(b), err);
        if r < 0 { return r; }
        let bval: c_int = if this.state.borrow().client_commit_preedit { 1 } else { 0 };
        sd_bus_message_append(reply, b"(b)\0".as_ptr() as *const c_char, bval)
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn set_client_commit_preedit_prop(
        b: *mut sd_bus, _: *const c_char, _: *const c_char, _: *const c_char,
        val: *mut sd_bus_message, userdata: *mut c_void, err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = this.check_owner(sd_bus_get_current_message(b), err);
        if r < 0 { return r; }
        let mut bval: c_int = 0;
        let r = sd_bus_message_read(val, b"(b)\0".as_ptr() as *const c_char, &mut bval);
        if r < 0 { return r; }
        this.state.borrow_mut().client_commit_preedit = bval != 0;
        0
    }
}

impl FrontendSink for IbusContext {
    fn wants_preedit_in_panel(&self, lang: Lang, pinyin_row_setting: bool) -> bool {
        if (self.state.borrow().capabilities & ibus::CAP_PREEDIT_TEXT) == 0 {
            return true;
        }
        if let Some(portal) = self.portal.upgrade() {
            if let Some(popup) = portal.app().popup_controller() {
                if popup.has_x11_popup() {
                    return lang == Lang::Chinese && pinyin_row_setting;
                }
            }
        }
        false
    }

    fn apply_update(&self, u: &PanelUpdate) {
        #[cfg(not(has_system_libs))]
        let _ = u;
        #[cfg(has_system_libs)]
        {
            if self.state.borrow().bus.is_null() {
                return;
            }
            if u.delete_before > 0 {
                self.emit_delete_surrounding_text(-u.delete_before, u.delete_before as u32);
                let mut st = self.state.borrow_mut();
                st.surrounding_text.clear();
                st.surrounding_cursor = 0;
                st.surrounding_anchor = 0;
                st.has_surrounding = false;
                st.has_pushed_context = false;
                st.last_context = SurroundingContext::default();
            }
            if !u.commit.is_empty() {
                if self.state.borrow().preedit_visible {
                    self.hide_client_preedit();
                }
                self.emit_commit_text(&u.commit);
                let mut st = self.state.borrow_mut();
                st.surrounding_text.clear();
                st.surrounding_cursor = 0;
                st.surrounding_anchor = 0;
                st.has_surrounding = false;
                st.has_pushed_context = false;
                st.last_context = SurroundingContext::default();
            }

            let caps = self.state.borrow().capabilities;
            if (caps & ibus::CAP_PREEDIT_TEXT) != 0 && !u.preedit_in_panel {
                let next = ibus::build_preedit_data(&u.preedit);
                let changed = {
                    let st = self.state.borrow();
                    next != st.last_preedit || next.visible != st.preedit_visible
                };
                if changed {
                    self.emit_preedit(next);
                }
            } else if self.state.borrow().preedit_visible {
                self.hide_client_preedit();
            }

            if u.hold_panel {
                return;
            }

            if (caps & ibus::CAP_LOOKUP_TABLE) != 0 {
                if !u.page.is_empty() {
                    self.emit_lookup_table(&u.page);
                } else if self.state.borrow().lookup_visible {
                    self.hide_lookup_table();
                }
            }

            if (caps & ibus::CAP_AUXILIARY_TEXT) != 0 {
                let mut aux_text = u.aux.clone();
                if aux_text.is_empty() && u.preedit_in_panel && !u.preedit.is_empty() {
                    aux_text = u.preedit.text();
                }
                if aux_text.is_empty() && !u.notice.is_empty() {
                    aux_text = u.notice.clone();
                }
                if !aux_text.is_empty() {
                    let changed = {
                        let st = self.state.borrow();
                        aux_text != st.last_aux || !st.aux_visible
                    };
                    if changed {
                        self.emit_auxiliary_text(&aux_text);
                    }
                } else if self.state.borrow().aux_visible {
                    self.hide_auxiliary_text();
                }
            }

            if let Some(portal) = self.portal.upgrade() {
                let app = portal.app();
                if let Some(popup) = app.popup_controller() {
                    if popup.has_x11_popup() {
                        let (lang, trad, icon) = app.with_core_mut(|c| {
                            let l = c.language();
                            (l, l == Lang::Chinese && c.alternate(), c.icon())
                        });
                        let caret = {
                            let st = self.state.borrow();
                            CaretRect {
                                x: st.cursor_x,
                                y: st.cursor_y,
                                w: st.cursor_w,
                                h: st.cursor_h,
                                valid: st.has_cursor,
                            }
                        };
                        popup.show_update(
                            PopupBackend::X11,
                            u,
                            lang,
                            app.ui_language(),
                            trad,
                            &icon,
                            caret,
                        );
                    }
                }
            }
        }
    }

    fn hide_notice(&self) {
        if let Some(portal) = self.portal.upgrade() {
            if let Some(popup) = portal.app().popup_controller() {
                popup.hide_notice();
            }
        }
    }
}

impl Drop for IbusContext {
    fn drop(&mut self) {
        self.unexport();
    }
}

#[cfg(has_system_libs)]
static PORTAL_VTABLE: [sd_bus_vtable; 3] = [
    vtable_start(0),
    vtable_method(
        b"CreateInputContext\0",
        b"s\0",
        b"o\0",
        IbusPortal::on_create_input_context,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_end(),
];

#[allow(dead_code)]
struct IbusPortalState {
    #[cfg(has_system_libs)]
    portal_slot: *mut sd_bus_slot,
    #[cfg(has_system_libs)]
    owner_watch_slot: *mut sd_bus_slot,
    #[cfg(has_system_libs)]
    destroy_defer: *mut sd_event_source,
    name_acquired: bool,
    next_id: u64,
    contexts: HashMap<u64, Rc<IbusContext>>,
    pending_destroy: Vec<u64>,
    focused: Option<Rc<IbusContext>>,
}

#[allow(dead_code)]
pub struct IbusPortal {
    app: Rc<SebTypeApp>,
    bus: BusPtr,
    event: EventLoopPtr,
    state: RefCell<IbusPortalState>,
}

impl IbusPortal {
    pub fn new(app: Rc<SebTypeApp>, bus: BusPtr, event: EventLoopPtr) -> Rc<Self> {
        Rc::new(Self {
            app,
            bus,
            event,
            state: RefCell::new(IbusPortalState {
                #[cfg(has_system_libs)]
                portal_slot: ptr::null_mut(),
                #[cfg(has_system_libs)]
                owner_watch_slot: ptr::null_mut(),
                #[cfg(has_system_libs)]
                destroy_defer: ptr::null_mut(),
                name_acquired: false,
                next_id: 1,
                contexts: HashMap::new(),
                pending_destroy: Vec::new(),
                focused: None,
            }),
        })
    }

    pub fn app(&self) -> &Rc<SebTypeApp> {
        &self.app
    }

    pub fn focused_context(&self) -> Option<Rc<IbusContext>> {
        self.state.borrow().focused.clone()
    }

    pub fn context_count(&self) -> usize {
        self.state.borrow().contexts.len()
    }

    #[cfg(has_system_libs)]
    fn get_context(&self, id: u64) -> Option<Rc<IbusContext>> {
        self.state.borrow().contexts.get(&id).cloned()
    }

    pub fn start(self: &Rc<Self>) -> bool {
        #[cfg(not(has_system_libs))]
        {
            false
        }
        #[cfg(has_system_libs)]
        {
            if self.bus.is_null() || self.event.is_null() {
                return false;
            }
            let weak_dbg = Rc::downgrade(self);
            self.app.add_debug_info_contributor(Rc::new(move |out: &mut String| {
                if let Some(p) = weak_dbg.upgrade() {
                    let st = p.state.borrow();
                    let _ = writeln!(
                        out,
                        "ibus_portal={}",
                        if st.name_acquired { "active" } else { "inactive" }
                    );
                    let _ = writeln!(out, "ibus_contexts={}", st.contexts.len());
                }
            }));

            let userdata = Rc::as_ptr(self) as *mut c_void;
            let mut portal_slot = ptr::null_mut();
            let r = unsafe {
                sd_bus_add_object_vtable(
                    self.bus,
                    &mut portal_slot,
                    PORTAL_PATH.as_ptr() as *const c_char,
                    PORTAL_INTERFACE.as_ptr() as *const c_char,
                    PORTAL_VTABLE.as_ptr(),
                    userdata,
                )
            };
            if r < 0 {
                eprintln!(
                    "sebtype-im: failed to export IBus portal vtable: {}",
                    libc_sys::strerror_string(-r)
                );
                return false;
            }
            self.state.borrow_mut().portal_slot = portal_slot;

            let mut owner_slot = ptr::null_mut();
            let r = unsafe {
                sd_bus_match_signal(
                    self.bus,
                    &mut owner_slot,
                    b"org.freedesktop.DBus\0".as_ptr() as *const c_char,
                    b"/org/freedesktop/DBus\0".as_ptr() as *const c_char,
                    b"org.freedesktop.DBus\0".as_ptr() as *const c_char,
                    b"NameOwnerChanged\0".as_ptr() as *const c_char,
                    Some(Self::on_name_owner_changed),
                    userdata,
                )
            };
            if r < 0 {
                eprintln!(
                    "sebtype-im: warning: IBus NameOwnerChanged watch failed: {}",
                    libc_sys::strerror_string(-r)
                );
            } else {
                self.state.borrow_mut().owner_watch_slot = owner_slot;
            }

            let r = unsafe {
                sd_bus_request_name(
                    self.bus,
                    BUS_NAME.as_ptr() as *const c_char,
                    SD_BUS_NAME_REPLACE_EXISTING | SD_BUS_NAME_ALLOW_REPLACEMENT,
                )
            };
            if r < 0 {
                eprintln!(
                    "sebtype-im: warning: could not claim org.freedesktop.portal.IBus: {}",
                    libc_sys::strerror_string(-r)
                );
                return false;
            }
            self.state.borrow_mut().name_acquired = true;
            true
        }
    }

    pub fn stop(&self) {
        let focused = {
            let mut st = self.state.borrow_mut();
            #[cfg(has_system_libs)]
            unsafe {
                systemd::unref_event_source(&mut st.destroy_defer);
            }
            st.pending_destroy.clear();
            st.focused.take()
        };
        if let Some(f) = focused {
            self.app.with_core_mut(|c| c.set_scope("", false));
            let sink: Rc<dyn FrontendSink> = f as Rc<dyn FrontendSink>;
            self.app.clear_active_frontend(&sink);
        }
        let contexts: Vec<Rc<IbusContext>> = {
            let mut st = self.state.borrow_mut();
            st.contexts.drain().map(|(_, v)| v).collect()
        };
        for c in contexts {
            c.unexport();
        }
        #[cfg(has_system_libs)]
        {
            let mut st = self.state.borrow_mut();
            if st.name_acquired && !self.bus.is_null() {
                unsafe {
                    sd_bus_release_name(self.bus, BUS_NAME.as_ptr() as *const c_char);
                }
                st.name_acquired = false;
            }
            unsafe {
                systemd::unref_bus_slot(&mut st.owner_watch_slot);
                systemd::unref_bus_slot(&mut st.portal_slot);
            }
        }
    }

    pub fn focus_context(&self, ctx: &Rc<IbusContext>) {
        let prev = {
            let mut st = self.state.borrow_mut();
            if st
                .focused
                .as_ref()
                .map(|cur| Rc::ptr_eq(cur, ctx))
                .unwrap_or(false)
            {
                return;
            }
            st.focused.replace(Rc::clone(ctx))
        };
        if let Some(old) = prev {
            old.on_focus_out();
        }
        ctx.on_focus_in();
    }

    pub fn unfocus_context(&self, ctx: &Rc<IbusContext>) {
        let matched = {
            let mut st = self.state.borrow_mut();
            let same = st
                .focused
                .as_ref()
                .map(|cur| Rc::ptr_eq(cur, ctx))
                .unwrap_or(false);
            if same {
                st.focused = None;
                true
            } else {
                false
            }
        };
        if matched {
            ctx.on_focus_out();
        }
    }

    pub fn schedule_destroy_context(&self, id: u64) {
        #[cfg(not(has_system_libs))]
        {
            self.destroy_context_now(id);
        }
        #[cfg(has_system_libs)]
        {
            if self.event.is_null() {
                self.destroy_context_now(id);
                return;
            }
            let mut st = self.state.borrow_mut();
            st.pending_destroy.push(id);
            if st.destroy_defer.is_null() {
                let mut src = ptr::null_mut();
                unsafe {
                    sd_event_add_defer(
                        self.event,
                        &mut src,
                        Some(Self::on_destroy_defer),
                        (self as *const Self) as *mut c_void,
                    );
                }
                st.destroy_defer = src;
            } else {
                unsafe {
                    sd_event_source_set_enabled(st.destroy_defer, SD_EVENT_ONESHOT);
                }
            }
        }
    }

    fn destroy_context_now(&self, id: u64) {
        let (removed, was_focused) = {
            let mut st = self.state.borrow_mut();
            let Some(ctx) = st.contexts.remove(&id) else {
                return;
            };
            let was_focused = st
                .focused
                .as_ref()
                .map(|f| Rc::ptr_eq(f, &ctx))
                .unwrap_or(false);
            if was_focused {
                st.focused = None;
            }
            (ctx, was_focused)
        };
        if was_focused {
            self.app.with_core_mut(|c| {
                c.clear();
                c.set_scope("", false);
            });
            let sink: Rc<dyn FrontendSink> = Rc::clone(&removed) as Rc<dyn FrontendSink>;
            self.app.clear_active_frontend(&sink);
        }
        if !removed.named_app() {
            self.app.forget_app(removed.app_id());
        }
        removed.unexport();
    }

    #[cfg(has_system_libs)]
    fn destroy_contexts_for_sender(&self, sender: &str) {
        let to_remove: Vec<u64> = self
            .state
            .borrow()
            .contexts
            .iter()
            .filter(|(_, ctx)| ctx.sender() == sender)
            .map(|(&id, _)| id)
            .collect();
        for id in to_remove {
            self.destroy_context_now(id);
        }
    }

    #[cfg(has_system_libs)]
    unsafe fn resolve_app_identity(
        m: *mut sd_bus_message,
        client_name: &str,
        id: u64,
    ) -> (String, bool) {
        let normalized = ibus::normalize_client_name(client_name);
        if !normalized.is_empty() {
            return (normalized.to_string(), true);
        }
        let mut creds: *mut sd_bus_creds = ptr::null_mut();
        if sd_bus_query_sender_creds(m, SD_BUS_CREDS_PID | SD_BUS_CREDS_COMM, &mut creds) >= 0
            && !creds.is_null()
        {
            let mut comm: *const c_char = ptr::null();
            if sd_bus_creds_get_comm(creds, &mut comm) >= 0 && !comm.is_null() && *comm != 0 {
                let name = CStr::from_ptr(comm).to_string_lossy().into_owned();
                sd_bus_creds_unref(creds);
                return (name, true);
            }
            let mut pid: i32 = 0;
            if sd_bus_creds_get_pid(creds, &mut pid) >= 0 && pid > 0 {
                let proc_comm = read_proc_comm(pid);
                sd_bus_creds_unref(creds);
                if !proc_comm.is_empty() {
                    return (proc_comm, true);
                }
            } else {
                sd_bus_creds_unref(creds);
            }
        }
        (format!("ibus-ic-{id}"), false)
    }

    #[cfg(has_system_libs)]
    unsafe fn resolve_authenticated_scope(m: *mut sd_bus_message) -> String {
        if m.is_null() {
            return String::new();
        }
        let mut creds: *mut sd_bus_creds = ptr::null_mut();
        if sd_bus_query_sender_creds(m, SD_BUS_CREDS_PID, &mut creds) < 0 || creds.is_null() {
            return String::new();
        }
        let mut pid: i32 = 0;
        let ok = sd_bus_creds_get_pid(creds, &mut pid) >= 0 && pid > 0;
        sd_bus_creds_unref(creds);
        if ok {
            ibus::scope_from_authenticated_pid(pid)
        } else {
            String::new()
        }
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_destroy_defer(
        _src: *mut sd_event_source,
        userdata: *mut c_void,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let ids = std::mem::take(&mut this.state.borrow_mut().pending_destroy);
        for id in ids {
            this.destroy_context_now(id);
        }
        0
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_create_input_context(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let ptr = userdata as *const Self;
        // Reconstruct a temporary Rc without taking ownership, via increment+clone.
        Rc::increment_strong_count(ptr);
        let this_rc = Rc::from_raw(ptr);

        let mut client_name: *const c_char = ptr::null();
        let r = sd_bus_message_read(m, b"s\0".as_ptr() as *const c_char, &mut client_name);
        if r < 0 { return r; }
        let client_str = if client_name.is_null() {
            ""
        } else {
            CStr::from_ptr(client_name).to_str().unwrap_or("")
        };

        let id = {
            let mut st = this_rc.state.borrow_mut();
            let id = st.next_id;
            st.next_id += 1;
            id
        };
        let path = format!(
            "/org/freedesktop/IBus/InputContext_{}_{}",
            libc_sys::getpid_portable(),
            id
        );
        let sender_ptr = sd_bus_message_get_sender(m);
        let sender = if sender_ptr.is_null() {
            String::new()
        } else {
            CStr::from_ptr(sender_ptr).to_string_lossy().into_owned()
        };
        let (app_id, named_app) = Self::resolve_app_identity(m, client_str, id);
        let auth_scope = Self::resolve_authenticated_scope(m);

        let ctx = IbusContext::new(
            &this_rc,
            id,
            path.clone(),
            sender,
            app_id,
            named_app,
            auth_scope,
        );
        if !ctx.export_on_bus(this_rc.bus) {
            return sd_bus_error_set(
                ret_error,
                SD_BUS_ERROR_FAILED.as_ptr() as *const c_char,
                b"Failed to export IBus InputContext\0".as_ptr() as *const c_char,
            );
        }
        this_rc.state.borrow_mut().contexts.insert(id, ctx);
        let path_c = CString::new(path).unwrap_or_default();
        sd_bus_reply_method_return(m, b"o\0".as_ptr() as *const c_char, path_c.as_ptr())
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_name_owner_changed(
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
            b"sss\0".as_ptr() as *const c_char,
            &mut name,
            &mut old_owner,
            &mut new_owner,
        ) < 0
        {
            return 0;
        }
        if !name.is_null()
            && !old_owner.is_null()
            && *old_owner != 0
            && CStr::from_ptr(name).to_bytes() == CStr::from_ptr(old_owner).to_bytes()
            && (new_owner.is_null() || *new_owner == 0)
        {
            let owner = CStr::from_ptr(old_owner).to_string_lossy().into_owned();
            this.destroy_contexts_for_sender(&owner);
        }
        0
    }
}

impl Drop for IbusPortal {
    fn drop(&mut self) {
        self.stop();
    }
}

