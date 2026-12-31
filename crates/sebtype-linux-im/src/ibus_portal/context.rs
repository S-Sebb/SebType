//! Per-client `IbusContext` state machine, surrounding-text handling, and [`FrontendSink`] bridge.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

#[cfg(has_system_libs)]
use std::ptr;

use sebtype_core::{is_chinese, is_modifier, keysym, modifier, types_text, Field, Lang};

use crate::app::{FrontendSink, PanelUpdate, SurroundingContext};
#[cfg(has_system_libs)]
use crate::ffi::systemd::{sd_bus, sd_bus_slot};
use crate::ibus_portal::ibus;
use crate::ibus_portal::portal::IbusPortal;
#[cfg(has_system_libs)]
use crate::ui::popup_controller::PopupBackend;
#[cfg(has_system_libs)]
use crate::ui::x11_popup::CaretRect;

#[allow(dead_code)]
pub(crate) struct IbusContextState {
    #[cfg(has_system_libs)]
    pub(crate) bus: *mut sd_bus,
    #[cfg(has_system_libs)]
    pub(crate) ic_slot: *mut sd_bus_slot,
    #[cfg(has_system_libs)]
    pub(crate) service_slot: *mut sd_bus_slot,

    pub(crate) capabilities: u32,
    pub(crate) purpose: u32,
    pub(crate) hints: u32,
    pub(crate) policy: ibus::ContentPolicy,
    pub(crate) client_commit_preedit: bool,

    pub(crate) surrounding_text: String,
    pub(crate) surrounding_cursor: u32,
    pub(crate) surrounding_anchor: u32,
    pub(crate) has_surrounding: bool,
    pub(crate) surrounding_requested: bool,
    pub(crate) surrounding_supported_in_focus: bool,
    pub(crate) surrounding_request_count: u64,
    pub(crate) has_pushed_context: bool,
    pub(crate) last_context_lang: Lang,
    pub(crate) last_context: SurroundingContext,
    pub(crate) context_push_count: u64,

    pub(crate) cursor_x: i32,
    pub(crate) cursor_y: i32,
    pub(crate) cursor_w: i32,
    pub(crate) cursor_h: i32,
    pub(crate) has_cursor: bool,

    pub(crate) last_preedit: ibus::PreeditData,
    pub(crate) preedit_visible: bool,
    pub(crate) lookup_visible: bool,
    pub(crate) last_aux: String,
    pub(crate) aux_visible: bool,
}

impl IbusContextState {
    pub(crate) fn clear_surrounding(&mut self, reset_requested: bool) {
        if reset_requested {
            self.surrounding_requested = false;
        }
        self.surrounding_text.clear();
        self.surrounding_cursor = 0;
        self.surrounding_anchor = 0;
        self.has_surrounding = false;
        self.has_pushed_context = false;
        self.last_context = SurroundingContext::default();
    }
}

