//! Live XCB XIM transport (`XimServer`), XKB keymap loading, and X11 caret/app resolution.

mod events;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CString};
use std::fmt::Write as _;
use std::fs;
use std::ops::Deref;
use std::ptr;
use std::rc::{Rc, Weak};

use sebtype_core::is_chinese;

use crate::app::{PanelUpdate, SebTypeApp};
use crate::ffi::libc_sys;
use crate::ffi::systemd::{
    self, sd_event, sd_event_add_io, sd_event_add_time, sd_event_now, sd_event_source,
    sd_event_source_set_enabled, sd_event_source_set_time, SD_EVENT_ONESHOT,
};
use crate::ffi::xcb;
use crate::ffi::xkb;
use crate::ui::popup_controller::{PopupBackend, PopupController};
use crate::ui::x11_popup::CaretRect;
use crate::xim_server::session::{XimProtocol, XimTransportSink};
use crate::xim_server::xim;

const SERVER_ATOM_NAME: &[u8] = b"@server=sebtype\0";
const ROTATING_PROP_ATOMS: usize = 64;
const RECONNECT_BACKOFF_US: [u64; 3] = [2_000_000, 5_000_000, 10_000_000];

/// RAII wrapper around a `malloc`-allocated libxcb reply or event pointer freed via `libc::free`.
pub(super) struct XcbBox<T>(*mut T);

impl<T> XcbBox<T> {
    /// Wraps a libxcb-allocated pointer, returning `None` if null.
    ///
    /// # Safety
    /// If non-null, `ptr` must have been allocated by libxcb with `malloc` and be valid to read.
    pub(super) unsafe fn from_raw(ptr: *mut T) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    pub(super) fn as_ptr(&self) -> *mut T {
        self.0
    }
}

impl<T> Deref for XcbBox<T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        // SAFETY: `self.0` was checked non-null in `from_raw` and remains valid until drop.
        unsafe { &*self.0 }
    }
}

impl<T> Drop for XcbBox<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by libxcb with `malloc` per `from_raw` contract.
            unsafe { libc_sys::free(self.0 as *mut c_void) };
        }
    }
}

