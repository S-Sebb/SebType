//! `sd-bus` message/credential RAII wrappers and IBus D-Bus variant marshaling helpers.

#[cfg(not(has_system_libs))]
use std::ffi::c_void;

#[cfg(has_system_libs)]
use std::ffi::{c_char, c_int, c_void, CStr, CString};
#[cfg(has_system_libs)]
use std::fs;
#[cfg(has_system_libs)]
use std::ptr;

#[cfg(has_system_libs)]
use sebtype_core::Page;

#[cfg(has_system_libs)]
use crate::ffi::systemd::{
    sd_bus, sd_bus_creds, sd_bus_creds_unref, sd_bus_message, sd_bus_message_append,
    sd_bus_message_append_basic, sd_bus_message_at_end, sd_bus_message_close_container,
    sd_bus_message_enter_container, sd_bus_message_exit_container, sd_bus_message_open_container,
    sd_bus_message_peek_type, sd_bus_message_read_basic, sd_bus_message_skip, sd_bus_message_unref,
};
#[cfg(has_system_libs)]
use crate::ibus_portal::ibus;

#[cfg(has_system_libs)]
pub type BusPtr = *mut sd_bus;
#[cfg(not(has_system_libs))]
pub type BusPtr = *mut c_void;

#[cfg(has_system_libs)]
pub(crate) const BUS_NAME: &[u8] = b"org.freedesktop.portal.IBus\0";
#[cfg(has_system_libs)]
pub(crate) const PORTAL_PATH: &[u8] = b"/org/freedesktop/IBus\0";
#[cfg(has_system_libs)]
pub(crate) const PORTAL_INTERFACE: &[u8] = b"org.freedesktop.IBus.Portal\0";
#[cfg(has_system_libs)]
pub(crate) const IC_INTERFACE: &[u8] = b"org.freedesktop.IBus.InputContext\0";
#[cfg(has_system_libs)]
pub(crate) const SERVICE_INTERFACE: &[u8] = b"org.freedesktop.IBus.Service\0";

#[cfg(has_system_libs)]
pub(crate) const KEY_BACKSPACE: u32 = 0xff08;
#[cfg(has_system_libs)]
pub(crate) const KEY_CAPS_LOCK: u32 = 0xffe5;

/// RAII wrapper around an owned `sd_bus_message*` that calls `sd_bus_message_unref` on drop.
#[cfg(has_system_libs)]
pub(crate) struct OwnedBusMessage(*mut sd_bus_message);

#[cfg(has_system_libs)]
impl OwnedBusMessage {
    /// Wraps a newly allocated or referenced `sd_bus_message*`, returning `None` if null.
    ///
    /// # Safety
    /// If non-null, `ptr` must be an owned `sd_bus_message` reference.
    pub(crate) unsafe fn from_raw(ptr: *mut sd_bus_message) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    pub(crate) fn as_ptr(&self) -> *mut sd_bus_message {
        self.0
    }
}

#[cfg(has_system_libs)]
impl Drop for OwnedBusMessage {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned `sd_bus_message*` validated in `from_raw`.
            unsafe {
                sd_bus_message_unref(self.0);
            }
        }
    }
}

/// RAII wrapper around an owned `sd_bus_creds*` that calls `sd_bus_creds_unref` on drop.
#[cfg(has_system_libs)]
pub(crate) struct OwnedBusCreds(*mut sd_bus_creds);

#[cfg(has_system_libs)]
impl OwnedBusCreds {
    /// Wraps an owned `sd_bus_creds*`, returning `None` if null.
    ///
    /// # Safety
    /// If non-null, `ptr` must be an owned `sd_bus_creds` reference.
    pub(crate) unsafe fn from_raw(ptr: *mut sd_bus_creds) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    pub(crate) fn as_ptr(&self) -> *mut sd_bus_creds {
        self.0
    }
}

#[cfg(has_system_libs)]
impl Drop for OwnedBusCreds {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned `sd_bus_creds*` validated in `from_raw`.
            unsafe {
                sd_bus_creds_unref(self.0);
            }
        }
    }
}

