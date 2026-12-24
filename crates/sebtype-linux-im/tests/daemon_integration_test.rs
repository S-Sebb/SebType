//! Headless D-Bus end-to-end integration test for `sebtype-im`.
//!
//! Run inside an environment with `libsystemd` + `dbus-run-session` (e.g. Fedora container):
//! `cargo test -p sebtype-linux-im --test daemon_integration_test -- --ignored --nocapture`
#![cfg(has_system_libs)]

mod common;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CString};
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;
use std::ptr;
use std::rc::Rc;
use std::time::Duration;

use sebtype_linux_im::ffi::libc_sys;
use sebtype_linux_im::ffi::systemd::{
    sd_bus, sd_bus_add_object_vtable, sd_bus_error, sd_bus_match_signal, sd_bus_message,
    sd_bus_message_append_basic, sd_bus_message_at_end, sd_bus_message_close_container,
    sd_bus_message_enter_container, sd_bus_message_exit_container, sd_bus_message_open_container,
    sd_bus_message_peek_type, sd_bus_message_skip, sd_bus_reply_method_return, sd_bus_request_name,
    sd_bus_slot, sd_bus_slot_unref, sd_bus_vtable, vtable_end, vtable_method, vtable_property,
    vtable_start, SD_BUS_VTABLE_UNPRIVILEGED,
};

// Independent IBus D-Bus wire constants (intentionally defined locally rather than imported from
// the daemon crate so accidental protocol-constant drift cannot silently pass privacy tests).
const IBUS_CAP_PREEDIT_TEXT: u32 = 1 << 0;
const IBUS_CAP_AUXILIARY_TEXT: u32 = 1 << 1;
const IBUS_CAP_LOOKUP_TABLE: u32 = 1 << 2;
const IBUS_CAP_FOCUS: u32 = 1 << 3;
const IBUS_CAP_SURROUNDING_TEXT: u32 = 1 << 5;
const IBUS_PURPOSE_PASSWORD: u32 = 8;
const IBUS_HINT_PRIVATE: u32 = 1 << 11;
const IBUS_RELEASE_MASK: u32 = 1 << 30;

use common::{
    cstr_opt, ctrl_debug_info, ctrl_deploy, ctrl_forget, ctrl_quit, ctrl_reload_config,
    ctrl_reload_japanese, ctrl_save, ctrl_set_language, ctrl_state, ctrl_version, expected_version,
    find_sebtype_im_bin, pump_buses, read_basic_bool, read_basic_i32, read_basic_string,
    read_basic_u32, repo_root, run_under_private_dbus_if_needed, sd_bus_message_get_interface,
    sd_bus_message_get_member, sd_bus_message_get_path, sd_bus_message_read_array,
    setup_test_assets, spawn_daemon, wait_until, BusConn, BusError, ControlState, ScopedTempDir,
};

// --- Mock org.kde.StatusNotifierWatcher on its own dedicated sd-bus connection ---

#[derive(Default)]
struct WatcherState {
    registered_items: Vec<String>,
}