fn read_proc_comm(pid: u32) -> String {
    if pid == 0 {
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

pub(super) struct ClientConn {
    pub(super) _client_id: u32,
    pub(super) client_comm_win: xcb::xcb_window_t,
    pub(super) server_comm_win: xcb::xcb_window_t,
    pub(super) rx_buffer: Vec<u8>,
    pub(super) discard_until_final_chunk: bool,
}

pub(super) struct XimServerState {
    pub(super) started: bool,
    pub(super) debug_registered: bool,
    pub(super) conn: *mut xcb::xcb_connection_t,
    pub(super) screen: *mut xcb::xcb_screen_t,
    pub(super) server_win: xcb::xcb_window_t,
    pub(super) io_source: *mut sd_event_source,
    pub(super) drain_defer: *mut sd_event_source,
    pub(super) reconnect_timer: *mut sd_event_source,
    pub(super) reconnect_attempt: usize,

    pub(super) atom_xim_servers: xcb::xcb_atom_t,
    pub(super) atom_server: xcb::xcb_atom_t,
    pub(super) atom_locales: xcb::xcb_atom_t,
    pub(super) atom_transport: xcb::xcb_atom_t,
    pub(super) atom_targets: xcb::xcb_atom_t,
    pub(super) atom_xconnect: xcb::xcb_atom_t,
    pub(super) atom_protocol: xcb::xcb_atom_t,
    pub(super) atom_more_data: xcb::xcb_atom_t,
    pub(super) atom_net_wm_pid: xcb::xcb_atom_t,
    pub(super) atom_xkb_rules_names: xcb::xcb_atom_t,

    pub(super) outgoing_prop_atoms: [xcb::xcb_atom_t; ROTATING_PROP_ATOMS],
    pub(super) outgoing_prop_seq: usize,

    pub(super) next_client_id: u32,
    pub(super) clients_by_id: HashMap<u32, ClientConn>,
    pub(super) client_by_server_win: HashMap<xcb::xcb_window_t, u32>,
    pub(super) client_by_client_win: HashMap<xcb::xcb_window_t, u32>,

    pub(super) xkb_ctx: *mut xkb::xkb_context,
    pub(super) xkb_keymap: *mut xkb::xkb_keymap,
    pub(super) xkb_state: *mut xkb::xkb_state,
    pub(super) shift_idx: xkb::xkb_mod_index_t,
    pub(super) lock_idx: xkb::xkb_mod_index_t,
    pub(super) ctrl_idx: xkb::xkb_mod_index_t,
    pub(super) mod1_idx: xkb::xkb_mod_index_t,
    pub(super) mod2_idx: xkb::xkb_mod_index_t,
    pub(super) mod3_idx: xkb::xkb_mod_index_t,
    pub(super) mod4_idx: xkb::xkb_mod_index_t,
    pub(super) mod5_idx: xkb::xkb_mod_index_t,

    pub(super) core_min_keycode: u8,
    pub(super) core_max_keycode: u8,
    pub(super) core_syms_per_keycode: u8,
    pub(super) core_keysyms: Vec<u32>,
}

pub struct XimServer {
    pub(super) app: Rc<SebTypeApp>,
    pub(super) event: *mut sd_event,
    pub(super) popup_controller: Option<Rc<PopupController>>,
    pub(super) protocol: Rc<XimProtocol>,
    pub(super) state: RefCell<XimServerState>,
}

impl XimServer {
    pub fn new(
        app: Rc<SebTypeApp>,
        event: *mut sd_event,
        popup_controller: Option<Rc<PopupController>>,
    ) -> Rc<Self> {
        let protocol = XimProtocol::new(Rc::clone(&app), Weak::<Self>::new());
        let me = Rc::new(Self {
            app,
            event,
            popup_controller,
            protocol,
            state: RefCell::new(XimServerState {
                started: false,
                debug_registered: false,
                conn: ptr::null_mut(),
                screen: ptr::null_mut(),
                server_win: xcb::XCB_NONE,
                io_source: ptr::null_mut(),
                drain_defer: ptr::null_mut(),
                reconnect_timer: ptr::null_mut(),
                reconnect_attempt: 0,
                atom_xim_servers: xcb::XCB_ATOM_NONE,
                atom_server: xcb::XCB_ATOM_NONE,
                atom_locales: xcb::XCB_ATOM_NONE,
                atom_transport: xcb::XCB_ATOM_NONE,
                atom_targets: xcb::XCB_ATOM_NONE,
                atom_xconnect: xcb::XCB_ATOM_NONE,
                atom_protocol: xcb::XCB_ATOM_NONE,
                atom_more_data: xcb::XCB_ATOM_NONE,
                atom_net_wm_pid: xcb::XCB_ATOM_NONE,
                atom_xkb_rules_names: xcb::XCB_ATOM_NONE,
                outgoing_prop_atoms: [xcb::XCB_ATOM_NONE; ROTATING_PROP_ATOMS],
                outgoing_prop_seq: 0,
                next_client_id: 1,
                clients_by_id: HashMap::new(),
                client_by_server_win: HashMap::new(),
                client_by_client_win: HashMap::new(),
                xkb_ctx: ptr::null_mut(),
                xkb_keymap: ptr::null_mut(),
                xkb_state: ptr::null_mut(),
                shift_idx: xkb::XKB_MOD_INVALID,
                lock_idx: xkb::XKB_MOD_INVALID,
                ctrl_idx: xkb::XKB_MOD_INVALID,
                mod1_idx: xkb::XKB_MOD_INVALID,
                mod2_idx: xkb::XKB_MOD_INVALID,
                mod3_idx: xkb::XKB_MOD_INVALID,
                mod4_idx: xkb::XKB_MOD_INVALID,
                mod5_idx: xkb::XKB_MOD_INVALID,
                core_min_keycode: 8,
                core_max_keycode: 255,
                core_syms_per_keycode: 0,
                core_keysyms: Vec::new(),
            }),
        });
        let weak_sink: Weak<dyn XimTransportSink> =
            Rc::downgrade(&me) as Weak<dyn XimTransportSink>;
        me.protocol.set_sink(weak_sink);
        me
    }

    pub fn connected(&self) -> bool {
        let st = self.state.borrow();
        !st.conn.is_null() && st.server_win != xcb::XCB_NONE
    }

    pub fn reconnecting(&self) -> bool {
        let st = self.state.borrow();
        !st.reconnect_timer.is_null() && (st.conn.is_null() || st.server_win == xcb::XCB_NONE)
    }

    pub fn start(self: &Rc<Self>) -> bool {
        {
            let mut st = self.state.borrow_mut();
            if st.started {
                return !st.conn.is_null() && st.server_win != xcb::XCB_NONE;
            }
            st.started = true;
        }

        let register_hooks = {
            let mut st = self.state.borrow_mut();
            if !st.debug_registered {
                st.debug_registered = true;
                true
            } else {
                false
            }
        };
        if register_hooks {
            let proto_restart = Rc::downgrade(&self.protocol);
            self.app.add_restart_listener(Rc::new(move || {
                if let Some(p) = proto_restart.upgrade() {
                    p.on_soft_restart();
                }
            }));
            let weak_dbg = Rc::downgrade(self);
            self.app
                .add_debug_info_contributor(Rc::new(move |out: &mut String| {
                    if let Some(s) = weak_dbg.upgrade() {
                        let st_name = if s.app.options().headless {
                            "headless"
                        } else if s.connected() {
                            "active"
                        } else if s.reconnecting() {
                            "reconnecting"
                        } else {
                            "inactive"
                        };
                        let _ = writeln!(out, "xim_server={st_name}");
                        let _ = writeln!(out, "xim_clients={}", s.protocol.client_count());
                        let _ = writeln!(out, "xim_ims={}", s.protocol.im_count());
                        let _ = writeln!(out, "xim_ics={}", s.protocol.ic_count());
                    }
                }));
        }

        if self.event.is_null() || self.app.options().headless {
            return false;
        }
        let has_disp = std::env::var("DISPLAY")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        if !has_disp {
            return false;
        }
        if self.connect_x11() {
            return true;
        }
        self.schedule_reconnect();
        false
    }

    pub fn stop(&self) {
        self.cancel_reconnect();
        self.protocol.clear_all();
        self.disconnect_x11(true);
        self.state.borrow_mut().started = false;
    }

    pub(super) fn connect_x11(&self) -> bool {
        if !self.state.borrow().conn.is_null() {
            return true;
        }
        let mut screen_num: c_int = 0;
        // SAFETY: Passing null connects to `$DISPLAY`; `screen_num` receives default screen index.
        let conn = unsafe { xcb::xcb_connect(ptr::null(), &mut screen_num) };
        // SAFETY: `conn` is checked non-null before checking error state or disconnecting.
        if conn.is_null() || unsafe { xcb::xcb_connection_has_error(conn) != 0 } {
            if !conn.is_null() {
                // SAFETY: Disconnecting an errored XCB connection returned by `xcb_connect`.
                unsafe { xcb::xcb_disconnect(conn) };
            }
            return false;
        }
        // SAFETY: `conn` is a live error-free `xcb_connection_t*`.
        let screen = unsafe {
            let setup = xcb::xcb_get_setup(conn);
            let mut iter = xcb::xcb_setup_roots_iterator(setup);
            for _ in 0..screen_num {
                if iter.rem <= 0 {
                    break;
                }
                xcb::xcb_screen_next(&mut iter);
            }
            iter.data
        };
        if screen.is_null() {
            // SAFETY: Disconnecting `conn` when no screen is available.
            unsafe { xcb::xcb_disconnect(conn) };
            return false;
        }

        {
            let mut st = self.state.borrow_mut();
            st.conn = conn;
            st.screen = screen;
            st.outgoing_prop_atoms = [xcb::XCB_ATOM_NONE; ROTATING_PROP_ATOMS];
            st.outgoing_prop_seq = 0;
        }

        let atom_xim_servers = self.intern_atom(b"XIM_SERVERS");
        let atom_server = self.intern_atom(&SERVER_ATOM_NAME[..SERVER_ATOM_NAME.len() - 1]);
        let atom_locales = self.intern_atom(b"LOCALES");
        let atom_transport = self.intern_atom(b"TRANSPORT");
        let atom_targets = self.intern_atom(b"TARGETS");
        let atom_xconnect = self.intern_atom(b"_XIM_XCONNECT");
        let atom_protocol = self.intern_atom(b"_XIM_PROTOCOL");
        let atom_more_data = self.intern_atom(b"_XIM_MOREDATA");
        let atom_net_wm_pid = self.intern_atom(b"_NET_WM_PID");
        let atom_xkb_rules_names = self.intern_atom(b"_XKB_RULES_NAMES");

        // SAFETY: `conn` and `screen` are live XCB handles.
        let server_win = unsafe { xcb::xcb_generate_id(conn) };
        // SAFETY: `screen` is a non-null root screen owned by `conn`.
        let root = unsafe { (*screen).root };
        let cw_vals: [u32; 1] = [1];
        let root_mask: [u32; 1] = [xcb::XCB_EVENT_MASK_PROPERTY_CHANGE];
        // SAFETY: Creating the 1x1 override-redirect XIM server window and watching root property
        // changes on live `conn`.
        unsafe {
            xcb::xcb_create_window(
                conn,
                xcb::XCB_COPY_FROM_PARENT,
                server_win,
                root,
                0,
                0,
                1,
                1,
                0,
                xcb::XCB_WINDOW_CLASS_INPUT_OUTPUT,
                xcb::XCB_COPY_FROM_PARENT as u32,
                xcb::XCB_CW_OVERRIDE_REDIRECT,
                cw_vals.as_ptr() as *const c_void,
            );
            xcb::xcb_change_window_attributes(
                conn,
                root,
                xcb::XCB_CW_EVENT_MASK,
                root_mask.as_ptr() as *const c_void,
            );
        }

        {
            let mut st = self.state.borrow_mut();
            st.atom_xim_servers = atom_xim_servers;
            st.atom_server = atom_server;
            st.atom_locales = atom_locales;
            st.atom_transport = atom_transport;
            st.atom_targets = atom_targets;
            st.atom_xconnect = atom_xconnect;
            st.atom_protocol = atom_protocol;
            st.atom_more_data = atom_more_data;
            st.atom_net_wm_pid = atom_net_wm_pid;
            st.atom_xkb_rules_names = atom_xkb_rules_names;
            st.server_win = server_win;
        }

        self.register_xim_servers();
        self.reload_keymap();
        // SAFETY: `conn` is live.
        unsafe { xcb::xcb_flush(conn) };

        // SAFETY: `conn` is live; fd stays valid until `disconnect_x11` unrefs `io_source`.
        let fd = unsafe { xcb::xcb_get_file_descriptor(conn) };
        let mut io_src = ptr::null_mut();
        // SAFETY: `self.event` is live and `disconnect_x11` unrefs `io_source` before drop.
        let ok = fd >= 0
            && unsafe {
                sd_event_add_io(
                    self.event,
                    &mut io_src,
                    fd,
                    libc_sys::EPOLLIN | libc_sys::EPOLLHUP | libc_sys::EPOLLERR,
                    Some(Self::on_xcb_io),
                    (self as *const Self) as *mut c_void,
                ) >= 0
            };
        if !ok {
            self.disconnect_x11(true);
            return false;
        }

        {
            let mut st = self.state.borrow_mut();
            st.io_source = io_src;
            st.reconnect_attempt = 0;
        }
        self.cancel_reconnect();
        if let Some(pc) = &self.popup_controller {
            pc.reconnect_x11();
        }
        true
    }

    fn disconnect_x11(&self, unregister_servers: bool) {
        // SAFETY: Event source pointers are owned `sd_event_source*` handles or null.
        unsafe {
            let mut st = self.state.borrow_mut();
            systemd::unref_event_source(&mut st.drain_defer);
            systemd::unref_event_source(&mut st.io_source);
        }

        if unregister_servers {
            let alive = {
                let st = self.state.borrow();
                // SAFETY: `st.conn` is checked non-null before inspecting connection status.
                !st.conn.is_null() && unsafe { xcb::xcb_connection_has_error(st.conn) == 0 }
            };
            if alive {
                self.unregister_xim_servers();
            }
        }

        let mut st = self.state.borrow_mut();
        if !st.conn.is_null() {
            let conn = st.conn;
            // SAFETY: `conn` is owned by `self` and disconnected once at the end of this block.
            unsafe {
                let conn_alive = xcb::xcb_connection_has_error(conn) == 0;
                if conn_alive {
                    for c in st.clients_by_id.values() {
                        if c.server_comm_win != xcb::XCB_NONE {
                            xcb::xcb_destroy_window(conn, c.server_comm_win);
                        }
                    }
                    if st.server_win != xcb::XCB_NONE {
                        if st.atom_server != xcb::XCB_ATOM_NONE {
                            let cookie = xcb::xcb_get_selection_owner(conn, st.atom_server);
                            if let Some(reply) = XcbBox::from_raw(
                                xcb::xcb_get_selection_owner_reply(conn, cookie, ptr::null_mut()),
                            ) {
                                if reply.owner == st.server_win {
                                    xcb::xcb_set_selection_owner(
                                        conn,
                                        xcb::XCB_NONE,
                                        st.atom_server,
                                        xcb::XCB_CURRENT_TIME,
                                    );
                                }
                            }
                        }
                        xcb::xcb_destroy_window(conn, st.server_win);
                    }
                    xcb::xcb_flush(conn);
                }
                xcb::xcb_disconnect(conn);
            }
            st.conn = ptr::null_mut();
        }

        st.screen = ptr::null_mut();
        st.server_win = xcb::XCB_NONE;
        st.clients_by_id.clear();
        st.client_by_server_win.clear();
        st.client_by_client_win.clear();
        st.outgoing_prop_atoms = [xcb::XCB_ATOM_NONE; ROTATING_PROP_ATOMS];
        st.outgoing_prop_seq = 0;
        st.core_keysyms.clear();
        st.core_syms_per_keycode = 0;
        drop(st);
        self.cleanup_xkb();
    }

    pub(super) fn handle_disconnect(&self) {
        self.protocol.clear_all();
        self.disconnect_x11(false);
        if self.state.borrow().started && !self.app.options().headless {
            self.schedule_reconnect();
        }
    }

    pub(super) fn schedule_reconnect(&self) {
        if self.event.is_null() || self.app.options().headless {
            return;
        }
        if !std::env::var("DISPLAY")
            .map(|v| !v.is_empty())
            .unwrap_or(false)
        {
            return;
        }
        let delay_us = {
            let mut st = self.state.borrow_mut();
            let idx = st.reconnect_attempt.min(RECONNECT_BACKOFF_US.len() - 1);
            let d = RECONNECT_BACKOFF_US[idx];
            if st.reconnect_attempt + 1 < RECONNECT_BACKOFF_US.len() {
                st.reconnect_attempt += 1;
            }
            d
        };
        let mut now_us: u64 = 0;
        // SAFETY: `self.event` is a valid live `sd_event*`.
        unsafe {
            sd_event_now(self.event, libc_sys::CLOCK_MONOTONIC, &mut now_us);
        }
        let mut st = self.state.borrow_mut();
        if st.reconnect_timer.is_null() {
            let mut src = ptr::null_mut();
            // SAFETY: `self.event` is live and `stop()` unrefs `reconnect_timer` before drop.
            unsafe {
                sd_event_add_time(
                    self.event,
                    &mut src,
                    libc_sys::CLOCK_MONOTONIC,
                    now_us + delay_us,
                    100_000,
                    Some(Self::on_reconnect_timeout),
                    (self as *const Self) as *mut c_void,
                );
            }
            st.reconnect_timer = src;
        } else {
            // SAFETY: `st.reconnect_timer` is a live `sd_event_source*`.
            unsafe {
                sd_event_source_set_time(st.reconnect_timer, now_us + delay_us);
                sd_event_source_set_enabled(st.reconnect_timer, SD_EVENT_ONESHOT);
            }
        }
    }

    fn cancel_reconnect(&self) {
        // SAFETY: `reconnect_timer` is an owned `sd_event_source*` or null.
        unsafe {
            systemd::unref_event_source(&mut self.state.borrow_mut().reconnect_timer);
        }
    }

    fn intern_atom(&self, name: &[u8]) -> xcb::xcb_atom_t {
        let conn = self.state.borrow().conn;
        if conn.is_null() || name.is_empty() {
            return xcb::XCB_ATOM_NONE;
        }
        // SAFETY: `conn` is live; `XcbBox` frees the reply returned by libxcb.
        let atom = unsafe {
            let cookie =
                xcb::xcb_intern_atom(conn, 0, name.len() as u16, name.as_ptr() as *const c_char);
            match XcbBox::from_raw(xcb::xcb_intern_atom_reply(conn, cookie, ptr::null_mut())) {
                Some(reply) => reply.atom,
                None => return xcb::XCB_ATOM_NONE,
            }
        };
        self.schedule_drain_queued_events();
        atom
    }

    fn register_xim_servers(&self) {
        let (conn, screen, server_win, atom_server, atom_xim_servers) = {
            let st = self.state.borrow();
            (
                st.conn,
                st.screen,
                st.server_win,
                st.atom_server,
                st.atom_xim_servers,
            )
        };
        if conn.is_null()
            || screen.is_null()
            || server_win == xcb::XCB_NONE
            || atom_server == xcb::XCB_ATOM_NONE
            || atom_xim_servers == xcb::XCB_ATOM_NONE
        {
            return;
        }
        // SAFETY: `conn` and `screen` are live; `XcbBox` owns and frees the property reply.
        let (root, mut servers, got_reply) = unsafe {
            let root = (*screen).root;
            xcb::xcb_set_selection_owner(conn, server_win, atom_server, xcb::XCB_CURRENT_TIME);
            let mut servers: Vec<xcb::xcb_atom_t> = Vec::new();
            let cookie =
                xcb::xcb_get_property(conn, 0, root, atom_xim_servers, xcb::XCB_ATOM_ATOM, 0, 1024);
            let got_reply = if let Some(reply) =
                XcbBox::from_raw(xcb::xcb_get_property_reply(conn, cookie, ptr::null_mut()))
            {
                if reply.type_ == xcb::XCB_ATOM_ATOM && reply.format == 32 {
                    let len = xcb::xcb_get_property_value_length(reply.as_ptr());
                    let ptr = xcb::xcb_get_property_value(reply.as_ptr()) as *const xcb::xcb_atom_t;
                    if len >= 4 && !ptr.is_null() {
                        let count = (len / 4) as usize;
                        for &a in std::slice::from_raw_parts(ptr, count) {
                            if a != xcb::XCB_ATOM_NONE && a != atom_server {
                                servers.push(a);
                            }
                        }
                    }
                }
                true
            } else {
                false
            };
            (root, servers, got_reply)
        };
        if got_reply {
            self.schedule_drain_queued_events();
        }
        servers.push(atom_server);
        // SAFETY: `conn` is live and `servers` is a valid contiguous `u32` slice.
        unsafe {
            xcb::xcb_change_property(
                conn,
                xcb::XCB_PROP_MODE_REPLACE,
                root,
                atom_xim_servers,
                xcb::XCB_ATOM_ATOM,
                32,
                servers.len() as u32,
                servers.as_ptr() as *const c_void,
            );
        }
    }

    fn unregister_xim_servers(&self) {
        let (conn, screen, atom_server, atom_xim_servers) = {
            let st = self.state.borrow();
            (st.conn, st.screen, st.atom_server, st.atom_xim_servers)
        };
        if conn.is_null()
            || screen.is_null()
            || atom_server == xcb::XCB_ATOM_NONE
            || atom_xim_servers == xcb::XCB_ATOM_NONE
        {
            return;
        }
        // SAFETY: `conn` and `screen` are live; `XcbBox` owns and frees the property reply.
        unsafe {
            let root = (*screen).root;
            let mut remaining: Vec<xcb::xcb_atom_t> = Vec::new();
            let mut found = false;
            let cookie =
                xcb::xcb_get_property(conn, 0, root, atom_xim_servers, xcb::XCB_ATOM_ATOM, 0, 1024);
            if let Some(reply) =
                XcbBox::from_raw(xcb::xcb_get_property_reply(conn, cookie, ptr::null_mut()))
            {
                if reply.type_ == xcb::XCB_ATOM_ATOM && reply.format == 32 {
                    let len = xcb::xcb_get_property_value_length(reply.as_ptr());
                    let ptr = xcb::xcb_get_property_value(reply.as_ptr()) as *const xcb::xcb_atom_t;
                    if len >= 4 && !ptr.is_null() {
                        let count = (len / 4) as usize;
                        for &a in std::slice::from_raw_parts(ptr, count) {
                            if a == atom_server {
                                found = true;
                            } else if a != xcb::XCB_ATOM_NONE {
                                remaining.push(a);
                            }
                        }
                    }
                }
            }
            if !found {
                return;
            }
            if remaining.is_empty() {
                xcb::xcb_delete_property(conn, root, atom_xim_servers);
            } else {
                xcb::xcb_change_property(
                    conn,
                    xcb::XCB_PROP_MODE_REPLACE,
                    root,
                    atom_xim_servers,
                    xcb::XCB_ATOM_ATOM,
                    32,
                    remaining.len() as u32,
                    remaining.as_ptr() as *const c_void,
                );
            }
        }
    }

    fn cleanup_xkb(&self) {
        let mut st = self.state.borrow_mut();
        // SAFETY: Each non-null libxkbcommon pointer is owned by `self` and unreffed once.
        unsafe {
            if !st.xkb_state.is_null() {
                xkb::xkb_state_unref(st.xkb_state);
                st.xkb_state = ptr::null_mut();
            }
            if !st.xkb_keymap.is_null() {
                xkb::xkb_keymap_unref(st.xkb_keymap);
                st.xkb_keymap = ptr::null_mut();
            }
            if !st.xkb_ctx.is_null() {
                xkb::xkb_context_unref(st.xkb_ctx);
                st.xkb_ctx = ptr::null_mut();
            }
        }
        st.shift_idx = xkb::XKB_MOD_INVALID;
        st.lock_idx = xkb::XKB_MOD_INVALID;
        st.ctrl_idx = xkb::XKB_MOD_INVALID;
        st.mod1_idx = xkb::XKB_MOD_INVALID;
        st.mod2_idx = xkb::XKB_MOD_INVALID;
        st.mod3_idx = xkb::XKB_MOD_INVALID;
        st.mod4_idx = xkb::XKB_MOD_INVALID;
        st.mod5_idx = xkb::XKB_MOD_INVALID;
    }

    pub(super) fn reload_keymap(&self) {
        let (conn, screen, atom_xkb_rules) = {
            let st = self.state.borrow();
            (st.conn, st.screen, st.atom_xkb_rules_names)
        };
        if conn.is_null() || screen.is_null() {
            return;
        }

        // SAFETY: `conn` is live; `XcbBox` frees the keyboard mapping reply.
        let km_data = unsafe {
            let setup = xcb::xcb_get_setup(conn);
            let min_kc = (*setup).min_keycode;
            let max_kc = (*setup).max_keycode;
            let count = max_kc.wrapping_sub(min_kc).wrapping_add(1);
            let cookie = xcb::xcb_get_keyboard_mapping(conn, min_kc, count);
            XcbBox::from_raw(xcb::xcb_get_keyboard_mapping_reply(
                conn,
                cookie,
                ptr::null_mut(),
            ))
            .map(|reply| {
                let spk = reply.keysyms_per_keycode;
                let n = xcb::xcb_get_keyboard_mapping_keysyms_length(reply.as_ptr()) as usize;
                let ptr = xcb::xcb_get_keyboard_mapping_keysyms(reply.as_ptr());
                let syms = if n > 0 && !ptr.is_null() {
                    std::slice::from_raw_parts(ptr, n).to_vec()
                } else {
                    Vec::new()
                };
                (min_kc, max_kc, spk, syms)
            })
        };
        if let Some((min_kc, max_kc, spk, syms)) = km_data {
            {
                let mut st = self.state.borrow_mut();
                st.core_min_keycode = min_kc;
                st.core_max_keycode = max_kc;
                st.core_syms_per_keycode = spk;
                st.core_keysyms = syms;
            }
            self.schedule_drain_queued_events();
        }

        let xkb_ctx = {
            let mut st = self.state.borrow_mut();
            if st.xkb_ctx.is_null() {
                // SAFETY: Allocates an owned `xkb_context*`.
                st.xkb_ctx = unsafe { xkb::xkb_context_new(xkb::XKB_CONTEXT_NO_FLAGS) };
            }
            st.xkb_ctx
        };
        if xkb_ctx.is_null() {
            return;
        }

        let parsed = if atom_xkb_rules != xcb::XCB_ATOM_NONE {
            // SAFETY: `screen` is a non-null root screen owned by `conn`.
            let root = unsafe { (*screen).root };
            let raw = self.read_window_string_property(root, atom_xkb_rules, xcb::XCB_ATOM_STRING);
            if !raw.is_empty() {
                xim::parse_xkb_rules_names(&raw)
            } else {
                xim::XkbRuleNamesData::default()
            }
        } else {
            xim::XkbRuleNamesData::default()
        };

        let c_rules =
            (!parsed.rules.is_empty()).then(|| CString::new(parsed.rules).unwrap_or_default());
        let c_model =
            (!parsed.model.is_empty()).then(|| CString::new(parsed.model).unwrap_or_default());
        let c_layout =
            (!parsed.layout.is_empty()).then(|| CString::new(parsed.layout).unwrap_or_default());
        let c_variant =
            (!parsed.variant.is_empty()).then(|| CString::new(parsed.variant).unwrap_or_default());
        let c_options =
            (!parsed.options.is_empty()).then(|| CString::new(parsed.options).unwrap_or_default());

        let names = xkb::xkb_rule_names {
            rules: c_rules.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
            model: c_model.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
            layout: c_layout.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
            variant: c_variant.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
            options: c_options.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
        };

        // SAFETY: `xkb_ctx` is live and all non-null pointers in `names` borrow from live `CString`s.
        let mut km = unsafe {
            xkb::xkb_keymap_new_from_names(xkb_ctx, &names, xkb::XKB_KEYMAP_COMPILE_NO_FLAGS)
        };
        if km.is_null() {
            let defaults = xkb::xkb_rule_names {
                rules: ptr::null(),
                model: ptr::null(),
                layout: ptr::null(),
                variant: ptr::null(),
                options: ptr::null(),
            };
            // SAFETY: Fallback with null fields uses system default XKB rules.
            km = unsafe {
                xkb::xkb_keymap_new_from_names(xkb_ctx, &defaults, xkb::XKB_KEYMAP_COMPILE_NO_FLAGS)
            };
        }
        if km.is_null() {
            return;
        }
        // SAFETY: `km` is a newly created valid `xkb_keymap*`.
        let st_xkb = unsafe { xkb::xkb_state_new(km) };
        if st_xkb.is_null() {
            // SAFETY: Freeing `km` on `xkb_state_new` failure.
            unsafe { xkb::xkb_keymap_unref(km) };
            return;
        }

        let mut st = self.state.borrow_mut();
        // SAFETY: Replacing previously owned XKB handles and resolving modifier indices on `km`.
        unsafe {
            if !st.xkb_state.is_null() {
                xkb::xkb_state_unref(st.xkb_state);
            }
            if !st.xkb_keymap.is_null() {
                xkb::xkb_keymap_unref(st.xkb_keymap);
            }
            st.xkb_keymap = km;
            st.xkb_state = st_xkb;
            st.shift_idx = xkb::xkb_keymap_mod_get_index(
                km,
                xkb::XKB_MOD_NAME_SHIFT.as_ptr() as *const c_char,
            );
            st.lock_idx =
                xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_CAPS.as_ptr() as *const c_char);
            st.ctrl_idx =
                xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_CTRL.as_ptr() as *const c_char);
            st.mod1_idx =
                xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_ALT.as_ptr() as *const c_char);
            st.mod2_idx = xkb::xkb_keymap_mod_get_index(km, c"Mod2".as_ptr());
            st.mod3_idx = xkb::xkb_keymap_mod_get_index(km, c"Mod3".as_ptr());
            st.mod4_idx =
                xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_LOGO.as_ptr() as *const c_char);
            st.mod5_idx = xkb::xkb_keymap_mod_get_index(km, c"Mod5".as_ptr());
        }
    }

    fn next_outgoing_prop_atom(&self) -> xcb::xcb_atom_t {
        let (slot, existing) = {
            let mut st = self.state.borrow_mut();
            let s = st.outgoing_prop_seq % ROTATING_PROP_ATOMS;
            st.outgoing_prop_seq = st.outgoing_prop_seq.wrapping_add(1);
            (s, st.outgoing_prop_atoms[s])
        };
        if existing != xcb::XCB_ATOM_NONE {
            return existing;
        }
        let name = format!("_SEBTYPE_XIM_{slot}");
        let atom = self.intern_atom(name.as_bytes());
        self.state.borrow_mut().outgoing_prop_atoms[slot] = atom;
        atom
    }

    pub(super) fn destroy_client_conn(&self, client_id: u32) {
        let (conn, server_comm) = {
            let mut st = self.state.borrow_mut();
            let Some(cc) = st.clients_by_id.remove(&client_id) else {
                return;
            };
            st.client_by_server_win.remove(&cc.server_comm_win);
            st.client_by_client_win.remove(&cc.client_comm_win);
            (st.conn, cc.server_comm_win)
        };
        if !conn.is_null() && server_comm != xcb::XCB_NONE {
            // SAFETY: `conn` is live and `server_comm` is our owned X11 communication window.
            unsafe {
                if xcb::xcb_connection_has_error(conn) == 0 {
                    xcb::xcb_destroy_window(conn, server_comm);
                    xcb::xcb_flush(conn);
                }
            }
        }
    }

    fn read_window_string_property(
        &self,
        win: xcb::xcb_window_t,
        prop: xcb::xcb_atom_t,
        ty: xcb::xcb_atom_t,
    ) -> String {
        let conn = self.state.borrow().conn;
        if conn.is_null() || win == xcb::XCB_NONE || prop == xcb::XCB_ATOM_NONE {
            return String::new();
        }
        // SAFETY: `conn` is live; `XcbBox` owns and frees the property reply.
        let out = unsafe {
            let cookie = xcb::xcb_get_property(conn, 0, win, prop, ty, 0, 1024);
            let Some(reply) =
                XcbBox::from_raw(xcb::xcb_get_property_reply(conn, cookie, ptr::null_mut()))
            else {
                return String::new();
            };
            let mut s = String::new();
            if reply.format == 8 {
                let len = xcb::xcb_get_property_value_length(reply.as_ptr());
                if len > 0 {
                    let ptr = xcb::xcb_get_property_value(reply.as_ptr()) as *const u8;
                    let slice = std::slice::from_raw_parts(ptr, len as usize);
                    s = String::from_utf8_lossy(slice).into_owned();
                }
            }
            s
        };
        self.schedule_drain_queued_events();
        out
    }

    fn read_window_card32_property(&self, win: xcb::xcb_window_t, prop: xcb::xcb_atom_t) -> u32 {
        let conn = self.state.borrow().conn;
        if conn.is_null() || win == xcb::XCB_NONE || prop == xcb::XCB_ATOM_NONE {
            return 0;
        }
        // SAFETY: `conn` is live; `XcbBox` owns and frees the property reply.
        let val = unsafe {
            let cookie = xcb::xcb_get_property(conn, 0, win, prop, xcb::XCB_ATOM_CARDINAL, 0, 1);
            let Some(reply) =
                XcbBox::from_raw(xcb::xcb_get_property_reply(conn, cookie, ptr::null_mut()))
            else {
                return 0;
            };
            let mut v = 0u32;
            if reply.format == 32 && xcb::xcb_get_property_value_length(reply.as_ptr()) >= 4 {
                ptr::copy_nonoverlapping(
                    xcb::xcb_get_property_value(reply.as_ptr()) as *const u8,
                    (&mut v as *mut u32) as *mut u8,
                    4,
                );
            }
            v
        };
        self.schedule_drain_queued_events();
        val
    }
}