#[cfg(has_system_libs)]
pub(crate) unsafe fn append_empty_dict(m: *mut sd_bus_message) -> c_int {
    // SAFETY: Caller passes a valid open writable `sd_bus_message*`.
    unsafe {
        let r =
            sd_bus_message_open_container(m, b'a' as c_char, b"{sv}\0".as_ptr() as *const c_char);
        if r < 0 {
            return r;
        }
        sd_bus_message_close_container(m)
    }
}

#[cfg(has_system_libs)]
pub(crate) unsafe fn append_ibus_attribute_variant(
    m: *mut sd_bus_message,
    attr: &ibus::PreeditAttr,
) -> c_int {
    // SAFETY: Caller passes a valid writable `sd_bus_message*`; all type strings are NUL-terminated.
    unsafe {
        let mut r = sd_bus_message_open_container(
            m,
            b'v' as c_char,
            b"(sa{sv}uuuu)\0".as_ptr() as *const c_char,
        );
        if r < 0 {
            return r;
        }
        r = sd_bus_message_open_container(
            m,
            b'r' as c_char,
            b"sa{sv}uuuu\0".as_ptr() as *const c_char,
        );
        if r < 0 {
            return r;
        }
        r = sd_bus_message_append_basic(
            m,
            b's' as c_char,
            b"IBusAttribute\0".as_ptr() as *const c_void,
        );
        if r < 0 {
            return r;
        }
        r = append_empty_dict(m);
        if r < 0 {
            return r;
        }
        r = sd_bus_message_append(
            m,
            b"uuuu\0".as_ptr() as *const c_char,
            attr.attr_type,
            attr.value,
            attr.start,
            attr.end,
        );
        if r < 0 {
            return r;
        }
        r = sd_bus_message_close_container(m);
        if r < 0 {
            return r;
        }
        sd_bus_message_close_container(m)
    }
}

#[cfg(has_system_libs)]
pub(crate) unsafe fn append_ibus_text_variant(
    m: *mut sd_bus_message,
    text: &str,
    attrs: &[ibus::PreeditAttr],
) -> c_int {
    // SAFETY: Caller passes a valid writable `sd_bus_message*`; all C strings are NUL-terminated.
    unsafe {
        let mut r = sd_bus_message_open_container(
            m,
            b'v' as c_char,
            b"(sa{sv}sv)\0".as_ptr() as *const c_char,
        );
        if r < 0 {
            return r;
        }
        r = sd_bus_message_open_container(
            m,
            b'r' as c_char,
            b"sa{sv}sv\0".as_ptr() as *const c_char,
        );
        if r < 0 {
            return r;
        }
        r = sd_bus_message_append_basic(
            m,
            b's' as c_char,
            b"IBusText\0".as_ptr() as *const c_void,
        );
        if r < 0 {
            return r;
        }
        r = append_empty_dict(m);
        if r < 0 {
            return r;
        }
        let ctext = CString::new(text).unwrap_or_default();
        r = sd_bus_message_append_basic(m, b's' as c_char, ctext.as_ptr() as *const c_void);
        if r < 0 {
            return r;
        }

        r = sd_bus_message_open_container(
            m,
            b'v' as c_char,
            b"(sa{sv}av)\0".as_ptr() as *const c_char,
        );
        if r < 0 {
            return r;
        }
        r = sd_bus_message_open_container(
            m,
            b'r' as c_char,
            b"sa{sv}av\0".as_ptr() as *const c_char,
        );
        if r < 0 {
            return r;
        }
        r = sd_bus_message_append_basic(
            m,
            b's' as c_char,
            b"IBusAttrList\0".as_ptr() as *const c_void,
        );
        if r < 0 {
            return r;
        }
        r = append_empty_dict(m);
        if r < 0 {
            return r;
        }
        r = sd_bus_message_open_container(m, b'a' as c_char, b"v\0".as_ptr() as *const c_char);
        if r < 0 {
            return r;
        }
        for attr in attrs {
            r = append_ibus_attribute_variant(m, attr);
            if r < 0 {
                return r;
            }
        }
        r = sd_bus_message_close_container(m); // av
        if r < 0 {
            return r;
        }
        r = sd_bus_message_close_container(m); // (sa{sv}av)
        if r < 0 {
            return r;
        }
        r = sd_bus_message_close_container(m); // v
        if r < 0 {
            return r;
        }
        r = sd_bus_message_close_container(m); // (sa{sv}sv)
        if r < 0 {
            return r;
        }
        sd_bus_message_close_container(m) // v
    }
}

