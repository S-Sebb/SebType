//! XCB event loop dispatching, XIM selection/XCONNECT handshake, and property-chunk transport.

use std::ffi::{c_char, c_int, c_void};
use std::ptr;

use crate::ffi::libc_sys;
use crate::ffi::systemd::{
    sd_event_add_defer, sd_event_source, sd_event_source_set_enabled, SD_EVENT_ONESHOT,
};
use crate::ffi::xcb;
use crate::xim_server::live::{ClientConn, XcbBox, XimServer};
use crate::xim_server::xim;

impl XimServer {
    fn dispatch_event(&self, ev: *mut xcb::xcb_generic_event_t) {
        // SAFETY: `ev` is a non-null libxcb event struct polled from our connection.
        let ty = unsafe { (*ev).response_type & !0x80 };
        match ty {
            xcb::XCB_SELECTION_REQUEST => {
                // SAFETY: Event type `XCB_SELECTION_REQUEST` matches `xcb_selection_request_event_t`.
                self.handle_selection_request(unsafe {
                    &*(ev as *const xcb::xcb_selection_request_event_t)
                });
            }
            xcb::XCB_CLIENT_MESSAGE => {
                // SAFETY: Event type `XCB_CLIENT_MESSAGE` matches `xcb_client_message_event_t`.
                self.handle_client_message(unsafe {
                    &*(ev as *const xcb::xcb_client_message_event_t)
                });
            }
            xcb::XCB_DESTROY_NOTIFY => {
                // SAFETY: Event type `XCB_DESTROY_NOTIFY` matches `xcb_destroy_notify_event_t`.
                self.handle_destroy_notify(unsafe {
                    &*(ev as *const xcb::xcb_destroy_notify_event_t)
                });
            }
            xcb::XCB_MAPPING_NOTIFY => {
                // SAFETY: Event type `XCB_MAPPING_NOTIFY` matches `xcb_mapping_notify_event_t`.
                let mn = unsafe { &*(ev as *const xcb::xcb_mapping_notify_event_t) };
                if mn.request == xcb::XCB_MAPPING_KEYBOARD
                    || mn.request == xcb::XCB_MAPPING_MODIFIER
                {
                    self.reload_keymap();
                }
            }
            xcb::XCB_PROPERTY_NOTIFY => {
                // SAFETY: Event type `XCB_PROPERTY_NOTIFY` matches `xcb_property_notify_event_t`.
                let pn = unsafe { &*(ev as *const xcb::xcb_property_notify_event_t) };
                let (root, atom_xkb) = {
                    let st = self.state.borrow();
                    // SAFETY: `st.screen` is valid when non-null.
                    let r = if st.screen.is_null() {
                        0
                    } else {
                        unsafe { (*st.screen).root }
                    };
                    (r, st.atom_xkb_rules_names)
                };
                if root != 0
                    && pn.window == root
                    && atom_xkb != xcb::XCB_ATOM_NONE
                    && pn.atom == atom_xkb
                {
                    self.reload_keymap();
                }
            }
            _ => {}
        }
    }

    fn handle_selection_request(&self, req: &xcb::xcb_selection_request_event_t) {
        let (conn, atom_server, atom_locales, atom_transport, atom_targets) = {
            let st = self.state.borrow();
            (
                st.conn,
                st.atom_server,
                st.atom_locales,
                st.atom_transport,
                st.atom_targets,
            )
        };
        if conn.is_null() || req.selection != atom_server {
            return;
        }
        let mut prop = if req.property != xcb::XCB_ATOM_NONE {
            req.property
        } else {
            req.target
        };
        if req.target == atom_locales {
            let reply = xim::build_locales_reply("");
            // SAFETY: `conn` is live and `reply` bytes remain valid for the duration of the call.
            unsafe {
                xcb::xcb_change_property(
                    conn,
                    xcb::XCB_PROP_MODE_REPLACE,
                    req.requestor,
                    prop,
                    req.target,
                    8,
                    reply.len() as u32,
                    reply.as_ptr() as *const c_void,
                );
            }
        } else if req.target == atom_transport {
            let transport = b"@transport=X/";
            // SAFETY: `conn` is live and `transport` is a static byte slice.
            unsafe {
                xcb::xcb_change_property(
                    conn,
                    xcb::XCB_PROP_MODE_REPLACE,
                    req.requestor,
                    prop,
                    req.target,
                    8,
                    transport.len() as u32,
                    transport.as_ptr() as *const c_void,
                );
            }
        } else if req.target == atom_targets {
            let targets = [atom_targets, atom_locales, atom_transport];
            // SAFETY: `conn` is live and `targets` is a 3-element `xcb_atom_t` array.
            unsafe {
                xcb::xcb_change_property(
                    conn,
                    xcb::XCB_PROP_MODE_REPLACE,
                    req.requestor,
                    prop,
                    xcb::XCB_ATOM_ATOM,
                    32,
                    3,
                    targets.as_ptr() as *const c_void,
                );
            }
        } else {
            prop = xcb::XCB_ATOM_NONE;
        }

        let notify = xcb::xcb_selection_notify_event_t {
            response_type: xcb::XCB_SELECTION_NOTIFY,
            pad0: 0,
            sequence: 0,
            time: req.time,
            requestor: req.requestor,
            selection: req.selection,
            target: req.target,
            property: prop,
        };
        // SAFETY: `notify` fits in the 32-byte X11 event buffer passed to `xcb_send_event`.
        unsafe {
            let mut raw = [0u8; 32];
            ptr::copy_nonoverlapping(
                (&notify as *const xcb::xcb_selection_notify_event_t) as *const u8,
                raw.as_mut_ptr(),
                std::mem::size_of::<xcb::xcb_selection_notify_event_t>(),
            );
            xcb::xcb_send_event(
                conn,
                0,
                req.requestor,
                xcb::XCB_EVENT_MASK_NO_EVENT,
                raw.as_ptr() as *const c_char,
            );
            xcb::xcb_flush(conn);
        }
    }