impl XimTransportSink for XimServer {
    fn send_packet(&self, client_id: u32, packet: &[u8]) {
        if packet.is_empty() {
            return;
        }
        let (conn, dst_win, atom_protocol) = {
            let st = self.state.borrow();
            if st.conn.is_null() {
                return;
            }
            let Some(cc) = st.clients_by_id.get(&client_id) else {
                return;
            };
            if cc.client_comm_win == xcb::XCB_NONE {
                return;
            }
            (st.conn, cc.client_comm_win, st.atom_protocol)
        };

        if packet.len() <= 20 {
            let mut data8 = [0u8; 20];
            data8[..packet.len()].copy_from_slice(packet);
            let cm = xcb::xcb_client_message_event_t {
                response_type: xcb::XCB_CLIENT_MESSAGE,
                format: 8,
                sequence: 0,
                window: dst_win,
                type_: atom_protocol,
                data: xcb::xcb_client_message_data_t { data8 },
            };
            // SAFETY: `conn` is live and `cm` is a 32-byte XCB client message event.
            unsafe {
                xcb::xcb_send_event(
                    conn,
                    0,
                    dst_win,
                    xcb::XCB_EVENT_MASK_NO_EVENT,
                    (&cm as *const xcb::xcb_client_message_event_t) as *const c_char,
                );
            }
        } else {
            let prop_atom = self.next_outgoing_prop_atom();
            if prop_atom == xcb::XCB_ATOM_NONE {
                return;
            }
            let cm = xcb::xcb_client_message_event_t {
                response_type: xcb::XCB_CLIENT_MESSAGE,
                format: 32,
                sequence: 0,
                window: dst_win,
                type_: atom_protocol,
                data: xcb::xcb_client_message_data_t {
                    data32: [packet.len() as u32, prop_atom, 0, 0, 0],
                },
            };
            // SAFETY: `conn` is live; `packet` is valid for `packet.len()` bytes and `cm` is 32 bytes.
            unsafe {
                xcb::xcb_change_property(
                    conn,
                    xcb::XCB_PROP_MODE_REPLACE,
                    dst_win,
                    prop_atom,
                    xcb::XCB_ATOM_STRING,
                    8,
                    packet.len() as u32,
                    packet.as_ptr() as *const c_void,
                );
                xcb::xcb_send_event(
                    conn,
                    0,
                    dst_win,
                    xcb::XCB_EVENT_MASK_NO_EVENT,
                    (&cm as *const xcb::xcb_client_message_event_t) as *const c_char,
                );
            }
        }
        // SAFETY: `conn` is live.
        unsafe { xcb::xcb_flush(conn) };
    }

