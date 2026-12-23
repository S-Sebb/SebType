//! XIM protocol session state, client/IM/IC lifecycle, reply encoders, and [`FrontendSink`] bridge.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use sebtype_core::{Field, Lang};

use crate::app::{FrontendSink, PanelUpdate, SebTypeApp};
use crate::ui::x11_popup::CaretRect;
use crate::xim_server::xim;

pub trait XimTransportSink {
    fn send_packet(&self, client_id: u32, packet: &[u8]);
    fn close_client(&self, client_id: u32);
    fn resolve_client_app(&self, client_window: u32, focus_window: u32) -> String;
    fn resolve_caret_rect(
        &self,
        target_window: u32,
        has_spot: bool,
        spot_x: i16,
        spot_y: i16,
        for_notice: bool,
    ) -> CaretRect;
    fn translate_keycode(&self, keycode: u8, state: u16) -> u32;
    fn on_popup_update(&self, update: &PanelUpdate, caret: CaretRect);
    fn on_popup_reposition(&self, caret: CaretRect);
    fn on_popup_hide(&self);
    fn on_popup_hide_notice(&self);
}

pub(crate) struct InputContext {
    pub(crate) icid: u16,
    pub(crate) imid: u16,
    pub(crate) input_style: u32,
    pub(crate) client_window: u32,
    pub(crate) focus_window: u32,
    pub(crate) has_spot: bool,
    pub(crate) spot_x: i16,
    pub(crate) spot_y: i16,
    pub(crate) area_x: i16,
    pub(crate) area_y: i16,
    pub(crate) area_w: u16,
    pub(crate) area_h: u16,
    pub(crate) foreground: u32,
    pub(crate) background: u32,
    pub(crate) line_space: u32,
    pub(crate) program: String,
    pub(crate) named_app: bool,
    pub(crate) focus_resolve_tried: bool,
    pub(crate) forwarded_keys: HashSet<u8>,
    pub(crate) swallowed_keys: HashSet<u8>,
}

impl InputContext {
    pub(crate) fn new(imid: u16, icid: u16) -> Self {
        Self {
            icid,
            imid,
            input_style: xim::STYLE_PREEDIT_NOTHING | xim::STYLE_STATUS_NOTHING,
            client_window: 0,
            focus_window: 0,
            has_spot: false,
            spot_x: 0,
            spot_y: 0,
            area_x: 0,
            area_y: 0,
            area_w: 0,
            area_h: 0,
            foreground: 0,
            background: 0,
            line_space: 0,
            program: String::new(),
            named_app: false,
            focus_resolve_tried: false,
            forwarded_keys: HashSet::new(),
            swallowed_keys: HashSet::new(),
        }
    }
}

#[allow(dead_code)]
pub(crate) struct InputMethod {
    pub(crate) imid: u16,
    pub(crate) _locale: String,
    pub(crate) encoding: xim::TextEncoding,
    pub(crate) next_ic_id: u16,
    pub(crate) ics: HashMap<u16, InputContext>,
}

#[allow(dead_code)]
pub(crate) struct ClientState {
    pub(crate) client_id: u32,
    pub(crate) byte_order: xim::ByteOrder,
    pub(crate) connected: bool,
    pub(crate) next_im_id: u16,
    pub(crate) ims: HashMap<u16, InputMethod>,
}

pub(crate) struct ProtocolState {
    pub(crate) clients: HashMap<u32, ClientState>,
    pub(crate) focused_client_id: u32,
    pub(crate) focused_im_id: u16,
    pub(crate) focused_ic_id: u16,
}

pub(crate) struct SyncReplyGuard<'a> {
    pub(crate) proto: &'a XimProtocol,
    pub(crate) client_id: u32,
    pub(crate) imid: u16,
    pub(crate) icid: u16,
    pub(crate) active: bool,
}

impl Drop for SyncReplyGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.proto
                .send_sync_reply_if_connected(self.client_id, self.imid, self.icid);
        }
    }
}

pub struct XimProtocol {
    pub(crate) app: Rc<SebTypeApp>,
    pub(crate) sink: RefCell<Weak<dyn XimTransportSink>>,
    pub(crate) state: RefCell<ProtocolState>,
}

