//! Portable [`WaylandImSession`] state, focus/activation lifecycle, and content policy.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use sebtype_core::{modifier, Field, Key, Lang};

use crate::app::{FrontendSink, PanelUpdate, SebTypeApp, SurroundingContext};
use crate::wayland_im::wayland;

/// Abstract output sink for `zwp_input_method_context_v1` requests and repeat timer control.
pub trait WaylandContextSink {
    fn send_commit_string(&self, serial: u32, text: &str);
    fn send_preedit_styling(&self, index: u32, length: u32, style: u32);
    fn send_preedit_cursor(&self, index: i32);
    fn send_preedit_string(&self, serial: u32, text: &str, commit_text: &str);
    fn send_delete_surrounding_text(&self, index: i32, length: u32);
    fn send_forward_key(&self, serial: u32, time: u32, key: u32, state: u32);
    fn send_forward_modifiers(
        &self,
        serial: u32,
        mods_depressed: u32,
        mods_latched: u32,
        mods_locked: u32,
        group: u32,
    );
    fn arm_repeat_timer(&self, delay_ms: u32);
    fn disarm_repeat_timer(&self);

    fn on_popup_update(&self, _update: &PanelUpdate) {}
    fn on_popup_hide(&self, _immediate: bool) {}
    fn on_popup_hide_notice(&self) {}
}

pub type SessionClock = Rc<dyn Fn() -> Instant>;

pub const LATE_APP_ID_GRACE: Duration = Duration::from_millis(300);

const MAX_OPTIMISTIC_SURROUNDING_BEFORE: usize = 4000;
const MAX_OPTIMISTIC_SURROUNDING_AFTER: usize = 512;

pub(crate) struct SessionState {
    pub(crate) active: bool,
    pub(crate) serial: u32,
    pub(crate) active_app_id: String,

    pub(crate) content_hint: u32,
    pub(crate) content_purpose: u32,
    pub(crate) policy: wayland::ContentPolicy,

    pub(crate) surrounding_text: String,
    pub(crate) surrounding_cursor: u32,
    pub(crate) surrounding_anchor: u32,
    pub(crate) has_surrounding: bool,
    pub(crate) has_pushed_context: bool,
    pub(crate) last_context_lang: Lang,
    pub(crate) last_context: SurroundingContext,
    pub(crate) context_push_count: u64,

    pub(crate) forwarded_keys: HashSet<u32>,
    pub(crate) swallowed_keys: HashSet<u32>,

    pub(crate) repeat_rate: i32,
    pub(crate) repeat_delay: i32,
    pub(crate) repeating_key: Option<u32>,
    pub(crate) repeat_sym: u32,
    pub(crate) repeat_mods: u32,
    pub(crate) repeat_time: u32,
    pub(crate) repeat_pending_delay_ms: u32,

    pub(crate) client_preedit_visible: bool,
    pub(crate) last_client_preedit: wayland::PreeditPayload,
    pub(crate) activated_at: Instant,
    pub(crate) app_id_settled_in_session: bool,
    pub(crate) session_user_override: bool,
    pub(crate) unsettled_shift_sym: u32,
    pub(crate) unsettled_shift_at: Instant,
    pub(crate) pending_unsettled_shift_tap_sym: u32,
}

impl SessionState {
    pub(crate) fn clear_surrounding(&mut self, clear_pushed: bool) {
        self.surrounding_text.clear();
        self.surrounding_cursor = 0;
        self.surrounding_anchor = 0;
        self.has_surrounding = false;
        if clear_pushed {
            self.has_pushed_context = false;
            self.last_context = SurroundingContext::default();
        }
    }