pub struct IbusContext {
    pub(crate) portal: Weak<IbusPortal>,
    pub(crate) id: u64,
    pub(crate) object_path: String,
    pub(crate) sender: String,
    pub(crate) app_id: String,
    pub(crate) named_app: bool,
    pub(crate) auth_scope: String,
    pub(crate) state: RefCell<IbusContextState>,
}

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
                surrounding_supported_in_focus: false,
                surrounding_request_count: 0,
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

    pub fn surrounding_request_count(&self) -> u64 {
        self.state.borrow().surrounding_request_count
    }

    fn has_trusted_scope(&self) -> bool {
        !self.auth_scope.is_empty()
    }

    pub(crate) fn invalidate_pushed_context(&self) {
        let mut st = self.state.borrow_mut();
        st.has_pushed_context = false;
        st.last_context = SurroundingContext::default();
    }

    pub(crate) fn is_focused_in(&self, portal: &IbusPortal) -> bool {
        portal
            .focused_context()
            .map(|f| f.id == self.id && std::ptr::eq(Rc::as_ptr(&f), self as *const Self))
            .unwrap_or(false)
    }

    pub(crate) fn forward_surrounding_context(&self, allow_start: bool) {
        let Some(portal) = self.portal.upgrade() else {
            return;
        };
        if !self.is_focused_in(&portal) {
            return;
        }
        let (has_surr, caps, policy, text, cursor, anchor) = {
            let st = self.state.borrow();
            (
                st.has_surrounding,
                st.capabilities,
                st.policy,
                st.surrounding_text.clone(),
                st.surrounding_cursor,
                st.surrounding_anchor,
            )
        };
        if !has_surr
            || (caps & ibus::CAP_SURROUNDING_TEXT) == 0
            || policy.bypass_ime
            || policy.field == Field::Password
        {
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
        let policy = {
            let mut st = self.state.borrow_mut();
            st.clear_surrounding(true);
            st.surrounding_supported_in_focus = false;
            st.policy
        };
        let app = portal.app();
        let sink: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        app.set_active_frontend(&sink);
        app.focus_app(&self.app_id, false);
        let trusted = self.has_trusted_scope();
        app.with_core_mut(|c| {
            c.set_scope(&self.auth_scope, trusted);
            c.set_field(policy.field, policy.learning);
        });
        app.update_status();
        self.maybe_request_surrounding_text();
    }

    pub fn on_focus_out(self: &Rc<Self>) {
        {
            let mut st = self.state.borrow_mut();
            st.clear_surrounding(true);
            st.surrounding_supported_in_focus = false;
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
        self.state.borrow_mut().clear_surrounding(true);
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
        self.maybe_request_surrounding_text();
    }

    pub fn set_capabilities(&self, caps: u32) {
        {
            let mut st = self.state.borrow_mut();
            st.capabilities = caps;
            if (caps & ibus::CAP_SURROUNDING_TEXT) == 0 {
                st.clear_surrounding(true);
                st.surrounding_supported_in_focus = false;
            }
        }
        self.maybe_request_surrounding_text();
    }

    pub fn on_content_type(&self, purpose: u32, hints: u32) {
        let policy = ibus::content_policy_from_ibus(purpose, hints);
        {
            let mut st = self.state.borrow_mut();
            st.purpose = purpose;
            st.hints = hints;
            st.policy = policy;
            if policy.bypass_ime || policy.field == Field::Password {
                st.clear_surrounding(true);
                st.surrounding_supported_in_focus = false;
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
        let Some(portal) = self.portal.upgrade() else {
            return;
        };
        if !self.is_focused_in(&portal) {
            return;
        }
        {
            let mut st = self.state.borrow_mut();
            if (st.capabilities & ibus::CAP_SURROUNDING_TEXT) == 0 {
                st.clear_surrounding(true);
                st.surrounding_supported_in_focus = false;
                return;
            }
            if st.policy.bypass_ime || st.policy.field == Field::Password {
                st.clear_surrounding(false);
                st.surrounding_supported_in_focus = false;
                return;
            }
            if text.is_empty() && !st.surrounding_supported_in_focus {
                return;
            }
            if !text.is_empty() {
                st.surrounding_supported_in_focus = true;
            }
            st.surrounding_text = text;
            st.surrounding_cursor = cursor_pos;
            st.surrounding_anchor = anchor_pos;
            st.has_surrounding = true;
        }
        self.forward_surrounding_context(false);
    }

    pub fn process_key_event(self: &Rc<Self>, keyval: u32, state: u32) -> bool {
        let (taken, need_request) = self.process_key_event_inner(keyval, state);
        if need_request {
            self.maybe_request_surrounding_text();
        }
        taken
    }

    pub(crate) fn process_key_event_inner(
        self: &Rc<Self>,
        keyval: u32,
        state: u32,
    ) -> (bool, bool) {
        let policy = self.state.borrow().policy;
        if policy.bypass_ime {
            return (false, false);
        }
        let Some(portal) = self.portal.upgrade() else {
            return (false, false);
        };
        if !self.is_focused_in(&portal) {
            portal.focus_context(self);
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
            let st = self.state.borrow();
            (
                st.has_surrounding,
                st.capabilities,
                st.has_pushed_context,
                st.surrounding_text.clone(),
                st.surrounding_cursor,
                st.surrounding_anchor,
            )
        };
        if k.sym == keysym::BACK_SPACE
            && (k.mods & modifier::CTRL) != 0
            && !k.release
            && has_surr
            && !surr_text.is_empty()
            && (caps & ibus::CAP_SURROUNDING_TEXT) != 0
            && !policy.bypass_ime
            && policy.field != Field::Password
        {
            let next = ibus::extract_surrounding_context(&surr_text, surr_cur, surr_anch);
            self.invalidate_pushed_context();
            app.with_core_mut(|c| {
                if c.field() != Field::Password {
                    c.set_context(&next.before, &next.after, next.selection);
                }
            });
        } else if !k.release && types_text(&k) && has_surr && !has_pushed {
            self.forward_surrounding_context(true);
        }
        if !k.release && !is_modifier(k.sym) {
            self.invalidate_pushed_context();
        }

        let sink: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        let taken = app.process_key(&k, Some(&sink));
        let lang_after = app.with_core(|c| c.language());
        let mut need_request = false;
        if lang_after != lang_before {
            self.invalidate_pushed_context();
            self.forward_surrounding_context(false);
        } else if !k.release && !is_modifier(k.sym) && k.sym != keysym::CAPS_LOCK && !taken {
            self.state.borrow_mut().clear_surrounding(true);
            need_request = true;
        }
        (taken, need_request)
    }

    pub(crate) fn maybe_request_surrounding_text(&self) {
        let Some(portal) = self.portal.upgrade() else {
            return;
        };
        let focused = self.is_focused_in(&portal);
        let should_emit = {
            let mut st = self.state.borrow_mut();
            if !focused
                || st.policy.bypass_ime
                || st.policy.field == Field::Password
                || (st.capabilities & ibus::CAP_SURROUNDING_TEXT) == 0
            {
                st.surrounding_requested = false;
                false
            } else if !st.surrounding_requested {
                st.surrounding_requested = true;
                st.surrounding_request_count += 1;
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

    #[cfg(not(has_system_libs))]
    pub fn unexport(&self) {}

    #[cfg(not(has_system_libs))]
    pub(crate) fn hide_client_preedit(&self) {}

    #[cfg(not(has_system_libs))]
    pub(crate) fn hide_lookup_table(&self) {}

    #[cfg(not(has_system_libs))]
    pub(crate) fn hide_auxiliary_text(&self) {}
}

impl FrontendSink for IbusContext {
    fn wants_preedit_in_panel(&self, lang: Lang, pinyin_row_setting: bool) -> bool {
        if (self.state.borrow().capabilities & ibus::CAP_PREEDIT_TEXT) == 0 {
            return true;
        }
        if let Some(portal) = self.portal.upgrade() {
            if let Some(popup) = portal.app().popup_controller() {
                if popup.has_x11_popup() {
                    return is_chinese(lang) && pinyin_row_setting;
                }
            }
        }
        false
    }

    fn apply_update(&self, u: &PanelUpdate) {
        let mut invalidated_surrounding = false;
        if u.delete_before > 0 {
            #[cfg(has_system_libs)]
            if !self.state.borrow().bus.is_null() {
                self.emit_delete_surrounding_text(-u.delete_before, u.delete_before as u32);
            }
            self.state.borrow_mut().clear_surrounding(true);
            invalidated_surrounding = true;
        }
        if !u.commit.is_empty() {
            #[cfg(has_system_libs)]
            if !self.state.borrow().bus.is_null() {
                if self.state.borrow().preedit_visible {
                    self.hide_client_preedit();
                }
                self.emit_commit_text(&u.commit);
            }
            self.state.borrow_mut().clear_surrounding(true);
            invalidated_surrounding = true;
        }
        if invalidated_surrounding {
            self.maybe_request_surrounding_text();
        }

        #[cfg(has_system_libs)]
        {
            if self.state.borrow().bus.is_null() {
                return;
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
                            (l, is_chinese(l) && c.alternate(), c.icon())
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