    fn handle_client_message(&self, cm: &xcb::xcb_client_message_event_t) {
        let (conn, atom_xconnect, atom_protocol, atom_more_data) = {
            let st = self.state.borrow();
            (
                st.conn,
                st.atom_xconnect,
                st.atom_protocol,
                st.atom_more_data,
            )
        };
        if conn.is_null() {
            return;
        }
        if cm.type_ == atom_xconnect {
            self.handle_xconnect(cm);
        } else if cm.type_ == atom_protocol {
            self.handle_protocol_message(cm, false);
        } else if cm.type_ == atom_more_data {
            self.handle_protocol_message(cm, true);
        }
    }

    fn handle_xconnect(&self, cm: &xcb::xcb_client_message_event_t) {
        if cm.format != 32 {
            return;
        }
        let (conn, screen, atom_xconnect) = {
            let st = self.state.borrow();
            (st.conn, st.screen, st.atom_xconnect)
        };
        if conn.is_null() || screen.is_null() {
            return;
        }
        // SAFETY: `cm.format == 32` guarantees `data.data32` is the active union representation.
        let data32 = unsafe { cm.data.data32 };
        let client_comm_win = data32[0];
        if client_comm_win == xcb::XCB_NONE {
            return;
        }

        let old_id = self
            .state
            .borrow()
            .client_by_client_win
            .get(&client_comm_win)
            .copied();
        if let Some(old_id) = old_id {
            self.protocol.remove_client(old_id);
            self.destroy_client_conn(old_id);
        }

        // SAFETY: `conn` and `screen` are live XCB handles.
        let server_comm_win = unsafe { xcb::xcb_generate_id(conn) };
        // SAFETY: `screen` is a non-null root screen owned by `conn`.
        let root = unsafe { (*screen).root };
        let cw_vals: [u32; 1] = [1];
        let client_mask: [u32; 1] = [xcb::XCB_EVENT_MASK_STRUCTURE_NOTIFY];
        // SAFETY: Creating per-client server communication window and watching client destruction.
        unsafe {
            xcb::xcb_create_window(
                conn,
                xcb::XCB_COPY_FROM_PARENT,
                server_comm_win,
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
                client_comm_win,
                xcb::XCB_CW_EVENT_MASK,
                client_mask.as_ptr() as *const c_void,
            );
        }

        let cid = {
            let mut st = self.state.borrow_mut();
            let mut cid = st.next_client_id;
            st.next_client_id = st.next_client_id.wrapping_add(1);
            if cid == 0 {
                cid = st.next_client_id;
                st.next_client_id = st.next_client_id.wrapping_add(1);
            }
            st.clients_by_id.insert(
                cid,
                ClientConn {
                    _client_id: cid,
                    client_comm_win,
                    server_comm_win,
                    rx_buffer: Vec::new(),
                    discard_until_final_chunk: false,
                },
            );
            st.client_by_server_win.insert(server_comm_win, cid);
            st.client_by_client_win.insert(client_comm_win, cid);
            cid
        };
        self.protocol.add_client(cid);

        let client_major = data32[1];
        let client_minor = data32[2];
        let reply_minor = if client_major == 0 && client_minor >= 2 {
            2
        } else {
            0
        };
        let reply = xcb::xcb_client_message_event_t {
            response_type: xcb::XCB_CLIENT_MESSAGE,
            format: 32,
            sequence: 0,
            window: client_comm_win,
            type_: atom_xconnect,
            data: xcb::xcb_client_message_data_t {
                data32: [server_comm_win, 0, reply_minor, 0, 0],
            },
        };
        // SAFETY: `conn` is live and `reply` is a 32-byte XCB client message event.
        unsafe {
            xcb::xcb_send_event(
                conn,
                0,
                client_comm_win,
                xcb::XCB_EVENT_MASK_NO_EVENT,
                (&reply as *const xcb::xcb_client_message_event_t) as *const c_char,
            );
            xcb::xcb_flush(conn);
        }
    }