    pub(crate) fn apply_optimistic_commit(&mut self, commit: &str) {
        let len = self.surrounding_text.len();
        let c = (self.surrounding_cursor as usize).min(len);
        let a = (self.surrounding_anchor as usize).min(len);
        let (start, end) = if c == a {
            let pos = wayland::floor_char_boundary(&self.surrounding_text, c);
            (pos, pos)
        } else {
            let start = wayland::floor_char_boundary(&self.surrounding_text, c.min(a));
            let mut end = c.max(a);
            while end < len && !self.surrounding_text.is_char_boundary(end) {
                end += 1;
            }
            (start, end)
        };
        self.surrounding_text.replace_range(start..end, commit);
        let mut new_pos = start + commit.len();
        if new_pos > MAX_OPTIMISTIC_SURROUNDING_BEFORE {
            let mut trim = new_pos - MAX_OPTIMISTIC_SURROUNDING_BEFORE;
            while trim < new_pos && !self.surrounding_text.is_char_boundary(trim) {
                trim += 1;
            }
            self.surrounding_text.drain(..trim);
            new_pos -= trim;
        }
        let max_len = new_pos + MAX_OPTIMISTIC_SURROUNDING_AFTER;
        if self.surrounding_text.len() > max_len {
            let end_trunc =
                wayland::floor_char_boundary(&self.surrounding_text, max_len).max(new_pos);
            self.surrounding_text.truncate(end_trunc);
        }
        self.surrounding_cursor = new_pos as u32;
        self.surrounding_anchor = new_pos as u32;
    }
}

pub struct WaylandImSession {
    pub(crate) app: Rc<SebTypeApp>,
    pub(crate) sink: RefCell<Weak<dyn WaylandContextSink>>,
    pub(crate) clock: SessionClock,
    pub(crate) state: RefCell<SessionState>,
}

impl WaylandImSession {
    pub fn new(
        app: Rc<SebTypeApp>,
        sink: Weak<dyn WaylandContextSink>,
        clock: Option<SessionClock>,
    ) -> Rc<Self> {
        let clock = clock.unwrap_or_else(|| Rc::new(Instant::now));
        let now = (clock)();
        Rc::new(Self {
            app,
            sink: RefCell::new(sink),
            clock,
            state: RefCell::new(SessionState {
                active: false,
                serial: 0,
                active_app_id: "wayland-unknown".to_string(),
                content_hint: 0,
                content_purpose: 0,
                policy: wayland::ContentPolicy::default(),
                surrounding_text: String::new(),
                surrounding_cursor: 0,
                surrounding_anchor: 0,
                has_surrounding: false,
                has_pushed_context: false,
                last_context_lang: Lang::English,
                last_context: SurroundingContext::default(),
                context_push_count: 0,
                forwarded_keys: HashSet::new(),
                swallowed_keys: HashSet::new(),
                repeat_rate: 0,
                repeat_delay: 600,
                repeating_key: None,
                repeat_sym: 0,
                repeat_mods: 0,
                repeat_time: 0,
                repeat_pending_delay_ms: 0,
                client_preedit_visible: false,
                last_client_preedit: wayland::PreeditPayload::default(),
                activated_at: now,
                app_id_settled_in_session: false,
                session_user_override: false,
                unsettled_shift_sym: 0,
                unsettled_shift_at: now,
                pending_unsettled_shift_tap_sym: 0,
            }),
        })
    }

    pub fn set_sink(&self, sink: Weak<dyn WaylandContextSink>) {
        *self.sink.borrow_mut() = sink;
    }

    pub(crate) fn sink(&self) -> Option<Rc<dyn WaylandContextSink>> {
        self.sink.borrow().upgrade()
    }

    pub fn active_app_id(&self) -> String {
        self.state.borrow().active_app_id.clone()
    }

    pub fn is_active(&self) -> bool {
        self.state.borrow().active
    }

    pub fn serial(&self) -> u32 {
        self.state.borrow().serial
    }

    pub fn content_policy(&self) -> wayland::ContentPolicy {
        self.state.borrow().policy
    }

    pub fn repeat_active(&self) -> bool {
        self.state.borrow().repeating_key.is_some()
    }

    pub fn context_push_count(&self) -> u64 {
        self.state.borrow().context_push_count
    }