static WATCHER_VTABLE: [sd_bus_vtable; 7] = [
    vtable_start(0),
    vtable_method(
        b"RegisterStatusNotifierItem\0",
        b"s\0",
        b"\0",
        on_watcher_register_item,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"RegisterStatusNotifierHost\0",
        b"s\0",
        b"\0",
        on_watcher_register_host,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_property(
        b"RegisteredStatusNotifierItems\0",
        b"as\0",
        get_watcher_registered_items,
        0,
    ),
    vtable_property(
        b"IsStatusNotifierHostRegistered\0",
        b"b\0",
        get_watcher_host_registered,
        0,
    ),
    vtable_property(
        b"ProtocolVersion\0",
        b"i\0",
        get_watcher_protocol_version,
        0,
    ),
    vtable_end(),
];

unsafe extern "C" fn on_watcher_register_item(
    m: *mut sd_bus_message,
    userdata: *mut c_void,
    _ret_err: *mut sd_bus_error,
) -> c_int {
    if let Ok(service) = read_basic_string(m, b's') {
        let state = &*(userdata as *const RefCell<WatcherState>);
        state.borrow_mut().registered_items.push(service);
    }
    sd_bus_reply_method_return(m, c"".as_ptr())
}

unsafe extern "C" fn on_watcher_register_host(
    m: *mut sd_bus_message,
    _userdata: *mut c_void,
    _ret_err: *mut sd_bus_error,
) -> c_int {
    let _ = read_basic_string(m, b's');
    sd_bus_reply_method_return(m, c"".as_ptr())
}

unsafe extern "C" fn get_watcher_registered_items(
    _bus: *mut sd_bus,
    _path: *const c_char,
    _iface: *const c_char,
    _prop: *const c_char,
    reply: *mut sd_bus_message,
    userdata: *mut c_void,
    _ret_err: *mut sd_bus_error,
) -> c_int {
    let state = &*(userdata as *const RefCell<WatcherState>);
    let items = state.borrow().registered_items.clone();
    let r = sd_bus_message_open_container(reply, b'a' as c_char, c"s".as_ptr());
    if r < 0 {
        return r;
    }
    for item in items {
        if let Ok(cs) = CString::new(item) {
            let r =
                sd_bus_message_append_basic(reply, b's' as c_char, cs.as_ptr() as *const c_void);
            if r < 0 {
                return r;
            }
        }
    }
    sd_bus_message_close_container(reply)
}

unsafe extern "C" fn get_watcher_host_registered(
    _bus: *mut sd_bus,
    _path: *const c_char,
    _iface: *const c_char,
    _prop: *const c_char,
    reply: *mut sd_bus_message,
    _userdata: *mut c_void,
    _ret_err: *mut sd_bus_error,
) -> c_int {
    let v: c_int = 1;
    sd_bus_message_append_basic(reply, b'b' as c_char, (&v as *const c_int) as *const c_void)
}

unsafe extern "C" fn get_watcher_protocol_version(
    _bus: *mut sd_bus,
    _path: *const c_char,
    _iface: *const c_char,
    _prop: *const c_char,
    reply: *mut sd_bus_message,
    _userdata: *mut c_void,
    _ret_err: *mut sd_bus_error,
) -> c_int {
    let v: i32 = 0;
    sd_bus_message_append_basic(reply, b'i' as c_char, (&v as *const i32) as *const c_void)
}

struct MockWatcher {
    conn: BusConn,
    slot: *mut sd_bus_slot,
    state: Rc<RefCell<WatcherState>>,
}

impl MockWatcher {
    fn new() -> Self {
        let conn = BusConn::open_user().expect("open watcher sd-bus connection");
        let state = Rc::new(RefCell::new(WatcherState::default()));
        let mut slot: *mut sd_bus_slot = ptr::null_mut();
        // SAFETY: `conn` is valid, `WATCHER_VTABLE` is static, and `slot` is unreffed before `state` drops.
        let r = unsafe {
            sd_bus_add_object_vtable(
                conn.raw(),
                &mut slot,
                c"/StatusNotifierWatcher".as_ptr(),
                c"org.kde.StatusNotifierWatcher".as_ptr(),
                WATCHER_VTABLE.as_ptr(),
                Rc::as_ptr(&state) as *mut c_void,
            )
        };
        assert!(
            r >= 0 && !slot.is_null(),
            "failed to register StatusNotifierWatcher vtable: {}",
            libc_sys::strerror_string(-r)
        );
        // SAFETY: valid connection and well-known bus name.
        let r = unsafe {
            sd_bus_request_name(conn.raw(), c"org.kde.StatusNotifierWatcher".as_ptr(), 0)
        };
        assert!(
            r > 0,
            "failed to claim org.kde.StatusNotifierWatcher: r={r} ({})",
            libc_sys::strerror_string(-r)
        );
        Self { conn, slot, state }
    }

    fn conn(&self) -> &BusConn {
        &self.conn
    }

    fn registered_items(&self) -> Vec<String> {
        self.state.borrow().registered_items.clone()
    }
}

impl Drop for MockWatcher {
    fn drop(&mut self) {
        if !self.slot.is_null() {
            // SAFETY: unref vtable slot before closing connection or dropping `self.state`.
            unsafe {
                sd_bus_slot_unref(self.slot);
            }
            self.slot = ptr::null_mut();
        }
        self.conn.close();
    }
}

// --- RAII D-Bus signal subscription ---

struct SignalSub<T> {
    slot: *mut sd_bus_slot,
    state: Rc<RefCell<T>>,
}

impl<T> SignalSub<T> {
    fn subscribe(
        bus: &BusConn,
        sender: Option<&str>,
        path: Option<&str>,
        iface: Option<&str>,
        member: Option<&str>,
        callback: unsafe extern "C" fn(
            *mut sd_bus_message,
            *mut c_void,
            *mut sd_bus_error,
        ) -> c_int,
        state: Rc<RefCell<T>>,
    ) -> Self {
        let c_sender = sender.map(|s| CString::new(s).unwrap());
        let c_path = path.map(|s| CString::new(s).unwrap());
        let c_iface = iface.map(|s| CString::new(s).unwrap());
        let c_member = member.map(|s| CString::new(s).unwrap());
        let mut slot: *mut sd_bus_slot = ptr::null_mut();
        // SAFETY: all CStrings outlive the FFI call; `slot` is unreffed before `state` drops.
        let r = unsafe {
            sd_bus_match_signal(
                bus.raw(),
                &mut slot,
                c_sender.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                c_path.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                c_iface.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                c_member.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                Some(callback),
                Rc::as_ptr(&state) as *mut c_void,
            )
        };
        assert!(
            r >= 0 && !slot.is_null(),
            "sd_bus_match_signal failed: {}",
            libc_sys::strerror_string(-r)
        );
        Self { slot, state }
    }

    fn state(&self) -> &Rc<RefCell<T>> {
        &self.state
    }
}

impl<T> Drop for SignalSub<T> {
    fn drop(&mut self) {
        if !self.slot.is_null() {
            // SAFETY: unref signal slot before `self.state` is dropped.
            unsafe {
                sd_bus_slot_unref(self.slot);
            }
            self.slot = ptr::null_mut();
        }
    }
}

// --- Tray signal collector ---

#[derive(Default)]
struct TraySignals {
    events: Vec<(String, String)>,
}

unsafe extern "C" fn on_tray_signal(
    m: *mut sd_bus_message,
    userdata: *mut c_void,
    _ret_err: *mut sd_bus_error,
) -> c_int {
    let iface = cstr_opt(sd_bus_message_get_interface(m));
    let member = cstr_opt(sd_bus_message_get_member(m));
    let st = &*(userdata as *const RefCell<TraySignals>);
    st.borrow_mut().events.push((iface, member));
    0
}

// --- IBus signal collectors ---

#[derive(Debug, Clone)]
struct PreeditSignal {
    text: String,
    #[allow(dead_code)]
    cursor_pos: u32,
    #[allow(dead_code)]
    visible: bool,
}

#[derive(Default)]
struct IbusSignals {
    commits: Vec<String>,
    preedits: Vec<PreeditSignal>,
    lookups: Vec<Vec<String>>,
    require_surrounding: usize,
}

unsafe fn parse_ibus_text_variant(m: *mut sd_bus_message) -> Result<String, String> {
    if sd_bus_message_enter_container(m, b'v' as c_char, c"(sa{sv}sv)".as_ptr()) <= 0 {
        return Err("enter IBusText variant failed".to_string());
    }
    if sd_bus_message_enter_container(m, b'r' as c_char, c"sa{sv}sv".as_ptr()) <= 0 {
        return Err("enter IBusText struct failed".to_string());
    }
    let _kind = read_basic_string(m, b's')?;
    if sd_bus_message_skip(m, c"a{sv}".as_ptr()) < 0 {
        return Err("skip IBusText attachments failed".to_string());
    }
    let text = read_basic_string(m, b's')?;
    if sd_bus_message_skip(m, c"v".as_ptr()) < 0 {
        return Err("skip IBusText attrs failed".to_string());
    }
    sd_bus_message_exit_container(m); // r
    sd_bus_message_exit_container(m); // v
    Ok(text)
}

unsafe fn parse_ibus_lookup_table_variant(m: *mut sd_bus_message) -> Result<Vec<String>, String> {
    if sd_bus_message_enter_container(m, b'v' as c_char, c"(sa{sv}uubbiavav)".as_ptr()) <= 0 {
        return Err("enter IBusLookupTable variant failed".to_string());
    }
    if sd_bus_message_enter_container(m, b'r' as c_char, c"sa{sv}uubbiavav".as_ptr()) <= 0 {
        return Err("enter IBusLookupTable struct failed".to_string());
    }
    let _kind = read_basic_string(m, b's')?;
    if sd_bus_message_skip(m, c"a{sv}uubbi".as_ptr()) < 0 {
        return Err("skip IBusLookupTable header failed".to_string());
    }
    if sd_bus_message_enter_container(m, b'a' as c_char, c"v".as_ptr()) <= 0 {
        return Err("enter IBusLookupTable candidates failed".to_string());
    }
    let mut cands = Vec::new();
    while sd_bus_message_at_end(m, 0) == 0 {
        cands.push(parse_ibus_text_variant(m)?);
    }
    sd_bus_message_exit_container(m); // candidates av
    let _ = sd_bus_message_skip(m, c"av".as_ptr()); // labels av
    sd_bus_message_exit_container(m); // r
    sd_bus_message_exit_container(m); // v
    Ok(cands)
}

unsafe extern "C" fn on_ibus_signal(
    m: *mut sd_bus_message,
    userdata: *mut c_void,
    _ret_err: *mut sd_bus_error,
) -> c_int {
    let member = cstr_opt(sd_bus_message_get_member(m));
    let st = &*(userdata as *const RefCell<IbusSignals>);
    match member.as_str() {
        "CommitText" => {
            if let Ok(text) = parse_ibus_text_variant(m) {
                st.borrow_mut().commits.push(text);
            }
        }
        "UpdatePreeditText" | "UpdatePreeditTextWithMode" => {
            if let Ok(text) = parse_ibus_text_variant(m) {
                let cursor_pos = read_basic_u32(m).unwrap_or(0);
                let visible = read_basic_bool(m).unwrap_or(false);
                st.borrow_mut().preedits.push(PreeditSignal {
                    text,
                    cursor_pos,
                    visible,
                });
            }
        }
        "UpdateLookupTable" => {
            if let Ok(cands) = parse_ibus_lookup_table_variant(m) {
                st.borrow_mut().lookups.push(cands);
            }
        }
        "RequireSurroundingText" => {
            st.borrow_mut().require_surrounding += 1;
        }
        _ => {}
    }
    0
}

#[derive(Default)]
struct LeakedSignals {
    events: Vec<(String, String)>,
}

unsafe extern "C" fn on_leaked_signal(
    m: *mut sd_bus_message,
    userdata: *mut c_void,
    _ret_err: *mut sd_bus_error,
) -> c_int {
    let path = cstr_opt(sd_bus_message_get_path(m));
    let member = cstr_opt(sd_bus_message_get_member(m));
    let st = &*(userdata as *const RefCell<LeakedSignals>);
    st.borrow_mut().events.push((path, member));
    0
}

// --- SNI + DBusMenu D-Bus helpers ---

fn sni_get_prop_raw(bus: &BusConn, tray_bus: &str, prop: &str) -> common::BusMessage {
    let req = bus
        .new_method_call(
            tray_bus,
            "/StatusNotifierItem",
            "org.freedesktop.DBus.Properties",
            "Get",
        )
        .expect("new Properties.Get");
    req.append_str("org.kde.StatusNotifierItem").unwrap();
    req.append_str(prop).unwrap();
    bus.call(&req)
        .unwrap_or_else(|e| panic!("SNI Properties.Get({prop}) failed: {e}"))
}

fn sni_prop_string(bus: &BusConn, tray_bus: &str, prop: &str) -> String {
    let reply = sni_get_prop_raw(bus, tray_bus, prop);
    // SAFETY: `reply` is a valid D-Bus message returning `v` containing `s`.
    unsafe {
        assert!(
            sd_bus_message_enter_container(reply.raw(), b'v' as c_char, c"s".as_ptr(),) > 0,
            "expected string variant for SNI.{prop}"
        );
        let val = read_basic_string(reply.raw(), b's').expect("read string");
        sd_bus_message_exit_container(reply.raw());
        val
    }
}

fn sni_prop_object_path(bus: &BusConn, tray_bus: &str, prop: &str) -> String {
    let reply = sni_get_prop_raw(bus, tray_bus, prop);
    // SAFETY: `reply` returns `v` containing `o`.
    unsafe {
        assert!(
            sd_bus_message_enter_container(reply.raw(), b'v' as c_char, c"o".as_ptr(),) > 0,
            "expected object-path variant for SNI.{prop}"
        );
        let val = read_basic_string(reply.raw(), b'o').expect("read object path");
        sd_bus_message_exit_container(reply.raw());
        val
    }
}

fn sni_prop_pixmaps(bus: &BusConn, tray_bus: &str) -> Vec<(i32, i32, Vec<u8>)> {
    let reply = sni_get_prop_raw(bus, tray_bus, "IconPixmap");
    let mut out = Vec::new();
    // SAFETY: `IconPixmap` returns `v` containing `a(iiay)`.
    unsafe {
        let m = reply.raw();
        assert!(sd_bus_message_enter_container(m, b'v' as c_char, c"a(iiay)".as_ptr(),) > 0);
        assert!(sd_bus_message_enter_container(m, b'a' as c_char, c"(iiay)".as_ptr(),) > 0);
        while sd_bus_message_at_end(m, 0) == 0 {
            assert!(sd_bus_message_enter_container(m, b'r' as c_char, c"iiay".as_ptr(),) > 0);
            let w = read_basic_i32(m).expect("pixmap width");
            let h = read_basic_i32(m).expect("pixmap height");
            let mut ptr_bytes: *const c_void = ptr::null();
            let mut len: usize = 0;
            let r = sd_bus_message_read_array(m, b'y' as c_char, &mut ptr_bytes, &mut len);
            assert!(r >= 0, "sd_bus_message_read_array failed: r={r}");
            let data = if len == 0 || ptr_bytes.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(ptr_bytes as *const u8, len).to_vec()
            };
            sd_bus_message_exit_container(m); // r
            out.push((w, h, data));
        }
        sd_bus_message_exit_container(m); // a
        sd_bus_message_exit_container(m); // v
    }
    out
}