impl XimProtocol {
    pub fn new(app: Rc<SebTypeApp>, sink: Weak<dyn XimTransportSink>) -> Rc<Self> {
        Rc::new(Self {
            app,
            sink: RefCell::new(sink),
            state: RefCell::new(ProtocolState {
                clients: HashMap::new(),
                focused_client_id: 0,
                focused_im_id: 0,
                focused_ic_id: 0,
            }),
        })
    }

    pub fn set_sink(&self, sink: Weak<dyn XimTransportSink>) {
        *self.sink.borrow_mut() = sink;
    }

    pub(crate) fn sink(&self) -> Option<Rc<dyn XimTransportSink>> {
        self.sink.borrow().upgrade()
    }

    pub fn client_count(&self) -> usize {
        self.state.borrow().clients.len()
    }

    pub fn im_count(&self) -> usize {
        self.state
            .borrow()
            .clients
            .values()
            .map(|c| c.ims.len())
            .sum()
    }

    pub fn ic_count(&self) -> usize {
        self.state
            .borrow()
            .clients
            .values()
            .flat_map(|c| c.ims.values())
            .map(|im| im.ics.len())
            .sum()
    }

    pub fn has_focused_ic(&self) -> bool {
        let st = self.state.borrow();
        st.focused_client_id != 0 && st.focused_im_id != 0 && st.focused_ic_id != 0
    }

    pub fn focused_client_id(&self) -> u32 {
        self.state.borrow().focused_client_id
    }

    pub fn add_client(self: &Rc<Self>, client_id: u32) {
        if client_id == 0 {
            return;
        }
        if self.state.borrow().clients.contains_key(&client_id) {
            self.remove_client(client_id);
        }
        self.state.borrow_mut().clients.insert(
            client_id,
            ClientState {
                client_id,
                byte_order: xim::ByteOrder::Little,
                connected: false,
                next_im_id: 1,
                ims: HashMap::new(),
            },
        );
    }

    pub fn remove_client(self: &Rc<Self>, client_id: u32) {
        let was_focused = self.state.borrow().focused_client_id == client_id;
        if was_focused {
            self.unfocus_current(false);
        }
        let to_forget: Vec<String> = {
            let mut st = self.state.borrow_mut();
            let Some(c) = st.clients.remove(&client_id) else {
                return;
            };
            c.ims
                .into_values()
                .flat_map(|im| im.ics.into_values())
                .filter(|ic| !ic.named_app && !ic.program.is_empty())
                .map(|ic| ic.program)
                .collect()
        };
        for prog in to_forget {
            self.app.forget_app(&prog);
        }
    }

    pub fn clear_all(self: &Rc<Self>) {
        if self.has_focused_ic() {
            self.unfocus_current(false);
        }
        let to_forget: Vec<String> = {
            let mut st = self.state.borrow_mut();
            st.clients
                .drain()
                .flat_map(|(_, c)| c.ims.into_values())
                .flat_map(|im| im.ics.into_values())
                .filter(|ic| !ic.named_app && !ic.program.is_empty())
                .map(|ic| ic.program)
                .collect()
        };
        for prog in to_forget {
            self.app.forget_app(&prog);
        }
    }

    pub fn on_soft_restart(self: &Rc<Self>) {
        if self.has_focused_ic() {
            self.unfocus_current(false);
        }
    }

    pub(crate) fn send_sync_reply_if_connected(&self, client_id: u32, imid: u16, icid: u16) {
        let order = {
            let st = self.state.borrow();
            st.clients.get(&client_id).map(|c| c.byte_order)
        };
        let (Some(order), Some(sink)) = (order, self.sink()) else {
            return;
        };
        let mut w = xim::WireWriter::new(order);
        w.write_u16(imid);
        w.write_u16(icid);
        sink.send_packet(client_id, &w.finish_packet(xim::OP_SYNC_REPLY, 0));
    }