    fn handle_protocol_message(&self, cm: &xcb::xcb_client_message_event_t, more_data: bool) {
        let (cid, conn) = {
            let st = self.state.borrow();
            let Some(&cid) = st.client_by_server_win.get(&cm.window) else {
                return;
            };
            (cid, st.conn)
        };

        let mut need_drain = false;
        if cm.format == 8 {
            // SAFETY: `cm.format == 8` guarantees `data.data8` is the active union variant.
            let data8 = unsafe { cm.data.data8 };
            let mut st = self.state.borrow_mut();
            let Some(cc) = st.clients_by_id.get_mut(&cid) else {
                return;
            };
            if !cc.discard_until_final_chunk {
                if cc.rx_buffer.len() + 20 > xim::MAX_PACKET_BYTES {
                    cc.rx_buffer.clear();
                    cc.discard_until_final_chunk = true;
                } else {
                    cc.rx_buffer.extend_from_slice(&data8);
                }
            }
        } else if cm.format == 32 {
            // SAFETY: `cm.format == 32` guarantees `data.data32` is the active union variant.
            let data32 = unsafe { cm.data.data32 };
            let byte_len = data32[0] as usize;
            let prop_atom = data32[1];
            let (discard, rx_len) = {
                let st = self.state.borrow();
                let Some(cc) = st.clients_by_id.get(&cid) else {
                    return;
                };
                (cc.discard_until_final_chunk, cc.rx_buffer.len())
            };
            if prop_atom == xcb::XCB_ATOM_NONE {
                if let Some(cc) = self.state.borrow_mut().clients_by_id.get_mut(&cid) {
                    cc.rx_buffer.clear();
                    cc.discard_until_final_chunk = true;
                }
            } else if discard
                || byte_len == 0
                || byte_len > xim::MAX_PACKET_BYTES
                || rx_len + byte_len > xim::MAX_PACKET_BYTES
            {
                // SAFETY: `conn` is live; dropping oversized/discarded transport property.
                unsafe { xcb::xcb_delete_property(conn, cm.window, prop_atom) };
                if let Some(cc) = self.state.borrow_mut().clients_by_id.get_mut(&cid) {
                    cc.rx_buffer.clear();
                    cc.discard_until_final_chunk = true;
                }
            } else {
                const CHUNK_LONGS: u32 = 16384;
                let mut long_offset: u32 = 0;
                let mut failed = false;
                let mut acc: Vec<u8> = Vec::with_capacity(byte_len);
                loop {
                    // SAFETY: `conn` is live; `XcbBox` owns and frees the property reply.
                    let reply_opt = unsafe {
                        let cookie = xcb::xcb_get_property(
                            conn,
                            0,
                            cm.window,
                            prop_atom,
                            xcb::XCB_ATOM_ANY,
                            long_offset,
                            CHUNK_LONGS,
                        );
                        XcbBox::from_raw(xcb::xcb_get_property_reply(conn, cookie, ptr::null_mut()))
                    };
                    let Some(reply) = reply_opt else {
                        failed = true;
                        break;
                    };
                    // SAFETY: `reply` is a valid non-null `xcb_get_property_reply_t`.
                    let (prop_bytes, bytes_after) = unsafe {
                        let pb = xcb::xcb_get_property_value_length(reply.as_ptr());
                        let ba = reply.bytes_after;
                        if pb > 0 {
                            let n = pb as usize;
                            if rx_len + acc.len() + n > xim::MAX_PACKET_BYTES {
                                failed = true;
                            } else {
                                let p = xcb::xcb_get_property_value(reply.as_ptr()) as *const u8;
                                acc.extend_from_slice(std::slice::from_raw_parts(p, n));
                                long_offset += n.div_ceil(4) as u32;
                            }
                        }
                        (pb, ba)
                    };
                    if failed || bytes_after == 0 || prop_bytes <= 0 {
                        break;
                    }
                }
                // SAFETY: `conn` is live; deleting consumed transport property.
                unsafe { xcb::xcb_delete_property(conn, cm.window, prop_atom) };
                need_drain = true;
                if let Some(cc) = self.state.borrow_mut().clients_by_id.get_mut(&cid) {
                    if failed {
                        cc.rx_buffer.clear();
                        cc.discard_until_final_chunk = true;
                    } else {
                        cc.rx_buffer.extend_from_slice(&acc);
                    }
                }
            }
        } else {
            return;
        }

        if need_drain {
            self.schedule_drain_queued_events();
        }

        if !more_data {
            let packet_opt = {
                let mut st = self.state.borrow_mut();
                let Some(cc) = st.clients_by_id.get_mut(&cid) else {
                    return;
                };
                if cc.discard_until_final_chunk {
                    cc.discard_until_final_chunk = false;
                    cc.rx_buffer.clear();
                    None
                } else {
                    Some(std::mem::take(&mut cc.rx_buffer))
                }
            };
            if let Some(packet) = packet_opt {
                self.protocol.handle_packet(cid, &packet);
            }
        }
    }