    fn close_client(&self, client_id: u32) {
        self.destroy_client_conn(client_id);
    }

    fn resolve_client_app(&self, client_window: u32, focus_window: u32) -> String {
        let (conn, screen, atom_pid) = {
            let st = self.state.borrow();
            (st.conn, st.screen, st.atom_net_wm_pid)
        };
        if conn.is_null() || screen.is_null() {
            return String::new();
        }
        // SAFETY: `screen` is a non-null root screen owned by `conn`.
        let root = unsafe { (*screen).root };
        let mut cur = if client_window != 0 {
            client_window
        } else {
            focus_window
        };
        if cur == xcb::XCB_NONE {
            return String::new();
        }
        let mut found_pid = 0u32;
        for _ in 0..16 {
            if cur == xcb::XCB_NONE || cur == root {
                break;
            }
            let raw_class =
                self.read_window_string_property(cur, xcb::XCB_ATOM_WM_CLASS, xcb::XCB_ATOM_STRING);
            if !raw_class.is_empty() {
                let parsed = xim::parse_wm_class(&raw_class);
                if !parsed.is_empty() {
                    return parsed;
                }
            }
            if found_pid == 0 && atom_pid != xcb::XCB_ATOM_NONE {
                found_pid = self.read_window_card32_property(cur, atom_pid);
            }
            // SAFETY: `conn` is live; `XcbBox` frees the query_tree reply.
            let parent = unsafe {
                let cookie = xcb::xcb_query_tree(conn, cur);
                match XcbBox::from_raw(xcb::xcb_query_tree_reply(conn, cookie, ptr::null_mut())) {
                    Some(reply) => reply.parent,
                    None => break,
                }
            };
            self.schedule_drain_queued_events();
            if parent == cur {
                break;
            }
            cur = parent;
        }
        if found_pid != 0 {
            return read_proc_comm(found_pid);
        }
        String::new()
    }