fn sni_prop_tooltip(bus: &BusConn, tray_bus: &str) -> (String, String, String) {
    let reply = sni_get_prop_raw(bus, tray_bus, "ToolTip");
    // SAFETY: `ToolTip` returns `v` containing `(sa(iiay)ss)`.
    unsafe {
        let m = reply.raw();
        assert!(sd_bus_message_enter_container(m, b'v' as c_char, c"(sa(iiay)ss)".as_ptr(),) > 0);
        assert!(sd_bus_message_enter_container(m, b'r' as c_char, c"sa(iiay)ss".as_ptr(),) > 0);
        let icon = read_basic_string(m, b's').expect("tooltip icon");
        assert!(sd_bus_message_skip(m, c"a(iiay)".as_ptr()) >= 0);
        let title = read_basic_string(m, b's').expect("tooltip title");
        let desc = read_basic_string(m, b's').expect("tooltip desc");
        sd_bus_message_exit_container(m);
        sd_bus_message_exit_container(m);
        (icon, title, desc)
    }
}

unsafe fn read_sv_string_dict(m: *mut sd_bus_message) -> HashMap<String, String> {
    let mut map = HashMap::new();
    assert!(sd_bus_message_enter_container(m, b'a' as c_char, c"{sv}".as_ptr()) > 0);
    while sd_bus_message_at_end(m, 0) == 0 {
        assert!(sd_bus_message_enter_container(m, b'e' as c_char, c"sv".as_ptr()) > 0);
        let key = read_basic_string(m, b's').expect("dict key");
        let mut ty: c_char = 0;
        let mut contents: *const c_char = ptr::null();
        let pr = sd_bus_message_peek_type(m, &mut ty, &mut contents);
        assert!(pr >= 0);
        let c_sig = cstr_opt(contents);
        if c_sig == "s" {
            assert!(sd_bus_message_enter_container(m, b'v' as c_char, c"s".as_ptr()) > 0);
            let val = read_basic_string(m, b's').expect("dict string val");
            sd_bus_message_exit_container(m);
            map.insert(key, val);
        } else {
            assert!(sd_bus_message_skip(m, c"v".as_ptr()) >= 0);
        }
        sd_bus_message_exit_container(m); // dict entry
    }
    sd_bus_message_exit_container(m); // array
    map
}

