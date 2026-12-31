//! XIM protocol packet dispatch and IC attribute parsing for [`XimProtocol`].

use std::collections::HashMap;
use std::rc::Rc;

use sebtype_core::Key;

use crate::app::FrontendSink;
use crate::xim_server::session::{InputContext, InputMethod, SyncReplyGuard, XimProtocol};
use crate::xim_server::xim::{self, append_attr_spec_list, write_attribute, IC_ATTRS, IM_ATTRS};

impl XimProtocol {
    pub fn handle_packet(self: &Rc<Self>, client_id: u32, raw_packet: &[u8]) {
        if raw_packet.len() < 4 {
            return;
        }
        let major = raw_packet[0];

        let (order, connected) = {
            let mut st = self.state.borrow_mut();
            let Some(client) = st.clients.get_mut(&client_id) else {
                return;
            };
            if major == xim::OP_CONNECT {
                if raw_packet.len() < 8 {
                    return;
                }
                match raw_packet[4] {
                    0x42 => client.byte_order = xim::ByteOrder::Big,
                    0x6c => client.byte_order = xim::ByteOrder::Little,
                    _ => return,
                }
            }
            (client.byte_order, client.connected)
        };

        let length_units = match order {
            xim::ByteOrder::Big => u16::from_be_bytes([raw_packet[2], raw_packet[3]]),
            xim::ByteOrder::Little => u16::from_le_bytes([raw_packet[2], raw_packet[3]]),
        };
        let payload_bytes = (length_units as usize) * 4;
        if 4 + payload_bytes > raw_packet.len() {
            if major == xim::OP_FORWARD_EVENT && raw_packet.len() >= 10 {
                let mut tr = xim::WireReader::new(&raw_packet[4..10], order);
                if let (Some(imid), Some(icid), Some(flag)) =
                    (tr.read_u16(), tr.read_u16(), tr.read_u16())
                {
                    let _sync_guard = SyncReplyGuard {
                        proto: self,
                        client_id,
                        imid,
                        icid,
                        active: (flag & xim::FORWARD_FLAG_SYNCHRONOUS) != 0,
                    };
                    if connected {
                        self.send_error(
                            client_id,
                            order,
                            imid,
                            icid,
                            xim::ERROR_BAD_PROTOCOL,
                            "truncated XIM_FORWARD_EVENT",
                        );
                    }
                    return;
                }
            }
            if connected {
                self.send_error(
                    client_id,
                    order,
                    0,
                    0,
                    xim::ERROR_BAD_PROTOCOL,
                    "truncated packet",
                );
            }
            return;
        }

        let mut reader = xim::WireReader::new(&raw_packet[4..4 + payload_bytes], order);
        match major {
            xim::OP_CONNECT => self.handle_connect(client_id, order, &mut reader),
            xim::OP_DISCONNECT => self.handle_disconnect(client_id, order),
            xim::OP_OPEN => self.handle_open(client_id, order, &mut reader),
            xim::OP_CLOSE => self.handle_close(client_id, order, &mut reader),
            xim::OP_TRIGGER_NOTIFY => self.handle_trigger_notify(client_id, order, &mut reader),
            xim::OP_ENCODING_NEGOTIATION => {
                self.handle_encoding_negotiation(client_id, order, &mut reader)
            }
            xim::OP_QUERY_EXTENSION => self.handle_query_extension(client_id, order, &mut reader),
            xim::OP_GET_IM_VALUES => self.handle_get_im_values(client_id, order, &mut reader),
            xim::OP_CREATE_IC => self.handle_create_ic(client_id, order, &mut reader),
            xim::OP_DESTROY_IC => self.handle_destroy_ic(client_id, order, &mut reader),
            xim::OP_SET_IC_VALUES => self.handle_set_ic_values(client_id, order, &mut reader),
            xim::OP_GET_IC_VALUES => self.handle_get_ic_values(client_id, order, &mut reader),
            xim::OP_SET_IC_FOCUS => self.handle_set_ic_focus(client_id, &mut reader),
            xim::OP_UNSET_IC_FOCUS => self.handle_unset_ic_focus(client_id, &mut reader),
            xim::OP_FORWARD_EVENT => self.handle_forward_event(client_id, order, &mut reader),
            xim::OP_SYNC => self.handle_sync(client_id, &mut reader),
            xim::OP_SYNC_REPLY => {}
            xim::OP_RESET_IC => self.handle_reset_ic(client_id, order, &mut reader),
            _ => {
                if connected {
                    self.send_error(
                        client_id,
                        order,
                        0,
                        0,
                        xim::ERROR_BAD_PROTOCOL,
                        "unsupported opcode",
                    );
                }
            }
        }
    }