    pub(crate) fn send_error(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        imid: u16,
        icid: u16,
        error_code: u16,
        detail: &str,
    ) {
        let Some(sink) = self.sink() else {
            return;
        };
        let mut flags = 0u16;
        if imid != 0 {
            flags |= xim::ERROR_FLAG_IM_VALID;
        }
        if icid != 0 {
            flags |= xim::ERROR_FLAG_IC_VALID;
        }
        let mut w = xim::WireWriter::new(order);
        w.write_u16(imid);
        w.write_u16(icid);
        w.write_u16(flags);
        w.write_u16(error_code);
        w.write_u16(detail.len() as u16);
        w.write_u16(0);
        w.write_string(detail);
        w.pad_to_4();
        sink.send_packet(client_id, &w.finish_packet(xim::OP_ERROR, 0));
    }

    pub(crate) fn send_commit(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        imid: u16,
        encoding: xim::TextEncoding,
        icid: u16,
        utf8: &str,
    ) {
        let Some(sink) = self.sink() else {
            return;
        };
        if utf8.is_empty() {
            return;
        }
        let encoded = xim::encode_text(utf8, encoding);
        if encoded.is_empty() || encoded.len() > 0xfff0 {
            return;
        }
        let mut w = xim::WireWriter::new(order);
        w.write_u16(imid);
        w.write_u16(icid);
        w.write_u16(xim::COMMIT_FLAG_LOOKUP_CHARS);
        w.write_u16(encoded.len() as u16);
        w.write_string(&encoded);
        w.pad_to_4();
        sink.send_packet(client_id, &w.finish_packet(xim::OP_COMMIT, 0));
    }

    pub(crate) fn send_forward_event_back(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        imid: u16,
        icid: u16,
        serial: u16,
        wire_event: &[u8],
    ) {
        let Some(sink) = self.sink() else {
            return;
        };
        if wire_event.len() < 32 {
            return;
        }
        let mut w = xim::WireWriter::new(order);
        w.write_u16(imid);
        w.write_u16(icid);
        w.write_u16(0);
        w.write_u16(serial);
        w.write_bytes(&wire_event[..32]);
        sink.send_packet(client_id, &w.finish_packet(xim::OP_FORWARD_EVENT, 0));
    }

    pub(crate) fn send_set_event_mask(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        imid: u16,
        icid: u16,
    ) {
        let Some(sink) = self.sink() else {
            return;
        };
        let mask = xim::X11_KEY_PRESS_MASK | xim::X11_KEY_RELEASE_MASK;
        let mut w = xim::WireWriter::new(order);
        w.write_u16(imid);
        w.write_u16(icid);
        w.write_u32(mask);
        w.write_u32(mask);
        sink.send_packet(client_id, &w.finish_packet(xim::OP_SET_EVENT_MASK, 0));
    }