type MenuLayout = (
    u32,
    i32,
    HashMap<String, String>,
    Vec<(i32, HashMap<String, String>)>,
);

fn menu_get_layout(bus: &BusConn, tray_bus: &str) -> MenuLayout {
    let req = bus
        .new_method_call(tray_bus, "/MenuBar", "com.canonical.dbusmenu", "GetLayout")
        .unwrap();
    req.append_i32(0).unwrap();
    req.append_i32(-1).unwrap();
    // SAFETY: appending empty `as` array of property names.
    unsafe {
        assert!(sd_bus_message_open_container(req.raw(), b'a' as c_char, c"s".as_ptr(),) >= 0);
        assert!(sd_bus_message_close_container(req.raw()) >= 0);
    }
    let reply = bus.call(&req).expect("DBusMenu.GetLayout");
    // SAFETY: `GetLayout` returns `u(ia{sv}av)`.
    unsafe {
        let m = reply.raw();
        let rev = read_basic_u32(m).expect("layout rev");
        assert!(sd_bus_message_enter_container(m, b'r' as c_char, c"ia{sv}av".as_ptr(),) > 0);
        let root_id = read_basic_i32(m).expect("root id");
        let root_props = read_sv_string_dict(m);
        assert!(sd_bus_message_enter_container(m, b'a' as c_char, c"v".as_ptr()) > 0);
        let mut children = Vec::new();
        while sd_bus_message_at_end(m, 0) == 0 {
            assert!(sd_bus_message_enter_container(m, b'v' as c_char, c"(ia{sv}av)".as_ptr(),) > 0);
            assert!(sd_bus_message_enter_container(m, b'r' as c_char, c"ia{sv}av".as_ptr(),) > 0);
            let cid = read_basic_i32(m).expect("child id");
            let cprops = read_sv_string_dict(m);
            assert!(sd_bus_message_skip(m, c"av".as_ptr()) >= 0);
            sd_bus_message_exit_container(m); // r
            sd_bus_message_exit_container(m); // v
            children.push((cid, cprops));
        }
        sd_bus_message_exit_container(m); // av
        sd_bus_message_exit_container(m); // root r
        (rev, root_id, root_props, children)
    }
}

fn menu_get_group_properties(
    bus: &BusConn,
    tray_bus: &str,
    ids: &[i32],
    prop_names: &[&str],
) -> Vec<(i32, HashMap<String, String>)> {
    let req = bus
        .new_method_call(
            tray_bus,
            "/MenuBar",
            "com.canonical.dbusmenu",
            "GetGroupProperties",
        )
        .unwrap();
    // SAFETY: appending `aias`.
    unsafe {
        let m = req.raw();
        assert!(sd_bus_message_open_container(m, b'a' as c_char, c"i".as_ptr()) >= 0);
        for &id in ids {
            req.append_i32(id).unwrap();
        }
        assert!(sd_bus_message_close_container(m) >= 0);

        assert!(sd_bus_message_open_container(m, b'a' as c_char, c"s".as_ptr()) >= 0);
        for name in prop_names {
            req.append_str(name).unwrap();
        }
        assert!(sd_bus_message_close_container(m) >= 0);
    }
    let reply = bus.call(&req).expect("DBusMenu.GetGroupProperties");
    let mut out = Vec::new();
    // SAFETY: `GetGroupProperties` returns `a(ia{sv})`.
    unsafe {
        let m = reply.raw();
        assert!(sd_bus_message_enter_container(m, b'a' as c_char, c"(ia{sv})".as_ptr(),) > 0);
        while sd_bus_message_at_end(m, 0) == 0 {
            assert!(sd_bus_message_enter_container(m, b'r' as c_char, c"ia{sv}".as_ptr(),) > 0);
            let id = read_basic_i32(m).expect("group item id");
            let props = read_sv_string_dict(m);
            sd_bus_message_exit_container(m);
            out.push((id, props));
        }
        sd_bus_message_exit_container(m);
    }
    out
}

fn menu_get_property_string(bus: &BusConn, tray_bus: &str, id: i32, prop: &str) -> String {
    let req = bus
        .new_method_call(
            tray_bus,
            "/MenuBar",
            "com.canonical.dbusmenu",
            "GetProperty",
        )
        .unwrap();
    req.append_i32(id).unwrap();
    req.append_str(prop).unwrap();
    let reply = bus.call(&req).expect("DBusMenu.GetProperty");
    // SAFETY: `GetProperty` returns `v` containing `s`.
    unsafe {
        assert!(sd_bus_message_enter_container(reply.raw(), b'v' as c_char, c"s".as_ptr(),) > 0);
        let val = read_basic_string(reply.raw(), b's').expect("menu property string");
        sd_bus_message_exit_container(reply.raw());
        val
    }
}

fn menu_send_event_clicked(bus: &BusConn, tray_bus: &str, id: i32) {
    let req = bus
        .new_method_call(tray_bus, "/MenuBar", "com.canonical.dbusmenu", "Event")
        .unwrap();
    req.append_i32(id).unwrap();
    req.append_str("clicked").unwrap();
    // SAFETY: appending `v` containing `s` `""`, followed by `u` timestamp 0.
    unsafe {
        assert!(sd_bus_message_open_container(req.raw(), b'v' as c_char, c"s".as_ptr(),) >= 0);
        req.append_str("").unwrap();
        assert!(sd_bus_message_close_container(req.raw()) >= 0);
    }
    req.append_u32(0).unwrap();
    bus.call(&req).expect("DBusMenu.Event(clicked)");
}

// --- IBus Portal D-Bus helpers ---

const IBUS_DEST: &str = "org.freedesktop.portal.IBus";
const IBUS_PORTAL_PATH: &str = "/org/freedesktop/IBus";
const IBUS_PORTAL_IFACE: &str = "org.freedesktop.IBus.Portal";
const IBUS_IC_IFACE: &str = "org.freedesktop.IBus.InputContext";
const IBUS_SVC_IFACE: &str = "org.freedesktop.IBus.Service";