    fn resolve_caret_rect(
        &self,
        target_window: u32,
        has_spot: bool,
        spot_x: i16,
        spot_y: i16,
        for_notice: bool,
    ) -> CaretRect {
        let (conn, screen) = {
            let st = self.state.borrow();
            (st.conn, st.screen)
        };
        if conn.is_null() || screen.is_null() || target_window == 0 {
            return CaretRect::default();
        }
        if !has_spot && for_notice {
            return CaretRect::default();
        }
        // SAFETY: `screen` is a non-null root screen owned by `conn`.
        let root = unsafe { (*screen).root };
        let src_x = if has_spot { spot_x } else { 0 };
        let src_y = if has_spot { spot_y } else { 0 };
        // SAFETY: `conn` is live; `XcbBox` frees the translate_coordinates reply.
        let res = unsafe {
            let cookie = xcb::xcb_translate_coordinates(conn, target_window, root, src_x, src_y);
            XcbBox::from_raw(xcb::xcb_translate_coordinates_reply(
                conn,
                cookie,
                ptr::null_mut(),
            ))
            .map(|reply| (reply.dst_x as i32, reply.dst_y as i32))
        };
        self.schedule_drain_queued_events();
        match res {
            Some((rx, ry)) => CaretRect {
                x: rx,
                y: ry,
                w: 0,
                h: 0,
                valid: true,
            },
            None => CaretRect::default(),
        }
    }