    pub fn set_active_app_id(self: &Rc<Self>, app_id: &str) {
        let norm = wayland::normalize_app_id(app_id, "");
        let now = (self.clock)();
        enum Action {
            None,
            SettleSameScope,
            Rebind(String),
            Focus {
                app_id: String,
                late_initial_settle: bool,
                replay_shift_sym: Option<u32>,
            },
        }
        let action = {
            let mut st = self.state.borrow_mut();
            if norm == st.active_app_id {
                if st.active
                    && !st.app_id_settled_in_session
                    && !norm.is_empty()
                    && norm != "wayland-unknown"
                {
                    st.app_id_settled_in_session = true;
                    Action::SettleSameScope
                } else {
                    Action::None
                }
            } else {
                st.active_app_id = norm.clone();
                if !st.active {
                    Action::None
                } else {
                    let within_grace =
                        now.saturating_duration_since(st.activated_at) <= LATE_APP_ID_GRACE;
                    let late_initial_settle = !st.app_id_settled_in_session && within_grace;
                    st.app_id_settled_in_session = norm != "wayland-unknown";
                    if late_initial_settle && st.session_user_override {
                        st.pending_unsettled_shift_tap_sym = 0;
                        Action::Rebind(norm)
                    } else {
                        let replay = if late_initial_settle && norm != "wayland-unknown" {
                            let sym = std::mem::take(&mut st.pending_unsettled_shift_tap_sym);
                            if sym != 0 && st.unsettled_shift_sym == 0 {
                                Some(sym)
                            } else {
                                None
                            }
                        } else {
                            if !late_initial_settle {
                                st.pending_unsettled_shift_tap_sym = 0;
                            }
                            None
                        };
                        Action::Focus {
                            app_id: norm,
                            late_initial_settle,
                            replay_shift_sym: replay,
                        }
                    }
                }
            }
        };

        match action {
            Action::None => {}
            Action::SettleSameScope => self.apply_scope(),
            Action::Rebind(id) => {
                self.app.rebind_app(&id);
                self.apply_scope();
            }
            Action::Focus {
                app_id,
                late_initial_settle,
                replay_shift_sym,
            } => {
                self.app.focus_app(&app_id, late_initial_settle);
                let policy = self.state.borrow().policy;
                self.app
                    .with_core_mut(|c| c.set_field(policy.field, policy.learning));
                self.apply_scope();
                self.invalidate_pushed_context();
                self.forward_surrounding_context(false);
                if let Some(sym) = replay_shift_sym {
                    let can_replay = self
                        .app
                        .with_core(|c| c.language() != Lang::English && !c.caps_lock());
                    if can_replay {
                        let fe: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
                        let _ = self.app.process_key(&Key::new(sym, 0, false), Some(&fe));
                        let _ = self
                            .app
                            .process_key(&Key::new(sym, modifier::SHIFT, true), Some(&fe));
                        self.state.borrow_mut().session_user_override = true;
                    }
                }
            }
        }
    }

    pub fn clear_active_app_scope(&self) {
        let active = {
            let mut st = self.state.borrow_mut();
            st.app_id_settled_in_session = false;
            st.active
        };
        if active {
            self.app.with_core_mut(|c| c.set_scope("", false));
        }
    }

    pub fn set_repeat_info(&self, rate: i32, delay: i32) {
        let should_cancel = {
            let mut st = self.state.borrow_mut();
            st.repeat_rate = rate.max(0);
            st.repeat_delay = delay.max(0);
            st.repeat_rate == 0
        };
        if should_cancel {
            self.cancel_repeat();
        }
    }

    pub fn on_activate(self: &Rc<Self>, app_id_synced: bool) {
        if self.is_active() {
            self.on_deactivate();
        }
        let now = (self.clock)();
        let (app_id, policy) = {
            let mut st = self.state.borrow_mut();
            st.active = true;
            st.serial = 0;
            st.content_hint = 0;
            st.content_purpose = 0;
            st.policy = wayland::ContentPolicy::default();
            st.clear_surrounding(true);
            st.forwarded_keys.clear();
            st.swallowed_keys.clear();
            st.client_preedit_visible = false;
            st.last_client_preedit = wayland::PreeditPayload::default();
            st.activated_at = now;
            st.app_id_settled_in_session = app_id_synced
                && !st.active_app_id.is_empty()
                && st.active_app_id != "wayland-unknown";
            st.session_user_override = false;
            st.unsettled_shift_sym = 0;
            st.pending_unsettled_shift_tap_sym = 0;
            (st.active_app_id.clone(), st.policy)
        };
        self.cancel_repeat();

        let fe: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        self.app.set_active_frontend(&fe);
        self.app.focus_app(&app_id, false);
        self.apply_scope();
        self.app
            .with_core_mut(|c| c.set_field(policy.field, policy.learning));
        self.app.update_status();
    }