fn ibus_create_ic(conn: &BusConn, name: &str) -> String {
    let req = conn
        .new_method_call(
            IBUS_DEST,
            IBUS_PORTAL_PATH,
            IBUS_PORTAL_IFACE,
            "CreateInputContext",
        )
        .unwrap();
    req.append_str(name).unwrap();
    let reply = conn.call(&req).expect("CreateInputContext");
    reply.read_object_path().expect("parse IC object path")
}

fn ibus_set_capabilities(conn: &BusConn, ic_path: &str, caps: u32) {
    let req = conn
        .new_method_call(IBUS_DEST, ic_path, IBUS_IC_IFACE, "SetCapabilities")
        .unwrap();
    req.append_u32(caps).unwrap();
    conn.call(&req).expect("SetCapabilities");
}

fn ibus_set_content_type(conn: &BusConn, ic_path: &str, purpose: u32, hints: u32) {
    let req = conn
        .new_method_call(IBUS_DEST, ic_path, IBUS_IC_IFACE, "SetContentType")
        .unwrap();
    req.append_u32(purpose).unwrap();
    req.append_u32(hints).unwrap();
    conn.call(&req).expect("SetContentType");
}

fn ibus_process_key_event(
    conn: &BusConn,
    ic_path: &str,
    keyval: u32,
    keycode: u32,
    state: u32,
) -> bool {
    let req = conn
        .new_method_call(IBUS_DEST, ic_path, IBUS_IC_IFACE, "ProcessKeyEvent")
        .unwrap();
    req.append_u32(keyval).unwrap();
    req.append_u32(keycode).unwrap();
    req.append_u32(state).unwrap();
    let reply = conn.call(&req).expect("ProcessKeyEvent");
    reply.read_bool().expect("parse ProcessKeyEvent reply")
}

fn assert_access_denied<T>(res: Result<T, BusError>, desc: &str) {
    match res {
        Ok(_) => panic!("{desc}: expected AccessDenied error, call succeeded"),
        Err(e) => {
            assert!(
                e.name.contains("AccessDenied") || e.message.contains("AccessDenied"),
                "{desc}: expected AccessDenied, got {e}"
            );
        }
    }
}

fn read_optional_utf8(path: &Path) -> Option<String> {
    match fs::read_to_string(path) {
        Ok(s) => Some(s),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => panic!("failed to read {}: {e}", path.display()),
    }
}