#[cfg(has_system_libs)]
pub(crate) unsafe fn append_ibus_lookup_table_variant(
    m: *mut sd_bus_message,
    page: &Page,
    page_size: u32,
) -> c_int {
    // SAFETY: Caller passes a valid writable `sd_bus_message*`; all type strings are NUL-terminated.
    unsafe {
        let mut r = sd_bus_message_open_container(
            m,
            b'v' as c_char,
            b"(sa{sv}uubbiavav)\0".as_ptr() as *const c_char,
        );
        if r < 0 {
            return r;
        }
        r = sd_bus_message_open_container(
            m,
            b'r' as c_char,
            b"sa{sv}uubbiavav\0".as_ptr() as *const c_char,
        );
        if r < 0 {
            return r;
        }
        r = sd_bus_message_append_basic(
            m,
            b's' as c_char,
            b"IBusLookupTable\0".as_ptr() as *const c_void,
        );
        if r < 0 {
            return r;
        }
        r = append_empty_dict(m);
        if r < 0 {
            return r;
        }

        let ps = if page_size > 0 {
            page_size
        } else {
            page.items.len().max(1) as u32
        };
        let cursor_pos = if page.cursor >= 0 {
            page.cursor as u32
        } else {
            0u32
        };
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
        if r < 0 {
            return r;
        }

        r = sd_bus_message_open_container(m, b'a' as c_char, b"v\0".as_ptr() as *const c_char);
        if r < 0 {
            return r;
        }
        for item in &page.items {
            let display = if item.comment.is_empty() {
                item.text.clone()
            } else {
                format!("{} {}", item.text, item.comment)
            };
            r = append_ibus_text_variant(m, &display, &[]);
            if r < 0 {
                return r;
            }
        }
        r = sd_bus_message_close_container(m);
        if r < 0 {
            return r;
        }

        r = sd_bus_message_open_container(m, b'a' as c_char, b"v\0".as_ptr() as *const c_char);
        if r < 0 {
            return r;
        }
        for lbl in &page.labels {
            r = append_ibus_text_variant(m, lbl, &[]);
            if r < 0 {
                return r;
            }
        }
        r = sd_bus_message_close_container(m);
        if r < 0 {
            return r;
        }

        r = sd_bus_message_close_container(m); // (sa{sv}uubbiavav)
        if r < 0 {
            return r;
        }
        sd_bus_message_close_container(m) // v
    }
}

#[cfg(has_system_libs)]
pub(crate) unsafe fn read_ibus_text_variant(m: *mut sd_bus_message) -> Option<String> {
    // SAFETY: Caller passes a valid readable `sd_bus_message*`; all pointers returned by
    // `sd_bus_message_peek_type`/`read_basic` are borrowed from `m` for the duration of the call.
    unsafe {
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
            if sd_bus_message_read_basic(
                m,
                b's' as c_char,
                (&mut s as *mut *const c_char) as *mut c_void,
            ) >= 0
                && !s.is_null()
            {
                out = Some(CStr::from_ptr(s).to_string_lossy().into_owned());
            }
        } else if contents.starts_with('(') && contents.ends_with(')') && contents.len() >= 2 {
            let inner = CString::new(&contents[1..contents.len() - 1]).unwrap_or_default();
            if sd_bus_message_enter_container(m, b'r' as c_char, inner.as_ptr()) >= 0 {
                let mut type_name: *const c_char = ptr::null();
                let mut text: *const c_char = ptr::null();
                if sd_bus_message_read_basic(
                    m,
                    b's' as c_char,
                    (&mut type_name as *mut *const c_char) as *mut c_void,
                ) >= 0
                    && sd_bus_message_skip(m, b"a{sv}\0".as_ptr() as *const c_char) >= 0
                    && sd_bus_message_read_basic(
                        m,
                        b's' as c_char,
                        (&mut text as *mut *const c_char) as *mut c_void,
                    ) >= 0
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
}

#[cfg(has_system_libs)]
pub(crate) fn read_proc_comm(pid: i32) -> String {
    if pid <= 0 {
        return String::new();
    }
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .and_then(|s| {
            s.lines()
                .next()
                .map(|l| l.trim_end_matches(['\r', '\n']).to_string())
        })
        .unwrap_or_default()
}