    pub(crate) fn resolve_ic_app(&self, client_id: u32, ic: &mut InputContext) -> Option<String> {
        let resolved = if let Some(sink) = self.sink() {
            if ic.client_window != 0 || ic.focus_window != 0 {
                sink.resolve_client_app(ic.client_window, ic.focus_window)
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        if !resolved.is_empty() {
            let old = if !ic.named_app && !ic.program.is_empty() {
                Some(std::mem::take(&mut ic.program))
            } else {
                None
            };
            ic.program = resolved;
            ic.named_app = true;
            old
        } else {
            if ic.program.is_empty() {
                ic.program = format!("xim-ic-{}-{}-{}", client_id, ic.imid, ic.icid);
                ic.named_app = false;
            }
            None
        }
    }

    pub(crate) fn focus_ic(self: &Rc<Self>, client_id: u32, imid: u16, icid: u16) {
        {
            let st = self.state.borrow();
            if st.focused_client_id == client_id
                && st.focused_im_id == imid
                && st.focused_ic_id == icid
            {
                return;
            }
        }
        if self.has_focused_ic() {
            self.unfocus_current(true);
        }

        let needs_resolve = {
            let mut st = self.state.borrow_mut();
            let Some(ic) = st
                .clients
                .get_mut(&client_id)
                .and_then(|c| c.ims.get_mut(&imid))
                .and_then(|im| im.ics.get_mut(&icid))
            else {
                return;
            };
            if !ic.named_app && !ic.focus_resolve_tried {
                ic.focus_resolve_tried = true;
                Some((ic.client_window, ic.focus_window))
            } else {
                None
            }
        };

        if let Some((cw, fw)) = needs_resolve {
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
            if !resolved.is_empty() {
                let old = {
                    let mut st = self.state.borrow_mut();
                    st.clients
                        .get_mut(&client_id)
                        .and_then(|c| c.ims.get_mut(&imid))
                        .and_then(|im| im.ics.get_mut(&icid))
                        .and_then(|ic| {
                            let o = if !ic.named_app && !ic.program.is_empty() {
                                Some(std::mem::take(&mut ic.program))
                            } else {
                                None
                            };
                            ic.program = resolved;
                            ic.named_app = true;
                            o
                        })
                };
                if let Some(o) = old {
                    self.app.forget_app(&o);
                }
            }
        }

        let (program, named_app) = {
            let mut st = self.state.borrow_mut();
            let Some(ic) = st
                .clients
                .get(&client_id)
                .and_then(|c| c.ims.get(&imid))
                .and_then(|im| im.ics.get(&icid))
            else {
                return;
            };
            let res = (ic.program.clone(), ic.named_app);
            st.focused_client_id = client_id;
            st.focused_im_id = imid;
            st.focused_ic_id = icid;
            res
        };

        let fe: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        self.app.set_active_frontend(&fe);
        self.app.focus_app(&program, false);
        self.app.with_core_mut(|c| {
            c.set_scope(&program, named_app && !program.is_empty());
            c.set_field(Field::Text, true);
        });
        self.app.update_status();
    }

    pub(crate) fn unfocus_current(self: &Rc<Self>, allow_commit: bool) {
        if !self.has_focused_ic() {
            return;
        }
        let fe: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        if allow_commit {
            self.app.with_core_mut(|c| c.focus_out());
            self.app.update(Some(&fe), false);
        } else {
            self.app.with_core_mut(|c| c.clear());
        }
        self.app.with_core_mut(|c| c.set_scope("", false));
        self.app.clear_active_frontend(&fe);
        if let Some(sink) = self.sink() {
            sink.on_popup_hide();
        }
        let mut st = self.state.borrow_mut();
        st.focused_client_id = 0;
        st.focused_im_id = 0;
        st.focused_ic_id = 0;
    }
}

impl FrontendSink for XimProtocol {
    fn wants_preedit_in_panel(&self, _lang: Lang, _pinyin_row_setting: bool) -> bool {
        true
    }

    fn apply_update(&self, update: &PanelUpdate) {
        let info = {
            let st = self.state.borrow();
            if st.focused_client_id == 0 || st.focused_im_id == 0 || st.focused_ic_id == 0 {
                return;
            }
            let Some(client) = st.clients.get(&st.focused_client_id) else {
                return;
            };
            let Some(im) = client.ims.get(&st.focused_im_id) else {
                return;
            };
            let Some(ic) = im.ics.get(&st.focused_ic_id) else {
                return;
            };
            (
                st.focused_client_id,
                client.byte_order,
                st.focused_im_id,
                im.encoding,
                st.focused_ic_id,
                if ic.focus_window != 0 {
                    ic.focus_window
                } else {
                    ic.client_window
                },
                ic.has_spot,
                ic.spot_x,
                ic.spot_y,
            )
        };

        if !update.commit.is_empty() {
            self.send_commit(info.0, info.1, info.2, info.3, info.4, &update.commit);
        }
        if update.hold_panel {
            return;
        }
        let Some(sink) = self.sink() else {
            return;
        };
        let has_candidates = !update.page.is_empty()
            || (update.preedit_in_panel && !update.preedit.is_empty())
            || !update.aux.is_empty();
        let for_notice = !has_candidates && !update.notice.is_empty();
        let caret = sink.resolve_caret_rect(info.5, info.6, info.7, info.8, for_notice);
        sink.on_popup_update(update, caret);
    }

    fn hide_notice(&self) {
        if let Some(sink) = self.sink() {
            sink.on_popup_hide_notice();
        }
    }
}