    fn translate_keycode(&self, keycode: u8, state: u16) -> u32 {
        let st = self.state.borrow();
        let core_sym = xim::lookup_core_keysym(
            &st.core_keysyms,
            st.core_min_keycode,
            st.core_max_keycode,
            st.core_syms_per_keycode,
            keycode,
            state,
        );
        if core_sym != xkb::XKB_KEY_NO_SYMBOL {
            return core_sym;
        }
        if !st.xkb_state.is_null() && !st.xkb_keymap.is_null() {
            let mod_bit = |idx: xkb::xkb_mod_index_t| -> u32 {
                if idx != xkb::XKB_MOD_INVALID && idx < 32 {
                    1u32 << idx
                } else {
                    0
                }
            };
            let mut depressed = 0u32;
            let mut locked = 0u32;
            if (state & 0x0001) != 0 {
                depressed |= mod_bit(st.shift_idx);
            }
            if (state & 0x0002) != 0 {
                locked |= mod_bit(st.lock_idx);
            }
            if (state & 0x0004) != 0 {
                depressed |= mod_bit(st.ctrl_idx);
            }
            if (state & 0x0008) != 0 {
                depressed |= mod_bit(st.mod1_idx);
            }
            if (state & 0x0010) != 0 {
                locked |= mod_bit(st.mod2_idx);
            }
            if (state & 0x0020) != 0 {
                depressed |= mod_bit(st.mod3_idx);
            }
            if (state & 0x0040) != 0 {
                depressed |= mod_bit(st.mod4_idx);
            }
            if (state & 0x0080) != 0 {
                depressed |= mod_bit(st.mod5_idx);
            }
            let group = ((state >> 13) & 0x03) as u32;
            // SAFETY: `st.xkb_state` is non-null and valid while `st` is borrowed.
            unsafe {
                xkb::xkb_state_update_mask(st.xkb_state, depressed, 0, locked, 0, 0, group);
                let sym = xkb::xkb_state_key_get_one_sym(st.xkb_state, keycode as u32);
                if sym != xkb::XKB_KEY_NO_SYMBOL {
                    return sym;
                }
            }
        }
        0
    }

    fn on_popup_update(&self, update: &PanelUpdate, caret: CaretRect) {
        let Some(pc) = &self.popup_controller else {
            return;
        };
        let (lang, trad, icon) = self.app.with_core_mut(|c| {
            let l = c.language();
            (l, is_chinese(l) && c.alternate(), c.icon())
        });
        pc.show_update(
            PopupBackend::X11,
            update,
            lang,
            self.app.ui_language(),
            trad,
            &icon,
            caret,
        );
    }

    fn on_popup_reposition(&self, caret: CaretRect) {
        if let Some(pc) = &self.popup_controller {
            pc.reposition_x11(caret);
        }
    }

    fn on_popup_hide(&self) {
        if let Some(pc) = &self.popup_controller {
            pc.hide(true);
        }
    }

    fn on_popup_hide_notice(&self) {
        if let Some(pc) = &self.popup_controller {
            pc.hide_notice();
        }
    }
}

impl Drop for XimServer {
    fn drop(&mut self) {
        self.stop();
    }
}