    fn handle_destroy_notify(&self, dn: &xcb::xcb_destroy_notify_event_t) {
        let cid = self
            .state
            .borrow()
            .client_by_client_win
            .get(&dn.window)
            .copied();
        if let Some(cid) = cid {
            self.protocol.remove_client(cid);
            self.destroy_client_conn(cid);
        }
    }

    pub(super) fn schedule_drain_queued_events(&self) {
        let mut st = self.state.borrow_mut();
        if self.event.is_null() || st.conn.is_null() {
            return;
        }
        if st.drain_defer.is_null() {
            let mut src = ptr::null_mut();
            // SAFETY: `self.event` is live and `disconnect_x11` unrefs `drain_defer` before drop.
            unsafe {
                sd_event_add_defer(
                    self.event,
                    &mut src,
                    Some(Self::on_drain_defer),
                    (self as *const Self) as *mut c_void,
                );
            }
            st.drain_defer = src;
        } else {
            // SAFETY: `st.drain_defer` is a live `sd_event_source*`.
            unsafe {
                sd_event_source_set_enabled(st.drain_defer, SD_EVENT_ONESHOT);
            }
        }
    }

    fn drain_queued_events(&self) {
        loop {
            let conn = self.state.borrow().conn;
            if conn.is_null() {
                break;
            }
            // SAFETY: `conn` is live; `XcbBox` frees the polled event after dispatch.
            let Some(ev) = (unsafe { XcbBox::from_raw(xcb::xcb_poll_for_queued_event(conn)) })
            else {
                break;
            };
            self.dispatch_event(ev.as_ptr());
        }
    }

    fn handle_xcb_events(&self) {
        loop {
            let conn = self.state.borrow().conn;
            if conn.is_null() {
                break;
            }
            // SAFETY: `conn` is live; `XcbBox` frees the polled event after dispatch.
            let Some(ev) = (unsafe { XcbBox::from_raw(xcb::xcb_poll_for_event(conn)) }) else {
                break;
            };
            self.dispatch_event(ev.as_ptr());
        }
        let conn = self.state.borrow().conn;
        // SAFETY: `conn` is checked non-null before inspecting error status.
        if !conn.is_null() && unsafe { xcb::xcb_connection_has_error(conn) != 0 } {
            self.handle_disconnect();
        }
    }

    pub(super) unsafe extern "C" fn on_xcb_io(
        _: *mut sd_event_source,
        _: c_int,
        revents: u32,
        userdata: *mut c_void,
    ) -> c_int {
        // SAFETY: `userdata` is the live `XimServer` whose `disconnect_x11` unrefs `io_source`.
        let this = unsafe { &*(userdata as *const Self) };
        if (revents & (libc_sys::EPOLLHUP | libc_sys::EPOLLERR)) != 0 {
            this.handle_disconnect();
            return 0;
        }
        this.handle_xcb_events();
        0
    }

    unsafe extern "C" fn on_drain_defer(_: *mut sd_event_source, userdata: *mut c_void) -> c_int {
        // SAFETY: `userdata` is the live `XimServer` whose `disconnect_x11` unrefs `drain_defer`.
        let this = unsafe { &*(userdata as *const Self) };
        this.drain_queued_events();
        let conn = this.state.borrow().conn;
        // SAFETY: `conn` is checked non-null before inspecting error status.
        if !conn.is_null() && unsafe { xcb::xcb_connection_has_error(conn) != 0 } {
            this.handle_disconnect();
        }
        0
    }

    pub(super) unsafe extern "C" fn on_reconnect_timeout(
        _: *mut sd_event_source,
        _: u64,
        userdata: *mut c_void,
    ) -> c_int {
        // SAFETY: `userdata` is the live `XimServer` whose `stop()` unrefs `reconnect_timer`.
        let this = unsafe { &*(userdata as *const Self) };
        if !this.state.borrow().started || this.connected() {
            return 0;
        }
        if !this.connect_x11() {
            this.schedule_reconnect();
        }
        0
    }
}