    pub fn on_deactivate(self: &Rc<Self>) {
        if !self.is_active() {
            return;
        }
        self.cancel_repeat();
        if let Some(sink) = self.sink() {
            sink.on_popup_hide(true);
        }

        self.app.with_core_mut(|c| {
            c.clear();
            c.set_scope("", false);
        });
        let fe: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        self.app.clear_active_frontend(&fe);

        let mut st = self.state.borrow_mut();
        st.active = false;
        st.forwarded_keys.clear();
        st.swallowed_keys.clear();
        st.clear_surrounding(true);
        st.client_preedit_visible = false;
        st.last_client_preedit = wayland::PreeditPayload::default();
        st.app_id_settled_in_session = false;
        st.session_user_override = false;
        st.unsettled_shift_sym = 0;
        st.pending_unsettled_shift_tap_sym = 0;
    }

    pub fn on_reset(&self) {
        if !self.is_active() {
            return;
        }
        self.cancel_repeat();
        self.invalidate_pushed_context();
        let mut has_composition = {
            let st = self.state.borrow();
            st.client_preedit_visible || !st.last_client_preedit.text.is_empty()
        };
        if !has_composition {
            has_composition = self.app.with_core_mut(|c| {
                let lang = c.language();
                if let Some(e) = c.running(lang) {
                    e.composing()
                        || !e.preedit().is_empty()
                        || !e.page().is_empty()
                        || !e.aux().is_empty()
                        || !e.unfinished().is_empty()
                } else {
                    false
                }
            });
        }
        if !has_composition {
            return;
        }
        {
            let mut st = self.state.borrow_mut();
            st.unsettled_shift_sym = 0;
            st.pending_unsettled_shift_tap_sym = 0;
        }
        self.app.with_core_mut(|c| c.clear());
        self.clear_client_preedit();
        self.invalidate_pushed_context();
        if let Some(sink) = self.sink() {
            sink.on_popup_hide(true);
        }
    }

    pub fn on_content_type(&self, hint: u32, purpose: u32) {
        let apply_immediately = {
            let mut st = self.state.borrow_mut();
            st.content_hint = hint;
            st.content_purpose = purpose;
            let next = wayland::content_policy_from_text_input(hint, purpose);
            let is_password = next.bypass_ime || next.field == Field::Password;
            let cur_is_password = st.policy.bypass_ime || st.policy.field == Field::Password;
            is_password || (!next.learning && !cur_is_password)
        };
        if apply_immediately {
            self.apply_content_policy();
        }
    }

    pub fn on_commit_state(&self, serial: u32) {
        self.state.borrow_mut().serial = serial;
        self.apply_content_policy();
        self.forward_surrounding_context(false);
    }

    pub fn on_modifiers(
        &self,
        mods_depressed: u32,
        mods_latched: u32,
        mods_locked: u32,
        group: u32,
        caps_locked: bool,
    ) {
        let (active, serial) = {
            let st = self.state.borrow();
            (st.active, st.serial)
        };
        if !active {
            return;
        }
        self.app.with_core_mut(|c| c.set_caps_lock(caps_locked));
        self.app.update_status();
        if let Some(sink) = self.sink() {
            sink.send_forward_modifiers(serial, mods_depressed, mods_latched, mods_locked, group);
        }
    }

    pub(crate) fn apply_scope(&self) {
        let (app_id, named) = {
            let st = self.state.borrow();
            let named = st.app_id_settled_in_session
                && !st.active_app_id.is_empty()
                && st.active_app_id != "wayland-unknown";
            (st.active_app_id.clone(), named)
        };
        self.app.with_core_mut(|c| c.set_scope(&app_id, named));
    }

    fn apply_content_policy(&self) {
        let (next, changed, active) = {
            let mut st = self.state.borrow_mut();
            let next = wayland::content_policy_from_text_input(st.content_hint, st.content_purpose);
            let changed = next != st.policy;
            st.policy = next;
            if next.bypass_ime || next.field == Field::Password {
                st.clear_surrounding(true);
            }
            (next, changed, st.active)
        };
        if !active {
            return;
        }
        self.app
            .with_core_mut(|c| c.set_field(next.field, next.learning));
        if next.bypass_ime && changed {
            self.cancel_repeat();
            {
                let mut st = self.state.borrow_mut();
                st.unsettled_shift_sym = 0;
                st.pending_unsettled_shift_tap_sym = 0;
            }
            self.app.with_core_mut(|c| c.clear());
            self.clear_client_preedit();
            if let Some(sink) = self.sink() {
                sink.on_popup_hide(true);
            }
        }
    }
}