    fn handle_connect(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        if reader.read_u8().is_none()
            || reader.read_u8().is_none()
            || reader.read_u16().is_none()
            || reader.read_u16().is_none()
            || reader.read_u16().is_none()
        {
            return;
        }
        if let Some(c) = self.state.borrow_mut().clients.get_mut(&client_id) {
            c.connected = true;
        }
        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(1);
            w.write_u16(0);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_CONNECT_REPLY, 0));
        }
    }

    fn handle_disconnect(self: &Rc<Self>, client_id: u32, order: xim::ByteOrder) {
        if let Some(sink) = self.sink() {
            let w = xim::WireWriter::new(order);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_DISCONNECT_REPLY, 0));
        }
        self.remove_client(client_id);
        if let Some(sink) = self.sink() {
            sink.close_client(client_id);
        }
    }

    fn handle_open(&self, client_id: u32, order: xim::ByteOrder, reader: &mut xim::WireReader<'_>) {
        let Some(locale) = reader.read_str8() else {
            self.send_error(
                client_id,
                order,
                0,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "malformed XIM_OPEN",
            );
            return;
        };
        let imid = {
            let mut st = self.state.borrow_mut();
            let Some(client) = st.clients.get_mut(&client_id) else {
                return;
            };
            if client.ims.len() >= 65534 {
                drop(st);
                self.send_error(
                    client_id,
                    order,
                    0,
                    0,
                    xim::ERROR_BAD_SOMETHING,
                    "too many open IMs",
                );
                return;
            }
            let mut id = client.next_im_id;
            client.next_im_id = client.next_im_id.wrapping_add(1);
            if id == 0 {
                id = client.next_im_id;
                client.next_im_id = client.next_im_id.wrapping_add(1);
            }
            while client.ims.contains_key(&id) {
                id = client.next_im_id;
                client.next_im_id = client.next_im_id.wrapping_add(1);
                if id == 0 {
                    id = client.next_im_id;
                    client.next_im_id = client.next_im_id.wrapping_add(1);
                }
            }
            client.ims.insert(
                id,
                InputMethod {
                    imid: id,
                    _locale: locale,
                    encoding: xim::TextEncoding::CompoundText,
                    next_ic_id: 1,
                    ics: HashMap::new(),
                },
            );
            id
        };

        if let Some(sink) = self.sink() {
            let mut im_attrs = xim::WireWriter::new(order);
            append_attr_spec_list(&mut im_attrs, IM_ATTRS);
            let mut ic_attrs = xim::WireWriter::new(order);
            append_attr_spec_list(&mut ic_attrs, IC_ATTRS);

            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(im_attrs.size() as u16);
            w.write_bytes(im_attrs.bytes());
            w.write_u16(ic_attrs.size() as u16);
            w.write_u16(0);
            w.write_bytes(ic_attrs.bytes());
            sink.send_packet(client_id, &w.finish_packet(xim::OP_OPEN_REPLY, 0));
        }
    }

    fn handle_close(
        self: &Rc<Self>,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        let Some(imid) = reader.read_u16() else {
            self.send_error(
                client_id,
                order,
                0,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "malformed XIM_CLOSE",
            );
            return;
        };
        let was_focused = {
            let st = self.state.borrow();
            st.focused_client_id == client_id && st.focused_im_id == imid
        };
        if was_focused {
            self.unfocus_current(false);
        }
        let to_forget: Vec<String> = {
            let mut st = self.state.borrow_mut();
            st.clients
                .get_mut(&client_id)
                .and_then(|c| c.ims.remove(&imid))
                .map(|im| {
                    im.ics
                        .into_values()
                        .filter(|ic| !ic.named_app && !ic.program.is_empty())
                        .map(|ic| ic.program)
                        .collect()
                })
                .unwrap_or_default()
        };
        for prog in to_forget {
            self.app.forget_app(&prog);
        }
        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(0);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_CLOSE_REPLY, 0));
        }
    }

    fn handle_trigger_notify(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        let (Some(imid), Some(icid)) = (reader.read_u16(), reader.read_u16()) else {
            return;
        };
        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(icid);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_TRIGGER_NOTIFY_REPLY, 0));
        }
    }

    fn handle_encoding_negotiation(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        let (Some(imid), Some(names_len)) = (reader.read_u16(), reader.read_u16()) else {
            self.send_error(
                client_id,
                order,
                0,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "malformed XIM_ENCODING_NEGOTIATION",
            );
            return;
        };
        let Some(names_span) = reader.read_bytes(names_len as usize) else {
            self.send_error(
                client_id,
                order,
                imid,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "truncated encoding list",
            );
            return;
        };

        let mut utf8_idx: Option<i16> = None;
        let mut ct_idx: Option<i16> = None;
        let mut nr = xim::WireReader::new(names_span, order);
        let mut idx: usize = 0;
        while nr.remaining() > 0 {
            let Some(enc) = nr.read_str8() else { break };
            if let Ok(wire_idx) = i16::try_from(idx) {
                if enc == "UTF8_STRING" && utf8_idx.is_none() {
                    utf8_idx = Some(wire_idx);
                } else if enc == "COMPOUND_TEXT" && ct_idx.is_none() {
                    ct_idx = Some(wire_idx);
                }
            }
            idx += 1;
        }

        let (encoding, chosen_idx) = match (utf8_idx, ct_idx) {
            (Some(i), _) => (xim::TextEncoding::Utf8String, i),
            (None, Some(i)) => (xim::TextEncoding::CompoundText, i),
            (None, None) => (xim::TextEncoding::CompoundText, -1),
        };

        let found = {
            let mut st = self.state.borrow_mut();
            if let Some(im) = st
                .clients
                .get_mut(&client_id)
                .and_then(|c| c.ims.get_mut(&imid))
            {
                im.encoding = encoding;
                true
            } else {
                false
            }
        };
        if !found {
            self.send_error(
                client_id,
                order,
                imid,
                0,
                xim::ERROR_BAD_SOMETHING,
                "unknown imid",
            );
            return;
        }

        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(0);
            w.write_i16(chosen_idx);
            w.write_u16(0);
            sink.send_packet(
                client_id,
                &w.finish_packet(xim::OP_ENCODING_NEGOTIATION_REPLY, 0),
            );
        }
    }

    fn handle_query_extension(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        let (Some(imid), Some(_ext_len)) = (reader.read_u16(), reader.read_u16()) else {
            self.send_error(
                client_id,
                order,
                0,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "malformed XIM_QUERY_EXTENSION",
            );
            return;
        };
        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(0);
            sink.send_packet(
                client_id,
                &w.finish_packet(xim::OP_QUERY_EXTENSION_REPLY, 0),
            );
        }
    }

    fn handle_get_im_values(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        let (Some(imid), Some(ids_len)) = (reader.read_u16(), reader.read_u16()) else {
            self.send_error(
                client_id,
                order,
                0,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "malformed XIM_GET_IM_VALUES",
            );
            return;
        };
        let Some(ids_span) = reader.read_bytes(ids_len as usize) else {
            self.send_error(
                client_id,
                order,
                imid,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "truncated im attribute ids",
            );
            return;
        };
        let exists = self
            .state
            .borrow()
            .clients
            .get(&client_id)
            .map(|c| c.ims.contains_key(&imid))
            .unwrap_or(false);
        if !exists {
            self.send_error(
                client_id,
                order,
                imid,
                0,
                xim::ERROR_BAD_SOMETHING,
                "unknown imid",
            );
            return;
        }

        let mut attrs = xim::WireWriter::new(order);
        let mut ir = xim::WireReader::new(ids_span, order);
        while ir.remaining() >= 2 {
            let Some(attr_id) = ir.read_u16() else { break };
            if attr_id == xim::IM_ATTR_QUERY_INPUT_STYLE {
                const STYLES: &[u32] = &[
                    xim::STYLE_PREEDIT_POSITION | xim::STYLE_STATUS_NOTHING,
                    xim::STYLE_PREEDIT_POSITION | xim::STYLE_STATUS_NONE,
                    xim::STYLE_PREEDIT_NOTHING | xim::STYLE_STATUS_NOTHING,
                    xim::STYLE_PREEDIT_NOTHING | xim::STYLE_STATUS_NONE,
                    xim::STYLE_PREEDIT_NONE | xim::STYLE_STATUS_NONE,
                ];
                let mut val = xim::WireWriter::new(order);
                val.write_u16(STYLES.len() as u16);
                val.write_u16(0);
                for &st in STYLES {
                    val.write_u32(st);
                }
                write_attribute(&mut attrs, xim::IM_ATTR_QUERY_INPUT_STYLE, val.bytes());
            }
        }

        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(attrs.size() as u16);
            w.write_bytes(attrs.bytes());
            sink.send_packet(client_id, &w.finish_packet(xim::OP_GET_IM_VALUES_REPLY, 0));
        }
    }

    fn parse_ic_attributes(
        reader: &mut xim::WireReader<'_>,
        ic: &mut InputContext,
        spot_changed: &mut bool,
        window_changed: &mut bool,
        depth: i32,
    ) {
        if depth > 4 {
            return;
        }
        while reader.remaining() >= 4 {
            let (Some(attr_id), Some(val_len)) = (reader.read_u16(), reader.read_u16()) else {
                break;
            };
            let Some(val_bytes) = reader.read_bytes(val_len as usize) else {
                break;
            };
            let _ = reader.skip(xim::pad4(val_len as usize));
            let mut vr = xim::WireReader::new(val_bytes, reader.order());
            match attr_id {
                xim::IC_ATTR_INPUT_STYLE => {
                    if let Some(v) = vr.read_u32() {
                        ic.input_style = v;
                    }
                }
                xim::IC_ATTR_CLIENT_WINDOW => {
                    if let Some(v) = vr.read_u32() {
                        if v != ic.client_window {
                            ic.client_window = v;
                            *window_changed = true;
                        }
                    }
                }
                xim::IC_ATTR_FOCUS_WINDOW => {
                    if let Some(v) = vr.read_u32() {
                        if v != ic.focus_window {
                            ic.focus_window = v;
                            *window_changed = true;
                        }
                    }
                }
                xim::IC_ATTR_PREEDIT_ATTRIBUTES | xim::IC_ATTR_STATUS_ATTRIBUTES => {
                    Self::parse_ic_attributes(&mut vr, ic, spot_changed, window_changed, depth + 1);
                }
                xim::IC_ATTR_SPOT_LOCATION => {
                    if let (Some(x), Some(y)) = (vr.read_i16(), vr.read_i16()) {
                        if !ic.has_spot || ic.spot_x != x || ic.spot_y != y {
                            ic.has_spot = true;
                            ic.spot_x = x;
                            ic.spot_y = y;
                            *spot_changed = true;
                        }
                    }
                }
                xim::IC_ATTR_AREA => {
                    if let (Some(x), Some(y), Some(w), Some(h)) =
                        (vr.read_i16(), vr.read_i16(), vr.read_u16(), vr.read_u16())
                    {
                        ic.area_x = x;
                        ic.area_y = y;
                        ic.area_w = w;
                        ic.area_h = h;
                    }
                }
                xim::IC_ATTR_FOREGROUND => {
                    if let Some(v) = vr.read_u32() {
                        ic.foreground = v;
                    }
                }
                xim::IC_ATTR_BACKGROUND => {
                    if let Some(v) = vr.read_u32() {
                        ic.background = v;
                    }
                }
                xim::IC_ATTR_LINE_SPACE => {
                    if let Some(v) = vr.read_u32() {
                        ic.line_space = v;
                    }
                }
                _ => {}
            }
        }
    }

    fn handle_create_ic(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        let (Some(imid), Some(attrs_len)) = (reader.read_u16(), reader.read_u16()) else {
            self.send_error(
                client_id,
                order,
                0,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "malformed XIM_CREATE_IC",
            );
            return;
        };
        let Some(attrs_span) = reader.read_bytes(attrs_len as usize) else {
            self.send_error(
                client_id,
                order,
                imid,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "truncated ic attributes",
            );
            return;
        };

        let icid = {
            let mut st = self.state.borrow_mut();
            let Some(im) = st
                .clients
                .get_mut(&client_id)
                .and_then(|c| c.ims.get_mut(&imid))
            else {
                drop(st);
                self.send_error(
                    client_id,
                    order,
                    imid,
                    0,
                    xim::ERROR_BAD_SOMETHING,
                    "unknown imid",
                );
                return;
            };
            if im.ics.len() >= 65534 {
                drop(st);
                self.send_error(
                    client_id,
                    order,
                    imid,
                    0,
                    xim::ERROR_BAD_SOMETHING,
                    "too many open ICs",
                );
                return;
            }
            let mut id = im.next_ic_id;
            im.next_ic_id = im.next_ic_id.wrapping_add(1);
            if id == 0 {
                id = im.next_ic_id;
                im.next_ic_id = im.next_ic_id.wrapping_add(1);
            }
            while im.ics.contains_key(&id) {
                id = im.next_ic_id;
                im.next_ic_id = im.next_ic_id.wrapping_add(1);
                if id == 0 {
                    id = im.next_ic_id;
                    im.next_ic_id = im.next_ic_id.wrapping_add(1);
                }
            }
            id
        };

        let mut ic = InputContext::new(imid, icid);
        let mut spot_changed = false;
        let mut window_changed = false;
        let mut ar = xim::WireReader::new(attrs_span, order);
        Self::parse_ic_attributes(&mut ar, &mut ic, &mut spot_changed, &mut window_changed, 0);
        let to_forget = self.resolve_ic_app(client_id, &mut ic);
        if let Some(old) = to_forget {
            self.app.forget_app(&old);
        }

        if let Some(im) = self
            .state
            .borrow_mut()
            .clients
            .get_mut(&client_id)
            .and_then(|c| c.ims.get_mut(&imid))
        {
            im.ics.insert(icid, ic);
        }

        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(icid);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_CREATE_IC_REPLY, 0));
            self.send_set_event_mask(client_id, order, imid, icid);
        }
    }

    fn handle_destroy_ic(
        self: &Rc<Self>,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        let (Some(imid), Some(icid)) = (reader.read_u16(), reader.read_u16()) else {
            self.send_error(
                client_id,
                order,
                0,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "malformed XIM_DESTROY_IC",
            );
            return;
        };
        let was_focused = {
            let st = self.state.borrow();
            st.focused_client_id == client_id
                && st.focused_im_id == imid
                && st.focused_ic_id == icid
        };
        if was_focused {
            self.unfocus_current(false);
        }
        let to_forget = {
            let mut st = self.state.borrow_mut();
            st.clients
                .get_mut(&client_id)
                .and_then(|c| c.ims.get_mut(&imid))
                .and_then(|im| im.ics.remove(&icid))
                .and_then(|ic| {
                    if !ic.named_app && !ic.program.is_empty() {
                        Some(ic.program)
                    } else {
                        None
                    }
                })
        };
        if let Some(prog) = to_forget {
            self.app.forget_app(&prog);
        }
        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(icid);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_DESTROY_IC_REPLY, 0));
        }
    }

    fn handle_set_ic_values(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        let (Some(imid), Some(icid), Some(attrs_len), Some(_unused)) = (
            reader.read_u16(),
            reader.read_u16(),
            reader.read_u16(),
            reader.read_u16(),
        ) else {
            self.send_error(
                client_id,
                order,
                0,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "malformed XIM_SET_IC_VALUES",
            );
            return;
        };
        let Some(attrs_span) = reader.read_bytes(attrs_len as usize) else {
            self.send_error(
                client_id,
                order,
                imid,
                icid,
                xim::ERROR_BAD_PROTOCOL,
                "truncated ic attributes",
            );
            return;
        };

        let mut spot_changed = false;
        let mut window_changed = false;
        let (is_focused, win_info, spot_info) = {
            let mut st = self.state.borrow_mut();
            let is_focused = st.focused_client_id == client_id
                && st.focused_im_id == imid
                && st.focused_ic_id == icid;
            let Some(ic) = st
                .clients
                .get_mut(&client_id)
                .and_then(|c| c.ims.get_mut(&imid))
                .and_then(|im| im.ics.get_mut(&icid))
            else {
                drop(st);
                self.send_error(
                    client_id,
                    order,
                    imid,
                    icid,
                    xim::ERROR_BAD_SOMETHING,
                    "unknown icid",
                );
                return;
            };
            let mut ar = xim::WireReader::new(attrs_span, order);
            Self::parse_ic_attributes(&mut ar, ic, &mut spot_changed, &mut window_changed, 0);
            if window_changed {
                ic.focus_resolve_tried = false;
            }
            let win_info = if window_changed {
                Some((ic.client_window, ic.focus_window))
            } else {
                None
            };
            let spot_info = (
                if ic.focus_window != 0 {
                    ic.focus_window
                } else {
                    ic.client_window
                },
                ic.has_spot,
                ic.spot_x,
                ic.spot_y,
            );
            (is_focused, win_info, spot_info)
        };

        if let Some((cw, fw)) = win_info {
            let resolved = self
                .sink()
                .map(|s| {
                    if cw != 0 || fw != 0 {
                        s.resolve_client_app(cw, fw)
                    } else {
                        String::new()
                    }
                })
                .unwrap_or_default();
            let (old_forget, prog_update) = {
                let mut st = self.state.borrow_mut();
                if let Some(ic) = st
                    .clients
                    .get_mut(&client_id)
                    .and_then(|c| c.ims.get_mut(&imid))
                    .and_then(|im| im.ics.get_mut(&icid))
                {
                    let prev_prog = ic.program.clone();
                    let prev_named = ic.named_app;
                    let old = if !resolved.is_empty() {
                        let o = if !ic.named_app && !ic.program.is_empty() {
                            Some(std::mem::take(&mut ic.program))
                        } else {
                            None
                        };
                        ic.program = resolved;
                        ic.named_app = true;
                        o
                    } else {
                        ic.program = format!("xim-ic-{client_id}-{imid}-{icid}");
                        ic.named_app = false;
                        None
                    };
                    let prog_changed = ic.program != prev_prog;
                    let named_changed = ic.named_app != prev_named;
                    (
                        old,
                        Some((
                            ic.program.clone(),
                            ic.named_app,
                            prog_changed,
                            named_changed,
                        )),
                    )
                } else {
                    (None, None)
                }
            };
            if let Some(old) = old_forget {
                self.app.forget_app(&old);
            }
            if is_focused {
                if let Some((prog, named, prog_changed, named_changed)) = prog_update {
                    if prog_changed {
                        self.app.focus_app(&prog, false);
                    }
                    if prog_changed || named_changed {
                        self.app
                            .with_core_mut(|c| c.set_scope(&prog, named && !prog.is_empty()));
                    }
                }
            }
        }

        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(icid);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_SET_IC_VALUES_REPLY, 0));

            if is_focused && spot_changed && spot_info.1 {
                let caret =
                    sink.resolve_caret_rect(spot_info.0, true, spot_info.2, spot_info.3, false);
                sink.on_popup_reposition(caret);
            }
        }
    }

    fn handle_get_ic_values(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        let (Some(imid), Some(icid), Some(ids_len)) =
            (reader.read_u16(), reader.read_u16(), reader.read_u16())
        else {
            self.send_error(
                client_id,
                order,
                0,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "malformed XIM_GET_IC_VALUES",
            );
            return;
        };
        let Some(ids_span) = reader.read_bytes(ids_len as usize) else {
            self.send_error(
                client_id,
                order,
                imid,
                icid,
                xim::ERROR_BAD_PROTOCOL,
                "truncated ic attribute ids",
            );
            return;
        };

        let mut ids = Vec::new();
        let mut ir = xim::WireReader::new(ids_span, order);
        while ir.remaining() >= 2 {
            if let Some(id) = ir.read_u16() {
                ids.push(id);
            }
        }

        let attrs_bytes = {
            let st = self.state.borrow();
            let Some(ic) = st
                .clients
                .get(&client_id)
                .and_then(|c| c.ims.get(&imid))
                .and_then(|im| im.ics.get(&icid))
            else {
                drop(st);
                self.send_error(
                    client_id,
                    order,
                    imid,
                    icid,
                    xim::ERROR_BAD_SOMETHING,
                    "unknown icid",
                );
                return;
            };

            let append_one = |dst: &mut xim::WireWriter, attr_id: u16| {
                let mut val = xim::WireWriter::new(order);
                match attr_id {
                    xim::IC_ATTR_FILTER_EVENTS => {
                        val.write_u32(xim::X11_KEY_PRESS_MASK | xim::X11_KEY_RELEASE_MASK);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_INPUT_STYLE => {
                        val.write_u32(ic.input_style);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_CLIENT_WINDOW => {
                        val.write_u32(ic.client_window);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_FOCUS_WINDOW => {
                        val.write_u32(ic.focus_window);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_SPOT_LOCATION => {
                        val.write_i16(ic.spot_x);
                        val.write_i16(ic.spot_y);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_AREA | xim::IC_ATTR_AREA_NEEDED => {
                        val.write_i16(ic.area_x);
                        val.write_i16(ic.area_y);
                        val.write_u16(ic.area_w);
                        val.write_u16(ic.area_h);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_FOREGROUND => {
                        val.write_u32(ic.foreground);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_BACKGROUND => {
                        val.write_u32(ic.background);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_LINE_SPACE => {
                        val.write_u32(ic.line_space);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_PREEDIT_STATE => {
                        val.write_u32(xim::PREEDIT_ENABLE);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_RESET_STATE => {
                        val.write_u32(xim::RESET_INITIAL_STATE);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    _ => {}
                }
            };

            let mut attrs = xim::WireWriter::new(order);
            let mut i = 0;
            while i < ids.len() && attrs.size() < 0xf000 {
                let id = ids[i];
                if id == xim::IC_ATTR_PREEDIT_ATTRIBUTES || id == xim::IC_ATTR_STATUS_ATTRIBUTES {
                    let mut nested = xim::WireWriter::new(order);
                    i += 1;
                    while i < ids.len() && ids[i] != xim::IC_ATTR_SEPARATOR_OF_NESTED_LIST {
                        append_one(&mut nested, ids[i]);
                        i += 1;
                    }
                    write_attribute(&mut attrs, id, nested.bytes());
                } else if id != xim::IC_ATTR_SEPARATOR_OF_NESTED_LIST {
                    append_one(&mut attrs, id);
                }
                i += 1;
            }
            attrs.take_bytes()
        };

        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(icid);
            w.write_u16(attrs_bytes.len() as u16);
            w.write_u16(0);
            w.write_bytes(&attrs_bytes);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_GET_IC_VALUES_REPLY, 0));
        }
    }

    fn handle_set_ic_focus(self: &Rc<Self>, client_id: u32, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(icid)) = (reader.read_u16(), reader.read_u16()) else {
            return;
        };
        let exists = self
            .state
            .borrow()
            .clients
            .get(&client_id)
            .and_then(|c| c.ims.get(&imid))
            .map(|im| im.ics.contains_key(&icid))
            .unwrap_or(false);
        if exists {
            self.focus_ic(client_id, imid, icid);
        }
    }

    fn handle_unset_ic_focus(self: &Rc<Self>, client_id: u32, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(icid)) = (reader.read_u16(), reader.read_u16()) else {
            return;
        };
        let is_focused = {
            let st = self.state.borrow();
            st.focused_client_id == client_id
                && st.focused_im_id == imid
                && st.focused_ic_id == icid
        };
        if is_focused {
            self.unfocus_current(true);
        }
    }

    fn handle_forward_event(
        self: &Rc<Self>,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        let (Some(imid), Some(icid), Some(flag), Some(serial)) = (
            reader.read_u16(),
            reader.read_u16(),
            reader.read_u16(),
            reader.read_u16(),
        ) else {
            self.send_error(
                client_id,
                order,
                0,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "malformed XIM_FORWARD_EVENT",
            );
            return;
        };

        let _sync_guard = SyncReplyGuard {
            proto: self,
            client_id,
            imid,
            icid,
            active: (flag & xim::FORWARD_FLAG_SYNCHRONOUS) != 0,
        };

        let Some(wire_event) = reader.read_bytes(32) else {
            self.send_error(
                client_id,
                order,
                imid,
                icid,
                xim::ERROR_BAD_PROTOCOL,
                "truncated XIM_FORWARD_EVENT",
            );
            return;
        };
        let mut raw_ev_copy = [0u8; 32];
        raw_ev_copy.copy_from_slice(wire_event);

        let ic_exists = self
            .state
            .borrow()
            .clients
            .get(&client_id)
            .and_then(|c| c.ims.get(&imid))
            .map(|im| im.ics.contains_key(&icid))
            .unwrap_or(false);
        if !ic_exists {
            self.send_error(
                client_id,
                order,
                imid,
                icid,
                xim::ERROR_BAD_SOMETHING,
                "unknown icid",
            );
            return;
        }

        let Some(ev) = xim::parse_x11_key_event(&raw_ev_copy, order) else {
            self.send_forward_event_back(client_id, order, imid, icid, serial, &raw_ev_copy);
            return;
        };

        let ev_type = ev.response_type & 0x7f;
        if ev_type != xim::X11_KEY_PRESS && ev_type != xim::X11_KEY_RELEASE {
            self.send_forward_event_back(client_id, order, imid, icid, serial, &raw_ev_copy);
            return;
        }

        let is_release = ev_type == xim::X11_KEY_RELEASE;
        self.focus_ic(client_id, imid, icid);

        let sym = self
            .sink()
            .map(|s| s.translate_keycode(ev.detail, ev.state))
            .unwrap_or(0);
        let mods = xim::key_mods_from_x11_state(ev.state);
        let key = Key::new(sym, mods, is_release);
        let fe: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        let taken = self.app.process_key(&key, Some(&fe));

        let (live_order, forward_back) = {
            let mut st = self.state.borrow_mut();
            let Some(live_client) = st.clients.get_mut(&client_id) else {
                return;
            };
            let live_order = live_client.byte_order;
            let live_ic = live_client
                .ims
                .get_mut(&imid)
                .and_then(|im| im.ics.get_mut(&icid));
            let fwd = if !is_release {
                if taken {
                    if let Some(ic) = live_ic {
                        ic.swallowed_keys.insert(ev.detail);
                    }
                    false
                } else {
                    if let Some(ic) = live_ic {
                        ic.forwarded_keys.insert(ev.detail);
                    }
                    true
                }
            } else if let Some(ic) = live_ic {
                if ic.forwarded_keys.remove(&ev.detail) {
                    true
                } else if ic.swallowed_keys.remove(&ev.detail) {
                    false
                } else {
                    !taken
                }
            } else {
                !taken
            };
            (live_order, fwd)
        };

        if forward_back {
            self.send_forward_event_back(client_id, live_order, imid, icid, serial, &raw_ev_copy);
        }
    }

    fn handle_sync(&self, client_id: u32, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(icid)) = (reader.read_u16(), reader.read_u16()) else {
            return;
        };
        self.send_sync_reply_if_connected(client_id, imid, icid);
    }

    fn handle_reset_ic(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        let (Some(imid), Some(icid)) = (reader.read_u16(), reader.read_u16()) else {
            self.send_error(
                client_id,
                order,
                0,
                0,
                xim::ERROR_BAD_PROTOCOL,
                "malformed XIM_RESET_IC",
            );
            return;
        };
        let (encoding, is_focused) = {
            let st = self.state.borrow();
            let Some(im) = st.clients.get(&client_id).and_then(|c| c.ims.get(&imid)) else {
                drop(st);
                self.send_error(
                    client_id,
                    order,
                    imid,
                    icid,
                    xim::ERROR_BAD_SOMETHING,
                    "unknown icid",
                );
                return;
            };
            if !im.ics.contains_key(&icid) {
                drop(st);
                self.send_error(
                    client_id,
                    order,
                    imid,
                    icid,
                    xim::ERROR_BAD_SOMETHING,
                    "unknown icid",
                );
                return;
            }
            let focused = st.focused_client_id == client_id
                && st.focused_im_id == imid
                && st.focused_ic_id == icid;
            (im.encoding, focused)
        };

        let committed = if is_focused {
            let c = self.app.with_core_mut(|core| {
                core.focus_out();
                core.take_commit()
            });
            if let Some(sink) = self.sink() {
                sink.on_popup_hide();
            }
            self.app.update_status();
            c
        } else {
            String::new()
        };

        if let Some(sink) = self.sink() {
            let encoded = xim::encode_text_bounded(&committed, encoding, 0xfff0);
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(icid);
            w.write_u16(encoded.len() as u16);
            if !encoded.is_empty() {
                w.write_bytes(encoded.as_bytes());
            }
            w.pad_to_4();
            sink.send_packet(client_id, &w.finish_packet(xim::OP_RESET_IC_REPLY, 0));
        }
    }
}