#[test]
#[ignore = "requires live dbus-run-session and built sebtype-im binary"]
fn daemon_integration_end_to_end() {
    if run_under_private_dbus_if_needed("daemon_integration_end_to_end") {
        return;
    }

    let daemon_bin = find_sebtype_im_bin();
    let root = repo_root();
    let version = expected_version(&root);

    let tmp = ScopedTempDir::new("im-test");
    let (cfg_dir, data_dir, share_dir) = setup_test_assets(tmp.path(), &root, false);

    // Verify --version CLI flag before launching daemon.
    let ver_out = Command::new(&daemon_bin)
        .arg("--version")
        .output()
        .expect("run sebtype-im --version");
    assert!(ver_out.status.success(), "sebtype-im --version failed");
    let ver_str = String::from_utf8_lossy(&ver_out.stdout).trim().to_string();
    assert_eq!(
        ver_str,
        format!("sebtype-im {version}"),
        "unexpected --version: {ver_str:?}"
    );
    println!("PASS cli --version");

    let bus = BusConn::open_user().expect("open main session bus");
    let mut watcher = Some(MockWatcher::new());

    let mut daemon = spawn_daemon(&daemon_bin, &cfg_dir, &data_dir, &share_dir, true, &[], &[]);

    // Wait for dev.sebb.SebType and org.freedesktop.portal.IBus to appear on session bus.
    wait_until(
        &[&bus, watcher.as_ref().unwrap().conn()],
        Duration::from_secs(5),
        "dev.sebb.SebType",
        || bus.name_has_owner("dev.sebb.SebType"),
    );
    wait_until(
        &[&bus, watcher.as_ref().unwrap().conn()],
        Duration::from_secs(5),
        "org.freedesktop.portal.IBus",
        || bus.name_has_owner("org.freedesktop.portal.IBus"),
    );

    // --- 1. Control1 basic checks ---
    assert_eq!(ctrl_version(&bus), version);
    assert_eq!(
        ctrl_state(&bus),
        ControlState {
            lang: "en".into(),
            latin: false,
            alt: false,
            icon: "sebtype-en".into(),
        }
    );
    ctrl_set_language(&bus, "zh");
    assert_eq!(
        ctrl_state(&bus),
        ControlState {
            lang: "zh".into(),
            latin: false,
            alt: false,
            icon: "sebtype-zh".into(),
        }
    );
    ctrl_set_language(&bus, "ja");
    assert_eq!(
        ctrl_state(&bus),
        ControlState {
            lang: "ja".into(),
            latin: false,
            alt: false,
            icon: "sebtype-hira".into(),
        }
    );
    ctrl_set_language(&bus, "en");
    assert_eq!(
        ctrl_state(&bus),
        ControlState {
            lang: "en".into(),
            latin: false,
            alt: false,
            icon: "sebtype-en".into(),
        }
    );

    let bad_forget = ctrl_forget(&bus, "en");
    assert!(
        bad_forget.contains("no language to forget"),
        "unexpected Forget('en'): {bad_forget:?}"
    );
    ctrl_save(&bus);
    ctrl_deploy(&bus, false);
    ctrl_reload_japanese(&bus, false);
    let dbg = ctrl_debug_info(&bus);
    assert!(
        dbg.contains(&format!("version={version}")) && dbg.contains("ibus_portal=active"),
        "unexpected DebugInfo: {dbg}"
    );
    println!("PASS Control1 basic methods");

    // --- 2. TrayService: registration, pixmaps, signals, Activate, Scroll, DBusMenu, reconnect ---
    wait_until(
        &[&bus, watcher.as_ref().unwrap().conn()],
        Duration::from_secs(5),
        "SNI registration",
        || !watcher.as_ref().unwrap().registered_items().is_empty(),
    );
    let tray_bus_name = watcher
        .as_ref()
        .unwrap()
        .registered_items()
        .last()
        .unwrap()
        .clone();
    assert!(
        tray_bus_name.starts_with(':'),
        "expected unique bus name, got {tray_bus_name}"
    );

    assert_eq!(
        sni_prop_string(&bus, &tray_bus_name, "Category"),
        "SystemServices"
    );
    assert_eq!(sni_prop_string(&bus, &tray_bus_name, "Id"), "SebType");
    assert_eq!(sni_prop_string(&bus, &tray_bus_name, "Status"), "Active");
    assert_eq!(sni_prop_string(&bus, &tray_bus_name, "IconName"), "");
    assert_eq!(
        sni_prop_object_path(&bus, &tray_bus_name, "Menu"),
        "/MenuBar"
    );

    let pixmaps = sni_prop_pixmaps(&bus, &tray_bus_name);
    assert!(
        pixmaps.len() >= 6,
        "expected multi-DPI pixmaps, got {}",
        pixmaps.len()
    );
    for (w, h, data) in &pixmaps {
        assert!(
            *w > 0 && *w == *h && data.len() == (*w as usize) * (*h as usize) * 4,
            "invalid pixmap {w}x{} len={}",
            h,
            data.len()
        );
    }

    let (tt_icon, tt_title, _tt_desc) = sni_prop_tooltip(&bus, &tray_bus_name);
    assert_eq!(tt_icon, "sebtype-en");
    assert_eq!(tt_title, "English");

    let tray_sub = SignalSub::subscribe(
        &bus,
        Some(&tray_bus_name),
        None,
        None,
        None,
        on_tray_signal,
        Rc::new(RefCell::new(TraySignals::default())),
    );

    // Activate toggles language (en -> lastOther which is ja from SetLanguage test above).
    {
        let req = bus
            .new_method_call(
                &tray_bus_name,
                "/StatusNotifierItem",
                "org.kde.StatusNotifierItem",
                "Activate",
            )
            .unwrap();
        req.append_i32(0).unwrap();
        req.append_i32(0).unwrap();
        bus.call(&req).expect("SNI.Activate");
    }
    wait_until(
        &[&bus, watcher.as_ref().unwrap().conn()],
        Duration::from_secs(5),
        "NewIcon & NewToolTip signals",
        || {
            let evs = &tray_sub.state().borrow().events;
            evs.iter().any(|(_, m)| m == "NewIcon") && evs.iter().any(|(_, m)| m == "NewToolTip")
        },
    );
    assert_eq!(ctrl_state(&bus).lang, "ja");

    // Scroll vertical cycles language (ja -> en).
    {
        let req = bus
            .new_method_call(
                &tray_bus_name,
                "/StatusNotifierItem",
                "org.kde.StatusNotifierItem",
                "Scroll",
            )
            .unwrap();
        req.append_i32(120).unwrap();
        req.append_str("vertical").unwrap();
        bus.call(&req).expect("SNI.Scroll");
    }
    assert_eq!(ctrl_state(&bus).lang, "en");

    // DBusMenu GetLayout + GetGroupProperties + GetProperty + Event("clicked") (30 ms delay).
    let (rev, root_id, root_props, children) = menu_get_layout(&bus, &tray_bus_name);
    assert!(rev >= 1, "expected menu revision >= 1, got {rev}");
    assert_eq!(root_id, 0);
    assert_eq!(
        root_props.get("children-display").map(String::as_str),
        Some("submenu")
    );
    let mut labels = HashMap::new();
    for (cid, cprops) in &children {
        if let Some(lbl) = cprops.get("label") {
            labels.insert(lbl.clone(), *cid);
        }
    }
    for expected_label in ["English", "中文 (拼音)", "日本語", "Restart", "Exit"] {
        assert!(
            labels.contains_key(expected_label),
            "missing DBusMenu label {expected_label:?} in {labels:?}"
        );
    }

    let zh_id = labels["中文 (拼音)"];
    let group_props = menu_get_group_properties(&bus, &tray_bus_name, &[zh_id], &["label"]);
    assert_eq!(group_props.len(), 1);
    assert_eq!(group_props[0].0, zh_id);
    assert_eq!(
        group_props[0].1.get("label").map(String::as_str),
        Some("中文 (拼音)")
    );

    assert_eq!(
        menu_get_property_string(&bus, &tray_bus_name, zh_id, "label"),
        "中文 (拼音)"
    );

    // Click "中文" via Event -> should switch after 30 ms click delay.
    menu_send_event_clicked(&bus, &tray_bus_name, zh_id);
    wait_until(
        &[&bus, watcher.as_ref().unwrap().conn()],
        Duration::from_secs(2),
        "DBusMenu click switch to zh",
        || ctrl_state(&bus).lang == "zh",
    );
    drop(tray_sub);

    // Watcher restart -> tray must automatically re-register on a new private connection.
    drop(watcher.take());
    pump_buses(&[&bus], Duration::from_millis(100));
    watcher = Some(MockWatcher::new());
    wait_until(
        &[&bus, watcher.as_ref().unwrap().conn()],
        Duration::from_secs(5),
        "SNI re-registration after watcher restart",
        || !watcher.as_ref().unwrap().registered_items().is_empty(),
    );
    let new_tray_bus = watcher
        .as_ref()
        .unwrap()
        .registered_items()
        .last()
        .unwrap()
        .clone();
    assert_ne!(
        new_tray_bus, tray_bus_name,
        "expected fresh private tray bus name after watcher restart"
    );
    println!("PASS StatusNotifierItem + DBusMenu + watcher reconnect");

    // --- 3. IBus Portal: Pinyin, Wubi hot-swap, Japanese, password bypass, incognito, disconnect cleanup ---
    let ic_path = ibus_create_ic(&bus, "test-browser");
    let ibus_sub = SignalSub::subscribe(
        &bus,
        Some(IBUS_DEST),
        Some(&ic_path),
        Some(IBUS_IC_IFACE),
        None,
        on_ibus_signal,
        Rc::new(RefCell::new(IbusSignals::default())),
    );

    // Second D-Bus connection acting as an unrelated/sandboxed client to verify unicast signals + ownership ACLs.
    let mut eavesdrop_conn = BusConn::open_user().expect("open eavesdropper bus");
    let leak_sub = SignalSub::subscribe(
        &eavesdrop_conn,
        Some(IBUS_DEST),
        Some(&ic_path),
        Some(IBUS_IC_IFACE),
        None,
        on_leaked_signal,
        Rc::new(RefCell::new(LeakedSignals::default())),
    );

    // Verify RequireSurroundingText emits on focused non-password context with SurroundingText capability.
    ibus_set_capabilities(
        &bus,
        &ic_path,
        IBUS_CAP_PREEDIT_TEXT
            | IBUS_CAP_AUXILIARY_TEXT
            | IBUS_CAP_LOOKUP_TABLE
            | IBUS_CAP_FOCUS
            | IBUS_CAP_SURROUNDING_TEXT,
    );
    bus.call_no_args(IBUS_DEST, &ic_path, IBUS_IC_IFACE, "FocusIn")
        .expect("FocusIn");
    wait_until(
        &[&bus, &eavesdrop_conn],
        Duration::from_secs(2),
        "RequireSurroundingText on FocusIn",
        || ibus_sub.state().borrow().require_surrounding == 1,
    );

    // Verify RequireSurroundingText is NOT emitted on password fields, and IS emitted once leaving password mode.
    bus.call_no_args(IBUS_DEST, &ic_path, IBUS_IC_IFACE, "FocusOut")
        .expect("FocusOut");
    ibus_sub.state().borrow_mut().require_surrounding = 0;
    ibus_set_content_type(&bus, &ic_path, IBUS_PURPOSE_PASSWORD, 0);
    bus.call_no_args(IBUS_DEST, &ic_path, IBUS_IC_IFACE, "FocusIn")
        .expect("FocusIn (password)");
    pump_buses(&[&bus, &eavesdrop_conn], Duration::from_millis(100));
    assert_eq!(
        ibus_sub.state().borrow().require_surrounding,
        0,
        "RequireSurroundingText must not fire on password field"
    );
    ibus_set_content_type(&bus, &ic_path, 0, 0);
    wait_until(
        &[&bus, &eavesdrop_conn],
        Duration::from_secs(2),
        "RequireSurroundingText after leaving password",
        || ibus_sub.state().borrow().require_surrounding == 1,
    );
    println!("PASS IBus RequireSurroundingText (normal vs password)");

    let send_keys = |buses: &[&BusConn], keys: &[u32]| {
        for &kv in keys {
            let _ = ibus_process_key_event(&bus, &ic_path, kv, 0, 0);
            let _ = ibus_process_key_event(&bus, &ic_path, kv, 0, IBUS_RELEASE_MASK);
            pump_buses(buses, Duration::from_millis(20));
        }
    };

    // Chinese Pinyin: "nihao " -> "你好"
    ctrl_set_language(&bus, "zh");
    {
        let mut s = ibus_sub.state().borrow_mut();
        s.commits.clear();
        s.preedits.clear();
        s.lookups.clear();
    }
    leak_sub.state().borrow_mut().events.clear();
    let nihao_keys: Vec<u32> = "nihao ".bytes().map(|b| b as u32).collect();
    send_keys(&[&bus, &eavesdrop_conn], &nihao_keys);
    wait_until(
        &[&bus, &eavesdrop_conn],
        Duration::from_secs(5),
        "Pinyin commit 你好",
        || ibus_sub.state().borrow().commits.concat().contains("你好"),
    );
    {
        let s = ibus_sub.state().borrow();
        assert!(
            s.preedits.iter().any(|p| p.text.contains("ni")),
            "expected preedit signals, got {:?}",
            s.preedits
        );
        assert!(
            s.lookups.iter().any(|cands| !cands.is_empty()),
            "expected lookup table signals, got {:?}",
            s.lookups
        );
    }
    pump_buses(&[&bus, &eavesdrop_conn], Duration::from_millis(100));
    assert!(
        leak_sub.state().borrow().events.is_empty(),
        "other D-Bus connection received leaked IBus signals: {:?}",
        leak_sub.state().borrow().events
    );

    // Verify ownership ACLs: foreign connection is denied Reset, Destroy, Properties.Set/Get on victim's IC.
    assert_access_denied(
        eavesdrop_conn.call_no_args(IBUS_DEST, &ic_path, IBUS_IC_IFACE, "Reset"),
        "foreign Reset",
    );
    assert_access_denied(
        eavesdrop_conn.call_no_args(IBUS_DEST, &ic_path, IBUS_SVC_IFACE, "Destroy"),
        "foreign Destroy",
    );
    {
        let req = eavesdrop_conn
            .new_method_call(
                IBUS_DEST,
                &ic_path,
                "org.freedesktop.DBus.Properties",
                "Set",
            )
            .unwrap();
        req.append_str(IBUS_IC_IFACE).unwrap();
        req.append_str("ContentType").unwrap();
        // SAFETY: appending `v` containing `(uu)` = (8, 0).
        unsafe {
            let m = req.raw();
            assert!(sd_bus_message_open_container(m, b'v' as c_char, c"(uu)".as_ptr()) >= 0);
            assert!(sd_bus_message_open_container(m, b'r' as c_char, c"uu".as_ptr()) >= 0);
            req.append_u32(IBUS_PURPOSE_PASSWORD).unwrap();
            req.append_u32(0).unwrap();
            assert!(sd_bus_message_close_container(m) >= 0);
            assert!(sd_bus_message_close_container(m) >= 0);
        }
        assert_access_denied(eavesdrop_conn.call(&req), "foreign Properties.Set");
    }
    {
        let req = eavesdrop_conn
            .new_method_call(
                IBUS_DEST,
                &ic_path,
                "org.freedesktop.DBus.Properties",
                "Get",
            )
            .unwrap();
        req.append_str(IBUS_IC_IFACE).unwrap();
        req.append_str("ContentType").unwrap();
        assert_access_denied(eavesdrop_conn.call(&req), "foreign Properties.Get");
    }
    drop(leak_sub);
    eavesdrop_conn.close();
    println!("PASS IBus Pinyin typing + unicast signal isolation + ownership ACLs");

    // Simultaneous Pinyin (zh) + Wubi 86 (wb) via sebtype.conf + ReloadConfig (#918):
    let conf_path = cfg_dir.join("sebtype.conf");
    fs::write(&conf_path, "[Languages]\nOrder=en,zh,wb,ja\n").expect("write simultaneous conf");
    ctrl_reload_config(&bus);
    ctrl_set_language(&bus, "wb");
    assert_eq!(
        ctrl_state(&bus),
        ControlState {
            lang: "wb".into(),
            latin: false,
            alt: false,
            icon: "sebtype-wb".into(),
        }
    );
    ibus_sub.state().borrow_mut().commits.clear();
    send_keys(&[&bus], &[b'g' as u32, 0x20]);
    wait_until(&[&bus], Duration::from_secs(5), "Wubi commit 一", || {
        ibus_sub.state().borrow().commits.concat().contains("一")
    });
    // Switch straight back to Pinyin without restarting or reloading config.
    ctrl_set_language(&bus, "zh");
    assert_eq!(
        ctrl_state(&bus),
        ControlState {
            lang: "zh".into(),
            latin: false,
            alt: false,
            icon: "sebtype-py".into(),
        }
    );
    ibus_sub.state().borrow_mut().commits.clear();
    send_keys(&[&bus], &nihao_keys);
    wait_until(
        &[&bus],
        Duration::from_secs(5),
        "Pinyin commit 你好 after Wubi",
        || ibus_sub.state().borrow().commits.concat().contains("你好"),
    );
    assert_eq!(ctrl_forget(&bus, "wb"), "");

    // Legacy [Chinese] Scheme=wubi86 read-side migration maps zh -> wb automatically (Wubi-only uses 中 / sebtype-zh).
    fs::write(
        &conf_path,
        "[Languages]\nOrder=en,zh,ja\n[Chinese]\nScheme=wubi86\n",
    )
    .expect("write legacy wubi86 conf");
    ctrl_reload_config(&bus);
    let (_, _, _, migrated_children) = menu_get_layout(&bus, &new_tray_bus);
    let migrated_labels: Vec<String> = migrated_children
        .iter()
        .filter_map(|(_, props)| props.get("label").cloned())
        .collect();
    assert!(
        migrated_labels.iter().any(|l| l == "中文 (五笔)"),
        "expected 中文 (五笔) in migrated menu: {migrated_labels:?}"
    );
    assert!(
        !migrated_labels.iter().any(|l| l == "中文 (拼音)"),
        "unexpected 中文 (拼音) in legacy Scheme=wubi86 migrated menu: {migrated_labels:?}"
    );
    ctrl_set_language(&bus, "wb");
    assert_eq!(
        ctrl_state(&bus),
        ControlState {
            lang: "wb".into(),
            latin: false,
            alt: false,
            icon: "sebtype-zh".into(),
        }
    );
    ibus_sub.state().borrow_mut().commits.clear();
    send_keys(&[&bus], &[b'g' as u32, 0x20]);
    wait_until(
        &[&bus],
        Duration::from_secs(5),
        "Legacy migrated Wubi commit 一",
        || ibus_sub.state().borrow().commits.concat().contains("一"),
    );
    // Restore default Order=en,zh,ja.
    fs::write(&conf_path, "[Languages]\nOrder=en,zh,ja\n").expect("restore default conf");
    ctrl_reload_config(&bus);
    println!("PASS simultaneous Pinyin+Wubi and legacy Scheme=wubi86 migration");

    // Japanese conversion: "nihongo " + Enter -> "日本語"
    ctrl_set_language(&bus, "ja");
    ibus_sub.state().borrow_mut().commits.clear();
    let mut ja_keys: Vec<u32> = "nihongo ".bytes().map(|b| b as u32).collect();
    ja_keys.push(0xFF0D);
    send_keys(&[&bus], &ja_keys);
    wait_until(
        &[&bus],
        Duration::from_secs(5),
        "Japanese commit 日本語",
        || {
            ibus_sub
                .state()
                .borrow()
                .commits
                .concat()
                .contains("日本語")
        },
    );
    println!("PASS IBus Japanese conversion");

    // ReloadConfig reloads ja_my_words.tsv; Forget("ja") preserves My words.
    let ja_dir = data_dir.join("japanese");
    fs::create_dir_all(&ja_dir).expect("create japanese data dir");
    let ja_my_words = ja_dir.join("ja_my_words.tsv");
    fs::write(&ja_my_words, "もふてすと\tモフ試験語\t1\n").expect("write ja_my_words.tsv");
    ctrl_reload_config(&bus);
    let forget_ja = ctrl_forget(&bus, "ja");
    assert_eq!(forget_ja, "", "Forget('ja') failed: {forget_ja:?}");
    assert!(
        ja_my_words.exists(),
        "ja_my_words.tsv was deleted by Forget"
    );
    ibus_sub.state().borrow_mut().commits.clear();
    let mut my_word_keys: Vec<u32> = "mofutesuto ".bytes().map(|b| b as u32).collect();
    my_word_keys.push(0xFF0D);
    send_keys(&[&bus], &my_word_keys);
    wait_until(
        &[&bus],
        Duration::from_secs(5),
        "Japanese My word commit",
        || {
            ibus_sub
                .state()
                .borrow()
                .commits
                .concat()
                .contains("モフ試験語")
        },
    );
    println!("PASS ReloadConfig ja_my_words.tsv + Forget('ja')");

    // Password field bypass: ProcessKeyEvent must return false and emit no commits.
    ctrl_set_language(&bus, "zh");
    ibus_set_content_type(&bus, &ic_path, IBUS_PURPOSE_PASSWORD, 0);
    ibus_sub.state().borrow_mut().commits.clear();
    let taken = ibus_process_key_event(&bus, &ic_path, b'n' as u32, 0, 0);
    assert!(!taken, "Password field must bypass IME");
    assert!(ibus_sub.state().borrow().commits.is_empty());
    println!("PASS IBus password field bypass");

    // Incognito / private field: IME works normally, zero new words learned.
    ibus_set_content_type(&bus, &ic_path, 0, IBUS_HINT_PRIVATE);
    assert_eq!(ctrl_forget(&bus, "zh"), "");
    ibus_sub.state().borrow_mut().commits.clear();
    send_keys(&[&bus], &nihao_keys);
    wait_until(
        &[&bus],
        Duration::from_secs(5),
        "Incognito Pinyin commit",
        || ibus_sub.state().borrow().commits.concat().contains("你好"),
    );
    let zh_learned = data_dir.join("chinese").join("zh_learned.tsv");
    let zh_wal = data_dir.join("chinese").join("zh_learned.wal");
    assert!(
        !read_optional_utf8(&zh_learned).is_some_and(|s| s.contains("你好")),
        "incognito word leaked into zh_learned.tsv"
    );
    assert!(
        !read_optional_utf8(&zh_wal).is_some_and(|s| s.contains("你好")),
        "incognito word leaked into zh_learned.wal"
    );
    println!("PASS IBus incognito non-learning");

    // Client disconnect cleanup: secondary connection creates an IC and drops.
    {
        let mut conn2 = BusConn::open_user().expect("open ephemeral bus");
        let _ic2 = ibus_create_ic(&conn2, "ephemeral-app");
        let dbg2 = ctrl_debug_info(&bus);
        assert!(
            dbg2.contains("ibus_contexts=2"),
            "expected ibus_contexts=2, got {dbg2}"
        );
        conn2.close();
    }
    wait_until(
        &[&bus],
        Duration::from_secs(3),
        "disconnect cleanup",
        || ctrl_debug_info(&bus).contains("ibus_contexts=1"),
    );
    println!("PASS IBus client NameOwnerChanged disconnect cleanup");

    // Destroy our own IC cleanly.
    bus.call_no_args(IBUS_DEST, &ic_path, IBUS_SVC_IFACE, "Destroy")
        .expect("IBus.Service.Destroy");
    wait_until(&[&bus], Duration::from_secs(3), "IC Destroy", || {
        ctrl_debug_info(&bus).contains("ibus_contexts=0")
    });
    drop(ibus_sub);

    // Quit cleanly via Control1.Quit.
    ctrl_quit(&bus);
    let status = daemon
        .wait_timeout(Duration::from_secs(10))
        .expect("wait for sebtype-im exit");
    assert!(status.success(), "sebtype-im exited with {status}");
    println!("PASS Control1.Quit clean shutdown");
    println!("ALL INTEGRATION TESTS PASSED");
}
