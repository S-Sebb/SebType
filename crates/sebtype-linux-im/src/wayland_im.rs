// SebType Apache-2.0 Wayland Input Method frontend (zwp_input_method_v1 + plasma-window-management).
// Written from scratch for SebType. Apache-2.0, SebType.
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use sebtype_core::{is_modifier, keysym, modifier, types_text, Field, Key, Lang, Preedit};

use crate::app::{
    extract_surrounding_context, FrontendSink, PanelUpdate, SebTypeApp, SurroundingContext,
    MAX_SURROUNDING_AFTER_BYTES, MAX_SURROUNDING_BEFORE_BYTES,
};

#[cfg(has_system_libs)]
use std::ffi::{c_char, c_int, c_void, CStr, CString};
#[cfg(has_system_libs)]
use std::fmt::Write as _;
#[cfg(has_system_libs)]
use std::ptr;

#[cfg(has_system_libs)]
use crate::ffi::libc_sys;
#[cfg(has_system_libs)]
use crate::ffi::systemd::{
    self, sd_event, sd_event_add_io, sd_event_add_time, sd_event_now, sd_event_source,
    sd_event_source_set_enabled, sd_event_source_set_io_events, sd_event_source_set_prepare,
    sd_event_source_set_time, SD_EVENT_OFF, SD_EVENT_ONESHOT,
};
#[cfg(has_system_libs)]
use crate::ffi::wayland::{
    self as wl, org_kde_plasma_window, org_kde_plasma_window_listener,
    org_kde_plasma_window_management, org_kde_plasma_window_management_listener,
    wp_fractional_scale_manager_v1, wp_viewporter, zwp_input_method_context_v1,
    zwp_input_method_context_v1_listener, zwp_input_method_v1, zwp_input_method_v1_listener,
    zwp_input_panel_v1,
};
#[cfg(has_system_libs)]
use crate::ffi::xkb;
#[cfg(has_system_libs)]
use crate::ui::popup_controller::{PopupBackend, PopupController};
#[cfg(has_system_libs)]
use crate::ui::wayland_popup::WaylandPopup;
#[cfg(has_system_libs)]
use crate::ui::x11_popup::CaretRect;

pub mod wayland {
    use super::*;

    pub const CONTENT_HINT_HIDDEN_TEXT: u32 = 0x40;
    pub const CONTENT_HINT_SENSITIVE_DATA: u32 = 0x80;
    pub const CONTENT_PURPOSE_PASSWORD: u32 = 8;
    pub const CONTENT_PURPOSE_PIN: u32 = 9;

    pub const PREEDIT_STYLE_HIGHLIGHT: u32 = 4;
    pub const PREEDIT_STYLE_UNDERLINE: u32 = 5;

    pub const KEY_STATE_RELEASED: u32 = 0;
    pub const KEY_STATE_PRESSED: u32 = 1;
    pub const KEY_STATE_REPEATED: u32 = 2;

    pub const OUTPUT_TRANSFORM_NORMAL: i32 = 0;
    pub const OUTPUT_TRANSFORM_90: i32 = 1;
    pub const OUTPUT_TRANSFORM_180: i32 = 2;
    pub const OUTPUT_TRANSFORM_270: i32 = 3;
    pub const OUTPUT_TRANSFORM_FLIPPED_90: i32 = 5;
    pub const OUTPUT_TRANSFORM_FLIPPED_270: i32 = 7;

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
    pub struct PreeditStyleSpan {
        pub index: u32,
        pub length: u32,
        pub style: u32,
    }

    #[derive(Debug, Default, Clone, PartialEq, Eq)]
    pub struct PreeditPayload {
        pub text: String,
        pub commit_text: String,
        pub cursor_bytes: i32,
        pub styles: Vec<PreeditStyleSpan>,
    }

    pub fn content_policy_from_text_input(hint: u32, purpose: u32) -> ContentPolicy {
        if purpose == CONTENT_PURPOSE_PASSWORD
            || purpose == CONTENT_PURPOSE_PIN
            || (hint & CONTENT_HINT_HIDDEN_TEXT) != 0
        {
            return ContentPolicy {
                bypass_ime: true,
                field: Field::Password,
                learning: false,
            };
        }
        if (hint & CONTENT_HINT_SENSITIVE_DATA) != 0 {
            return ContentPolicy {
                bypass_ime: false,
                field: Field::Text,
                learning: false,
            };
        }
        ContentPolicy::default()
    }

    fn floor_char_boundary(s: &str, idx: usize) -> usize {
        let mut i = idx.min(s.len());
        while i > 0 && !s.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    pub fn utf8_delete_bytes_before(
        surrounding_text: &str,
        cursor_bytes: u32,
        delete_code_points: i32,
    ) -> u32 {
        if delete_code_points <= 0 || surrounding_text.is_empty() || cursor_bytes == 0 {
            return 0;
        }
        let bytes = surrounding_text.as_bytes();
        let mut pos = floor_char_boundary(surrounding_text, cursor_bytes as usize);
        let start = pos;
        let mut remaining = delete_code_points;
        while pos > 0 && remaining > 0 {
            pos -= 1;
            while pos > 0 && (bytes[pos] & 0xc0) == 0x80 {
                pos -= 1;
            }
            remaining -= 1;
        }
        (start - pos) as u32
    }

    pub fn build_preedit_payload(preedit: &Preedit, unfinished: &str) -> PreeditPayload {
        let mut out = PreeditPayload::default();
        let mut byte_offset: u32 = 0;
        for seg in &preedit.segments {
            let len = seg.text.len() as u32;
            out.text.push_str(&seg.text);
            if len > 0 {
                if seg.underline {
                    out.styles.push(PreeditStyleSpan {
                        index: byte_offset,
                        length: len,
                        style: PREEDIT_STYLE_UNDERLINE,
                    });
                }
                if seg.highlight {
                    out.styles.push(PreeditStyleSpan {
                        index: byte_offset,
                        length: len,
                        style: PREEDIT_STYLE_HIGHLIGHT,
                    });
                }
            }
            byte_offset += len;
        }
        out.commit_text = unfinished.to_string();
        if out.text.is_empty() {
            out.cursor_bytes = 0;
        } else if preedit.cursor < 0 {
            out.cursor_bytes = out.text.len() as i32;
        } else {
            out.cursor_bytes = (preedit.cursor as usize).min(out.text.len()) as i32;
        }
        out
    }

    pub fn normalize_app_id(app_id: &str, resource_name: &str) -> String {
        let mut chosen = if !app_id.is_empty() { app_id } else { resource_name };
        if let Some(stripped) = chosen.strip_suffix(".desktop") {
            chosen = stripped;
        }
        if chosen.is_empty() {
            "wayland-unknown".to_string()
        } else {
            chosen.to_string()
        }
    }

    pub fn output_logical_width(
        mode_width: i32,
        mode_height: i32,
        transform: i32,
        scale: i32,
    ) -> f32 {
        let rotated = matches!(
            transform,
            OUTPUT_TRANSFORM_90
                | OUTPUT_TRANSFORM_270
                | OUTPUT_TRANSFORM_FLIPPED_90
                | OUTPUT_TRANSFORM_FLIPPED_270
        );
        let horiz_px = if rotated { mode_height } else { mode_width };
        if horiz_px <= 0 {
            return 0.0;
        }
        (horiz_px as f32) / (scale.max(1) as f32)
    }

    struct WindowEntry {
        id: u64,
        from_observer: bool,
        app_id: String,
        resource_name: String,
        state: u32,
    }

    pub struct WindowFocusTracker {
        windows: Vec<WindowEntry>,
        active_id: u64,
        last_active_flag: u32,
        active_app_id: String,
    }

    impl Default for WindowFocusTracker {
        fn default() -> Self {
            Self {
                windows: Vec::new(),
                active_id: 0,
                last_active_flag: 1,
                active_app_id: "wayland-unknown".to_string(),
            }
        }
    }

    impl WindowFocusTracker {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn add_window(&mut self, id: u64, from_observer: bool) {
            if self.windows.iter().any(|w| w.id == id) {
                return;
            }
            self.windows.push(WindowEntry {
                id,
                from_observer,
                app_id: String::new(),
                resource_name: String::new(),
                state: 0,
            });
        }

        pub fn remove_window(&mut self, id: u64) {
            let before = self.windows.len();
            self.windows.retain(|w| w.id != id);
            if self.windows.len() == before {
                return;
            }
            if self.active_id == id {
                self.active_id = 0;
                self.recompute_fallback(self.last_active_flag);
            }
        }

        pub fn remove_observer_windows(&mut self) {
            self.windows.retain(|w| !w.from_observer);
            if self.active_id != 0 && !self.windows.iter().any(|w| w.id == self.active_id) {
                self.active_id = 0;
                self.recompute_fallback(self.last_active_flag);
            }
        }

        pub fn set_app_id(&mut self, id: u64, app_id: &str) {
            if let Some(e) = self.windows.iter_mut().find(|w| w.id == id) {
                e.app_id = app_id.to_string();
                if self.active_id == id {
                    let next = normalize_app_id(&e.app_id, &e.resource_name);
                    self.active_app_id = next;
                }
            }
        }

        pub fn set_resource_name(&mut self, id: u64, resource_name: &str) {
            if let Some(e) = self.windows.iter_mut().find(|w| w.id == id) {
                e.resource_name = resource_name.to_string();
                if self.active_id == id {
                    let next = normalize_app_id(&e.app_id, &e.resource_name);
                    self.active_app_id = next;
                }
            }
        }

        pub fn set_state(&mut self, id: u64, flags: u32, active_flag: u32) -> bool {
            self.last_active_flag = active_flag;
            let Some(idx) = self.windows.iter().position(|w| w.id == id) else {
                return false;
            };
            let was_active = (self.windows[idx].state & active_flag) != 0;
            let now_active = (flags & active_flag) != 0;
            self.windows[idx].state = flags;

            if now_active && !was_active {
                self.active_id = id;
                let next = normalize_app_id(
                    &self.windows[idx].app_id,
                    &self.windows[idx].resource_name,
                );
                if next != self.active_app_id {
                    self.active_app_id = next;
                    return true;
                }
                return false;
            }
            if !now_active && self.active_id == id {
                self.active_id = 0;
                return self.recompute_fallback(active_flag);
            }
            if now_active && self.active_id == 0 {
                self.active_id = id;
                let next = normalize_app_id(
                    &self.windows[idx].app_id,
                    &self.windows[idx].resource_name,
                );
                if next != self.active_app_id {
                    self.active_app_id = next;
                    return true;
                }
                return false;
            }
            false
        }

        pub fn active_app_id(&self) -> &str {
            &self.active_app_id
        }

        pub fn has_active_window(&self) -> bool {
            self.active_id != 0
        }

        pub fn size(&self) -> usize {
            self.windows.len()
        }

        fn recompute_fallback(&mut self, active_flag: u32) -> bool {
            if let Some(w) = self.windows.iter().find(|w| (w.state & active_flag) != 0) {
                self.active_id = w.id;
                let next = normalize_app_id(&w.app_id, &w.resource_name);
                if next != self.active_app_id {
                    self.active_app_id = next;
                    return true;
                }
            }
            false
        }
    }
}

/// Abstract output sink for zwp_input_method_context_v1 requests and repeat timer control.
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
const SHIFT_TAP_WINDOW: Duration = Duration::from_millis(500);
const CANCEL_SHIFT_MODS: u32 = modifier::CTRL | modifier::ALT | modifier::SUPER | modifier::NO_TAP;

fn is_shift_sym(sym: u32) -> bool {
    sym == keysym::SHIFT_L || sym == keysym::SHIFT_R
}

struct SessionState {
    active: bool,
    serial: u32,
    active_app_id: String,

    content_hint: u32,
    content_purpose: u32,
    policy: wayland::ContentPolicy,

    surrounding_text: String,
    surrounding_cursor: u32,
    surrounding_anchor: u32,
    has_surrounding: bool,
    has_pushed_context: bool,
    last_context_lang: Lang,
    last_context: SurroundingContext,
    context_push_count: u64,

    forwarded_keys: HashSet<u32>,
    swallowed_keys: HashSet<u32>,

    repeat_rate: i32,
    repeat_delay: i32,
    repeating_key: Option<u32>,
    repeat_sym: u32,
    repeat_mods: u32,
    repeat_time: u32,
    repeat_pending_delay_ms: u32,

    client_preedit_visible: bool,
    last_client_preedit: wayland::PreeditPayload,
    activated_at: Instant,
    app_id_settled_in_session: bool,
    session_user_override: bool,
    unsettled_shift_sym: u32,
    unsettled_shift_at: Instant,
    pending_unsettled_shift_tap_sym: u32,
}

pub struct WaylandImSession {
    app: Rc<SebTypeApp>,
    sink: RefCell<Weak<dyn WaylandContextSink>>,
    clock: SessionClock,
    state: RefCell<SessionState>,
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

    fn sink(&self) -> Option<Rc<dyn WaylandContextSink>> {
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
                if st.active && !st.app_id_settled_in_session && !norm.is_empty() && norm != "wayland-unknown" {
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
                    let within_grace = now.saturating_duration_since(st.activated_at) <= LATE_APP_ID_GRACE;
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
            st.surrounding_text.clear();
            st.surrounding_cursor = 0;
            st.surrounding_anchor = 0;
            st.has_surrounding = false;
            st.has_pushed_context = false;
            st.last_context = SurroundingContext::default();
            st.forwarded_keys.clear();
            st.swallowed_keys.clear();
            st.client_preedit_visible = false;
            st.last_client_preedit = wayland::PreeditPayload::default();
            st.activated_at = now;
            st.app_id_settled_in_session =
                app_id_synced && !st.active_app_id.is_empty() && st.active_app_id != "wayland-unknown";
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
        st.surrounding_text.clear();
        st.surrounding_cursor = 0;
        st.surrounding_anchor = 0;
        st.has_surrounding = false;
        st.has_pushed_context = false;
        st.last_context = SurroundingContext::default();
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

    fn floor_char_boundary(s: &str, idx: usize) -> usize {
        let mut i = idx.min(s.len());
        while i > 0 && !s.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    pub fn on_surrounding_text(&self, text: &str, cursor_bytes: u32, anchor_bytes: u32) {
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
        let cursor = Self::floor_char_boundary(text, cursor_bytes as usize) as u32;
        let anchor = Self::floor_char_boundary(text, anchor_bytes as usize) as u32;
        st.surrounding_text = text.to_string();
        st.surrounding_cursor = cursor;
        st.surrounding_anchor = anchor;
        st.has_surrounding = true;
    }

    pub fn on_content_type(&self, hint: u32, purpose: u32) {
        let mut st = self.state.borrow_mut();
        st.content_hint = hint;
        st.content_purpose = purpose;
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

    fn mode_snapshot(&self) -> (Lang, bool, bool, bool) {
        self.app.with_core_mut(|c| {
            let lang = c.language();
            let latin = c.latin();
            let alt = c.alternate();
            let composing = c.running(lang).map(|e| e.composing()).unwrap_or(false);
            (lang, latin, alt, composing)
        })
    }

    pub fn on_key(
        self: &Rc<Self>,
        time: u32,
        keycode: u32,
        sym: u32,
        mods: u32,
        state: u32,
        key_repeats: bool,
    ) {
        let Some(sink) = self.sink() else {
            return;
        };
        let (active, repeat_rate, bypass_ime, serial) = {
            let st = self.state.borrow();
            (st.active, st.repeat_rate, st.policy.bypass_ime, st.serial)
        };
        if !active {
            return;
        }

        let pressed = state == wayland::KEY_STATE_PRESSED;
        let repeated = state == wayland::KEY_STATE_REPEATED;
        let released = state == wayland::KEY_STATE_RELEASED;
        if !pressed && !repeated && !released {
            return;
        }

        if repeated && repeat_rate > 0 {
            return;
        }

        if bypass_ime {
            self.cancel_repeat();
            let forward_state = {
                let mut st = self.state.borrow_mut();
                if pressed || repeated {
                    let was_swallowed = st.swallowed_keys.remove(&keycode);
                    st.forwarded_keys.insert(keycode);
                    if repeated && was_swallowed {
                        wayland::KEY_STATE_PRESSED
                    } else {
                        state
                    }
                } else {
                    st.forwarded_keys.remove(&keycode);
                    st.swallowed_keys.remove(&keycode);
                    state
                }
            };
            sink.send_forward_key(serial, time, keycode, forward_state);
            return;
        }

        let fe: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;

        if pressed || repeated {
            if pressed {
                self.cancel_repeat();
            }
            let now = (self.clock)();
            {
                let mut st = self.state.borrow_mut();
                if is_shift_sym(sym) {
                    if (mods & CANCEL_SHIFT_MODS) != 0 {
                        st.unsettled_shift_sym = 0;
                    } else if st.unsettled_shift_sym == sym {
                        // auto-repeat of held Shift
                    } else if st.unsettled_shift_sym != 0 {
                        st.unsettled_shift_sym = 0;
                    } else {
                        st.unsettled_shift_sym = sym;
                        st.unsettled_shift_at = now;
                    }
                } else {
                    st.unsettled_shift_sym = 0;
                }
            }

            if sym == keysym::BACK_SPACE && (mods & modifier::CTRL) != 0 {
                let ctx_opt = {
                    let st = self.state.borrow();
                    if !st.surrounding_text.is_empty() {
                        let clamped =
                            Self::floor_char_boundary(&st.surrounding_text, st.surrounding_cursor as usize);
                        Some((
                            st.surrounding_text[..clamped].to_string(),
                            st.surrounding_anchor != st.surrounding_cursor,
                        ))
                    } else {
                        None
                    }
                };
                if let Some((before, sel)) = ctx_opt {
                    self.invalidate_pushed_context();
                    self.app.with_core_mut(|c| c.set_context(&before, "", sel));
                }
            }

            let before = self.mode_snapshot();
            let caps_before = self.app.with_core(|c| c.caps_lock());
            let mut k = Key::new(sym, mods, false);
            k.repeat = repeated;
            if types_text(&k) {
                let need_push = {
                    let st = self.state.borrow();
                    st.has_surrounding && !st.has_pushed_context
                };
                if need_push {
                    self.forward_surrounding_context(true);
                }
            }
            if !is_modifier(sym) {
                self.invalidate_pushed_context();
            }
            let taken = self.app.process_key(&k, Some(&fe));
            let after = self.mode_snapshot();
            let caps_after = self.app.with_core(|c| c.caps_lock());

            if after.0 != before.0 {
                self.invalidate_pushed_context();
                self.forward_surrounding_context(false);
            } else if !is_modifier(sym) && sym != keysym::CAPS_LOCK && !taken {
                let mut st = self.state.borrow_mut();
                st.surrounding_text.clear();
                st.surrounding_cursor = 0;
                st.surrounding_anchor = 0;
                st.has_surrounding = false;
            }

            if after.0 != before.0
                || after.1 != before.1
                || after.2 != before.2
                || after.3
                || (sym == keysym::CAPS_LOCK && caps_after != caps_before)
            {
                let mut st = self.state.borrow_mut();
                st.session_user_override = true;
                st.pending_unsettled_shift_tap_sym = 0;
            }

            if taken {
                if pressed {
                    let arm_delay = {
                        let mut st = self.state.borrow_mut();
                        st.forwarded_keys.remove(&keycode);
                        st.swallowed_keys.insert(keycode);
                        if st.repeat_rate > 0 && key_repeats {
                            let delay = st.repeat_delay.max(1) as u32;
                            st.repeating_key = Some(keycode);
                            st.repeat_sym = sym;
                            st.repeat_mods = mods;
                            st.repeat_time = time;
                            st.repeat_pending_delay_ms = delay;
                            Some(delay)
                        } else {
                            None
                        }
                    };
                    if let Some(delay) = arm_delay {
                        sink.arm_repeat_timer(delay);
                    }
                }
            } else {
                let (cur_serial, forward_state) = {
                    let mut st = self.state.borrow_mut();
                    let was_swallowed = st.swallowed_keys.remove(&keycode);
                    st.forwarded_keys.insert(keycode);
                    let fstate = if repeated && was_swallowed {
                        wayland::KEY_STATE_PRESSED
                    } else {
                        state
                    };
                    (st.serial, fstate)
                };
                sink.send_forward_key(cur_serial, time, keycode, forward_state);
            }
            return;
        }

        // Key release.
        if self.state.borrow().repeating_key == Some(keycode) {
            self.cancel_repeat();
        }

        let before = self.mode_snapshot();
        let k = Key::new(sym, mods, true);
        let _ = self.app.process_key(&k, Some(&fe));
        let after = self.mode_snapshot();
        if after.0 != before.0 || after.1 != before.1 || after.2 != before.2 {
            let mut st = self.state.borrow_mut();
            st.session_user_override = true;
            st.pending_unsettled_shift_tap_sym = 0;
        }
        if is_shift_sym(sym) {
            let now = (self.clock)();
            let (is_en, caps) = self
                .app
                .with_core(|c| (c.language() == Lang::English, c.caps_lock()));
            let mut st = self.state.borrow_mut();
            let armed = std::mem::take(&mut st.unsettled_shift_sym);
            if armed == sym
                && !st.app_id_settled_in_session
                && !st.session_user_override
                && now.saturating_duration_since(st.activated_at) <= LATE_APP_ID_GRACE
                && is_en
                && (mods & CANCEL_SHIFT_MODS) == 0
                && (mods & modifier::LOCK) == 0
                && !caps
                && now.saturating_duration_since(st.unsettled_shift_at) <= SHIFT_TAP_WINDOW
            {
                st.pending_unsettled_shift_tap_sym = if st.pending_unsettled_shift_tap_sym != 0 {
                    0
                } else {
                    sym
                };
            }
        }

        let (should_forward, cur_serial) = {
            let mut st = self.state.borrow_mut();
            let fwd = if st.forwarded_keys.remove(&keycode) {
                true
            } else if st.swallowed_keys.remove(&keycode) {
                false
            } else {
                true
            };
            (fwd, st.serial)
        };
        if should_forward {
            sink.send_forward_key(cur_serial, time, keycode, wayland::KEY_STATE_RELEASED);
        }
    }

    pub fn on_repeat_timer_tick(self: &Rc<Self>) {
        let Some(sink) = self.sink() else {
            self.cancel_repeat();
            return;
        };
        let params = {
            let st = self.state.borrow();
            if !st.active || st.policy.bypass_ime || st.repeat_rate <= 0 {
                None
            } else {
                st.repeating_key.map(|kc| (kc, st.repeat_sym, st.repeat_mods))
            }
        };
        let Some((keycode, sym, mods)) = params else {
            self.cancel_repeat();
            return;
        };

        if sym == keysym::BACK_SPACE && (mods & modifier::CTRL) != 0 {
            let ctx_opt = {
                let st = self.state.borrow();
                if !st.surrounding_text.is_empty() {
                    let clamped =
                        Self::floor_char_boundary(&st.surrounding_text, st.surrounding_cursor as usize);
                    Some((
                        st.surrounding_text[..clamped].to_string(),
                        st.surrounding_anchor != st.surrounding_cursor,
                    ))
                } else {
                    None
                }
            };
            if let Some((before, sel)) = ctx_opt {
                self.app.with_core_mut(|c| c.set_context(&before, "", sel));
            }
        }

        let mut k = Key::new(sym, mods, false);
        k.repeat = true;
        let fe: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        let taken = self.app.process_key(&k, Some(&fe));

        let next_step = {
            let mut st = self.state.borrow_mut();
            if !st.active
                || st.policy.bypass_ime
                || st.repeating_key != Some(keycode)
                || st.repeat_rate <= 0
            {
                None
            } else {
                st.repeat_time = st.repeat_time.wrapping_add(st.repeat_pending_delay_ms);
                let time = st.repeat_time;
                let serial = st.serial;
                if !taken && !is_modifier(sym) && sym != keysym::CAPS_LOCK {
                    st.surrounding_text.clear();
                    st.surrounding_cursor = 0;
                    st.surrounding_anchor = 0;
                    st.has_surrounding = false;
                    st.has_pushed_context = false;
                    st.last_context = SurroundingContext::default();
                }
                let interval_ms = (1000 / st.repeat_rate).max(1) as u32;
                st.repeat_pending_delay_ms = interval_ms;
                Some((serial, time, interval_ms))
            }
        };

        let Some((serial, time, interval_ms)) = next_step else {
            self.cancel_repeat();
            return;
        };
        if !taken {
            sink.send_forward_key(serial, time, keycode, wayland::KEY_STATE_PRESSED);
            sink.send_forward_key(serial, time, keycode, wayland::KEY_STATE_RELEASED);
        }
        sink.arm_repeat_timer(interval_ms);
    }

    fn cancel_repeat(&self) {
        let had = {
            let mut st = self.state.borrow_mut();
            let had = st.repeating_key.take().is_some();
            if had {
                st.repeat_time = 0;
                st.repeat_pending_delay_ms = 0;
            }
            had
        };
        if had {
            if let Some(sink) = self.sink() {
                sink.disarm_repeat_timer();
            }
        }
    }

    fn clear_client_preedit(&self) {
        let serial = {
            let mut st = self.state.borrow_mut();
            if !st.client_preedit_visible && st.last_client_preedit.text.is_empty() {
                return;
            }
            st.client_preedit_visible = false;
            st.last_client_preedit = wayland::PreeditPayload::default();
            st.serial
        };
        if let Some(sink) = self.sink() {
            sink.send_preedit_string(serial, "", "");
        }
    }

    fn apply_scope(&self) {
        let (app_id, named) = {
            let st = self.state.borrow();
            let named = st.app_id_settled_in_session
                && !st.active_app_id.is_empty()
                && st.active_app_id != "wayland-unknown";
            (st.active_app_id.clone(), named)
        };
        self.app.with_core_mut(|c| c.set_scope(&app_id, named));
    }

    fn invalidate_pushed_context(&self) {
        let mut st = self.state.borrow_mut();
        st.has_pushed_context = false;
        st.last_context = SurroundingContext::default();
    }

    fn forward_surrounding_context(&self, allow_start: bool) {
        let (active, has_surr, policy, text, cursor, anchor) = {
            let st = self.state.borrow();
            (
                st.active,
                st.has_surrounding,
                st.policy,
                st.surrounding_text.clone(),
                st.surrounding_cursor,
                st.surrounding_anchor,
            )
        };
        if !active || !has_surr || policy.bypass_ime || policy.field == Field::Password {
            return;
        }
        let (field_pw, lang, skip) = self.app.with_core_mut(|c| {
            let field_pw = c.field() == Field::Password;
            let lang = c.language();
            let skip = match c.running(lang) {
                None => !allow_start || lang == Lang::English,
                Some(e) => e.composing(),
            };
            (field_pw, lang, skip)
        });
        if field_pw || skip {
            return;
        }

        let next = extract_surrounding_context(
            &text,
            cursor,
            anchor,
            MAX_SURROUNDING_BEFORE_BYTES,
            MAX_SURROUNDING_AFTER_BYTES,
        );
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
        self.app
            .with_core_mut(|c| c.set_context(&next.before, &next.after, next.selection));
    }

    fn apply_content_policy(&self) {
        let (next, changed, active) = {
            let mut st = self.state.borrow_mut();
            let next = wayland::content_policy_from_text_input(st.content_hint, st.content_purpose);
            let changed = next != st.policy;
            st.policy = next;
            if next.bypass_ime || next.field == Field::Password {
                st.surrounding_text.clear();
                st.surrounding_cursor = 0;
                st.surrounding_anchor = 0;
                st.has_surrounding = false;
                st.has_pushed_context = false;
                st.last_context = SurroundingContext::default();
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

impl FrontendSink for WaylandImSession {
    fn wants_preedit_in_panel(&self, _lang: Lang, _pinyin_row_setting: bool) -> bool {
        false
    }

    fn apply_update(&self, u: &PanelUpdate) {
        let Some(sink) = self.sink() else {
            return;
        };
        let (active, serial) = {
            let st = self.state.borrow();
            (st.active, st.serial)
        };
        if !active {
            return;
        }

        if u.delete_before > 0 {
            let del_bytes = {
                let mut st = self.state.borrow_mut();
                let clamped =
                    Self::floor_char_boundary(&st.surrounding_text, st.surrounding_cursor as usize);
                let del = wayland::utf8_delete_bytes_before(
                    &st.surrounding_text,
                    clamped as u32,
                    u.delete_before,
                );
                if del > 0 {
                    let start =
                        Self::floor_char_boundary(&st.surrounding_text, clamped.saturating_sub(del as usize));
                    if start < clamped {
                        st.surrounding_text.drain(start..clamped);
                    }
                    st.surrounding_cursor = start as u32;
                    st.surrounding_anchor = start as u32;
                    (clamped - start) as u32
                } else {
                    0
                }
            };
            if del_bytes > 0 {
                sink.send_delete_surrounding_text(-(del_bytes as i32), del_bytes);
            }
        }

        if !u.commit.is_empty() {
            if self.state.borrow().client_preedit_visible {
                self.clear_client_preedit();
            }
            sink.send_commit_string(serial, &u.commit);
            let mut st = self.state.borrow_mut();
            st.surrounding_text.clear();
            st.surrounding_cursor = 0;
            st.surrounding_anchor = 0;
            st.has_surrounding = false;
            st.has_pushed_context = false;
            st.last_context = SurroundingContext::default();
        }

        if u.preedit_in_panel {
            if self.state.borrow().client_preedit_visible {
                self.clear_client_preedit();
            }
        } else {
            let payload = wayland::build_preedit_payload(&u.preedit, &u.unfinished);
            if payload.text.is_empty() {
                self.clear_client_preedit();
            } else {
                let should_send = {
                    let st = self.state.borrow();
                    !st.client_preedit_visible || payload != st.last_client_preedit
                };
                if should_send {
                    for span in &payload.styles {
                        sink.send_preedit_styling(span.index, span.length, span.style);
                    }
                    sink.send_preedit_cursor(payload.cursor_bytes);
                    sink.send_preedit_string(serial, &payload.text, &payload.commit_text);
                    let mut st = self.state.borrow_mut();
                    st.client_preedit_visible = true;
                    st.last_client_preedit = payload;
                }
            }
        }

        if !u.hold_panel {
            let mut popup_update = u.clone();
            popup_update.preedit_in_panel = self
                .app
                .with_core(|c| c.language() == Lang::Chinese && c.settings().pinyin_row);
            sink.on_popup_update(&popup_update);
        }
    }

    fn hide_notice(&self) {
        if let Some(sink) = self.sink() {
            sink.on_popup_hide_notice();
        }
    }
}

#[cfg(has_system_libs)]
pub mod live {
    use super::*;

    struct DisplaySourceInner {
        display: *mut wl::wl_display,
        io_source: *mut sd_event_source,
        sync_cb: *mut wl::wl_callback,
        on_disconnect: Option<Rc<dyn Fn()>>,
        read_prepared: bool,
        syncing: bool,
    }

    pub struct WaylandDisplaySource {
        inner: Box<RefCell<DisplaySourceInner>>,
    }

    impl Default for WaylandDisplaySource {
        fn default() -> Self {
            Self::new()
        }
    }

    impl WaylandDisplaySource {
        pub fn new() -> Self {
            Self {
                inner: Box::new(RefCell::new(DisplaySourceInner {
                    display: ptr::null_mut(),
                    io_source: ptr::null_mut(),
                    sync_cb: ptr::null_mut(),
                    on_disconnect: None,
                    read_prepared: false,
                    syncing: false,
                })),
            }
        }

        pub fn attached(&self) -> bool {
            !self.inner.borrow().io_source.is_null()
        }

        pub fn read_prepared(&self) -> bool {
            self.inner.borrow().read_prepared
        }

        pub fn attach(
            &self,
            event: *mut sd_event,
            display: *mut wl::wl_display,
            on_disconnect: Rc<dyn Fn()>,
        ) -> bool {
            self.detach();
            if event.is_null() || display.is_null() {
                return false;
            }
            let fd = unsafe { wl::wl_display_get_fd(display) };
            if fd < 0 {
                return false;
            }

            let userdata = (&*self.inner as *const RefCell<DisplaySourceInner>) as *mut c_void;
            let mut io_source = ptr::null_mut();
            let r = unsafe {
                sd_event_add_io(
                    event,
                    &mut io_source,
                    fd,
                    libc_sys::EPOLLIN | libc_sys::EPOLLHUP | libc_sys::EPOLLERR,
                    Some(Self::on_io),
                    userdata,
                )
            };
            if r < 0 {
                return false;
            }
            let r = unsafe { sd_event_source_set_prepare(io_source, Some(Self::on_prepare)) };
            if r < 0 {
                unsafe {
                    systemd::sd_event_source_unref(io_source);
                }
                return false;
            }
            let mut inner = self.inner.borrow_mut();
            inner.display = display;
            inner.io_source = io_source;
            inner.on_disconnect = Some(on_disconnect);
            inner.read_prepared = false;
            true
        }

        pub fn detach(&self) {
            let mut inner = self.inner.borrow_mut();
            if !inner.sync_cb.is_null() {
                unsafe { wl::wl_proxy_destroy(inner.sync_cb as *mut wl::wl_proxy) };
                inner.sync_cb = ptr::null_mut();
            }
            if inner.read_prepared && !inner.display.is_null() {
                unsafe { wl::wl_display_cancel_read(inner.display) };
                inner.read_prepared = false;
            }
            unsafe {
                systemd::unref_event_source(&mut inner.io_source);
            }
            inner.display = ptr::null_mut();
            inner.on_disconnect = None;
        }

        pub fn sync(&self, timeout_ms: i32) -> bool {
            let display = {
                let mut inner = self.inner.borrow_mut();
                if inner.display.is_null() || inner.syncing {
                    return false;
                }
                inner.syncing = true;
                if inner.read_prepared {
                    unsafe { wl::wl_display_cancel_read(inner.display) };
                    inner.read_prepared = false;
                }
                inner.display
            };

            struct SyncGuard<'a>(&'a RefCell<DisplaySourceInner>);
            impl Drop for SyncGuard<'_> {
                fn drop(&mut self) {
                    self.0.borrow_mut().syncing = false;
                }
            }
            let _guard = SyncGuard(&self.inner);

            let disconnect = || -> bool {
                let cb = self.inner.borrow().on_disconnect.clone();
                self.detach();
                if let Some(f) = cb {
                    f();
                }
                false
            };

            if unsafe { wl::wl_display_dispatch_pending(display) } < 0 {
                return disconnect();
            }
            if self.inner.borrow().display.is_null() {
                return false;
            }

            struct SyncState {
                done: bool,
            }
            unsafe extern "C" fn on_done(data: *mut c_void, _: *mut wl::wl_callback, _: u32) {
                (*(data as *mut SyncState)).done = true;
            }
            static SYNC_LISTENER: wl::wl_callback_listener = wl::wl_callback_listener {
                done: on_done,
            };

            let mut state = SyncState { done: false };
            let cb = unsafe { wl::wl_display_sync(display) };
            if cb.is_null() {
                return disconnect();
            }
            self.inner.borrow_mut().sync_cb = cb;
            unsafe {
                wl::wl_proxy_add_listener(
                    cb as *mut wl::wl_proxy,
                    (&SYNC_LISTENER as *const wl::wl_callback_listener) as *const *const c_void,
                    (&mut state as *mut SyncState) as *mut c_void,
                );
            }

            let fd = unsafe { wl::wl_display_get_fd(display) };
            if fd < 0 {
                return disconnect();
            }

            let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(0) as u64);
            while !state.done && !self.inner.borrow().display.is_null() {
                while unsafe { wl::wl_display_prepare_read(display) } != 0 {
                    if unsafe { wl::wl_display_dispatch_pending(display) } < 0 {
                        return disconnect();
                    }
                    if self.inner.borrow().display.is_null() {
                        return false;
                    }
                    if state.done {
                        break;
                    }
                }
                if state.done || self.inner.borrow().display.is_null() {
                    break;
                }

                let mut need_out = false;
                while unsafe { wl::wl_display_flush(display) } < 0 {
                    let e = libc_sys::last_errno();
                    if e == libc_sys::EAGAIN {
                        need_out = true;
                        break;
                    }
                    if e == libc_sys::EINTR {
                        continue;
                    }
                    unsafe { wl::wl_display_cancel_read(display) };
                    return disconnect();
                }

                let now = Instant::now();
                let expired = now >= deadline;
                let remain_ms = if expired {
                    0
                } else {
                    deadline
                        .saturating_duration_since(now)
                        .as_millis()
                        .max(1) as i32
                };
                let mut pfd = libc_sys::pollfd {
                    fd,
                    events: libc_sys::POLLIN | if need_out { libc_sys::POLLOUT } else { 0 },
                    revents: 0,
                };
                let pr = unsafe { libc_sys::poll(&mut pfd, 1, remain_ms) };
                if pr < 0 {
                    unsafe { wl::wl_display_cancel_read(display) };
                    if libc_sys::last_errno() == libc_sys::EINTR {
                        continue;
                    }
                    return disconnect();
                }
                if pr == 0 {
                    unsafe { wl::wl_display_cancel_read(display) };
                    break;
                }
                if (pfd.revents & (libc_sys::POLLERR | libc_sys::POLLNVAL)) != 0 {
                    unsafe { wl::wl_display_cancel_read(display) };
                    return disconnect();
                }
                if (pfd.revents & libc_sys::POLLIN) != 0 {
                    if unsafe { wl::wl_display_read_events(display) } < 0 {
                        return disconnect();
                    }
                    if unsafe { wl::wl_display_dispatch_pending(display) } < 0 {
                        return disconnect();
                    }
                    if self.inner.borrow().display.is_null() {
                        return false;
                    }
                    if expired && !state.done {
                        break;
                    }
                } else if (pfd.revents & libc_sys::POLLHUP) != 0 {
                    unsafe { wl::wl_display_cancel_read(display) };
                    return disconnect();
                } else {
                    unsafe { wl::wl_display_cancel_read(display) };
                    if expired {
                        break;
                    }
                }
            }

            let cb_to_destroy = {
                let mut inner = self.inner.borrow_mut();
                let p = inner.sync_cb;
                inner.sync_cb = ptr::null_mut();
                p
            };
            if !cb_to_destroy.is_null() {
                unsafe { wl::wl_proxy_destroy(cb_to_destroy as *mut wl::wl_proxy) };
            }
            state.done
        }

        unsafe fn detach_and_notify(cell: &RefCell<DisplaySourceInner>) {
            let cb = {
                let mut inner = cell.borrow_mut();
                if !inner.sync_cb.is_null() {
                    wl::wl_proxy_destroy(inner.sync_cb as *mut wl::wl_proxy);
                    inner.sync_cb = ptr::null_mut();
                }
                if inner.read_prepared && !inner.display.is_null() {
                    wl::wl_display_cancel_read(inner.display);
                    inner.read_prepared = false;
                }
                systemd::unref_event_source(&mut inner.io_source);
                inner.display = ptr::null_mut();
                inner.on_disconnect.take()
            };
            if let Some(f) = cb {
                f();
            }
        }

        unsafe extern "C" fn on_prepare(src: *mut sd_event_source, userdata: *mut c_void) -> c_int {
            let cell = &*(userdata as *const RefCell<DisplaySourceInner>);
            let display = {
                let mut inner = cell.borrow_mut();
                if inner.display.is_null() {
                    return 0;
                }
                if inner.read_prepared {
                    wl::wl_display_cancel_read(inner.display);
                    inner.read_prepared = false;
                }
                inner.display
            };

            while wl::wl_display_prepare_read(display) != 0 {
                if wl::wl_display_dispatch_pending(display) < 0 {
                    Self::detach_and_notify(cell);
                    return 0;
                }
                if cell.borrow().display.is_null() {
                    return 0;
                }
            }
            cell.borrow_mut().read_prepared = true;

            let mut events = libc_sys::EPOLLIN | libc_sys::EPOLLHUP | libc_sys::EPOLLERR;
            if wl::wl_display_flush(display) < 0 {
                if libc_sys::last_errno() == libc_sys::EAGAIN {
                    events |= libc_sys::EPOLLOUT;
                } else {
                    wl::wl_display_cancel_read(display);
                    cell.borrow_mut().read_prepared = false;
                    Self::detach_and_notify(cell);
                    return 0;
                }
            }
            sd_event_source_set_io_events(src, events);
            0
        }

        unsafe extern "C" fn on_io(
            _src: *mut sd_event_source,
            _fd: c_int,
            revents: u32,
            userdata: *mut c_void,
        ) -> c_int {
            let cell = &*(userdata as *const RefCell<DisplaySourceInner>);
            let display = cell.borrow().display;
            if display.is_null() {
                return 0;
            }

            if (revents & (libc_sys::EPOLLHUP | libc_sys::EPOLLERR)) != 0 {
                Self::detach_and_notify(cell);
                return 0;
            }

            if (revents & libc_sys::EPOLLIN) != 0 {
                let was_prepared = {
                    let mut inner = cell.borrow_mut();
                    let w = inner.read_prepared;
                    inner.read_prepared = false;
                    w
                };
                if was_prepared && wl::wl_display_read_events(display) < 0 {
                    Self::detach_and_notify(cell);
                    return 0;
                }
                if wl::wl_display_dispatch_pending(display) < 0 {
                    Self::detach_and_notify(cell);
                    return 0;
                }
                if cell.borrow().display.is_null() {
                    return 0;
                }
            } else {
                let mut inner = cell.borrow_mut();
                if inner.read_prepared {
                    wl::wl_display_cancel_read(display);
                    inner.read_prepared = false;
                }
            }

            if (revents & libc_sys::EPOLLOUT) != 0 {
                if wl::wl_display_flush(display) < 0 && libc_sys::last_errno() != libc_sys::EAGAIN {
                    Self::detach_and_notify(cell);
                    return 0;
                }
            }
            0
        }
    }

    impl Drop for WaylandDisplaySource {
        fn drop(&mut self) {
            self.detach();
        }
    }

    struct TrackedWindow {
        owner: *const WaylandIm,
        id: u64,
        from_observer: bool,
        proxy: *mut org_kde_plasma_window,
    }

    struct TrackedOutput {
        owner: *const WaylandIm,
        global_name: u32,
        proxy: *mut wl::wl_output,
        mode_width: i32,
        mode_height: i32,
        transform: i32,
        scale: i32,
    }

    struct WaylandImState {
        display: *mut wl::wl_display,
        registry: *mut wl::wl_registry,
        observer_display: *mut wl::wl_display,
        observer_registry: *mut wl::wl_registry,
        compositor: *mut wl::wl_compositor,
        shm: *mut wl::wl_shm,
        seat: *mut wl::wl_seat,
        input_method: *mut zwp_input_method_v1,
        input_panel: *mut zwp_input_panel_v1,
        viewporter: *mut wp_viewporter,
        fractional_scale_mgr: *mut wp_fractional_scale_manager_v1,
        primary_pwm: *mut org_kde_plasma_window_management,
        observer_pwm: *mut org_kde_plasma_window_management,
        ctx: *mut zwp_input_method_context_v1,
        grab: *mut wl::wl_keyboard,
        grab_version: u32,

        xkb_ctx: *mut xkb::xkb_context,
        xkb_keymap: *mut xkb::xkb_keymap,
        xkb_state: *mut xkb::xkb_state,
        shift_idx: xkb::xkb_mod_index_t,
        lock_idx: xkb::xkb_mod_index_t,
        ctrl_idx: xkb::xkb_mod_index_t,
        alt_idx: xkb::xkb_mod_index_t,
        super_idx: xkb::xkb_mod_index_t,

        repeat_timer: *mut sd_event_source,
        next_window_id: u64,
        focus_tracker: wayland::WindowFocusTracker,
        windows: Vec<Box<TrackedWindow>>,
        outputs: Vec<Box<TrackedOutput>>,
        popup: Option<Rc<WaylandPopup>>,
    }

    pub struct WaylandIm {
        app: Rc<SebTypeApp>,
        event: *mut sd_event,
        popup_controller: Option<Rc<PopupController>>,
        session: Rc<WaylandImSession>,
        primary_loop: WaylandDisplaySource,
        observer_loop: WaylandDisplaySource,
        state: RefCell<WaylandImState>,
    }

    impl WaylandIm {
        pub fn new(
            app: Rc<SebTypeApp>,
            event: *mut sd_event,
            popup_controller: Option<Rc<PopupController>>,
        ) -> Rc<Self> {
            let session = WaylandImSession::new(Rc::clone(&app), Weak::<Self>::new(), None);
            let me = Rc::new(Self {
                app,
                event,
                popup_controller,
                session,
                primary_loop: WaylandDisplaySource::new(),
                observer_loop: WaylandDisplaySource::new(),
                state: RefCell::new(WaylandImState {
                    display: ptr::null_mut(),
                    registry: ptr::null_mut(),
                    observer_display: ptr::null_mut(),
                    observer_registry: ptr::null_mut(),
                    compositor: ptr::null_mut(),
                    shm: ptr::null_mut(),
                    seat: ptr::null_mut(),
                    input_method: ptr::null_mut(),
                    input_panel: ptr::null_mut(),
                    viewporter: ptr::null_mut(),
                    fractional_scale_mgr: ptr::null_mut(),
                    primary_pwm: ptr::null_mut(),
                    observer_pwm: ptr::null_mut(),
                    ctx: ptr::null_mut(),
                    grab: ptr::null_mut(),
                    grab_version: 1,
                    xkb_ctx: ptr::null_mut(),
                    xkb_keymap: ptr::null_mut(),
                    xkb_state: ptr::null_mut(),
                    shift_idx: xkb::XKB_MOD_INVALID,
                    lock_idx: xkb::XKB_MOD_INVALID,
                    ctrl_idx: xkb::XKB_MOD_INVALID,
                    alt_idx: xkb::XKB_MOD_INVALID,
                    super_idx: xkb::XKB_MOD_INVALID,
                    repeat_timer: ptr::null_mut(),
                    next_window_id: 1,
                    focus_tracker: wayland::WindowFocusTracker::new(),
                    windows: Vec::new(),
                    outputs: Vec::new(),
                    popup: None,
                }),
            });
            let weak_sink: Weak<dyn WaylandContextSink> = Rc::downgrade(&me) as Weak<dyn WaylandContextSink>;
            me.session.set_sink(weak_sink);
            me
        }

        pub fn connected(&self) -> bool {
            !self.state.borrow().display.is_null()
        }

        pub fn has_input_method(&self) -> bool {
            !self.state.borrow().input_method.is_null()
        }

        pub fn has_window_management(&self) -> bool {
            let st = self.state.borrow();
            !st.primary_pwm.is_null() || !st.observer_pwm.is_null()
        }

        pub fn start(self: &Rc<Self>) -> bool {
            if self.event.is_null() || self.app.options().headless {
                return false;
            }
            let had_wl_socket = std::env::var("WAYLAND_SOCKET")
                .map(|v| !v.is_empty())
                .unwrap_or(false);
            let had_wl_display = std::env::var("WAYLAND_DISPLAY")
                .map(|v| !v.is_empty())
                .unwrap_or(false);
            if !had_wl_socket && !had_wl_display {
                return false;
            }

            let xkb_ctx = unsafe { xkb::xkb_context_new(xkb::XKB_CONTEXT_NO_FLAGS) };
            if xkb_ctx.is_null() {
                eprintln!("sebtype-im: xkb_context_new failed");
                return false;
            }
            self.state.borrow_mut().xkb_ctx = xkb_ctx;

            let display = unsafe { wl::wl_display_connect(ptr::null()) };
            if display.is_null() {
                eprintln!("sebtype-im: wl_display_connect failed; running without Wayland IM");
                self.cleanup_xkb();
                return false;
            }
            let registry = unsafe { wl::wl_display_get_registry(display) };
            {
                let mut st = self.state.borrow_mut();
                st.display = display;
                st.registry = registry;
            }

            static PRIMARY_REG_LISTENER: wl::wl_registry_listener = wl::wl_registry_listener {
                global: WaylandIm::on_primary_global,
                global_remove: WaylandIm::on_primary_global_remove,
            };
            unsafe {
                wl::wl_proxy_add_listener(
                    registry as *mut wl::wl_proxy,
                    (&PRIMARY_REG_LISTENER as *const wl::wl_registry_listener) as *const *const c_void,
                    Rc::as_ptr(self) as *mut c_void,
                );
                wl::wl_display_roundtrip(display);
            }

            let weak_disc = Rc::downgrade(self);
            if !self.primary_loop.attach(
                self.event,
                display,
                Rc::new(move || {
                    if let Some(s) = weak_disc.upgrade() {
                        s.handle_primary_disconnect();
                    }
                }),
            ) {
                self.stop();
                return false;
            }

            if self.state.borrow().primary_pwm.is_null() && had_wl_socket && had_wl_display {
                self.start_observer_display();
            }

            self.maybe_create_popup();

            let weak_dbg = Rc::downgrade(self);
            self.app.add_debug_info_contributor(Rc::new(move |out: &mut String| {
                if let Some(s) = weak_dbg.upgrade() {
                    let _ = writeln!(out, "wayland_connected={}", if s.connected() { "true" } else { "false" });
                    let _ = writeln!(out, "wayland_input_method={}", if s.has_input_method() { "true" } else { "false" });
                    let _ = writeln!(out, "wayland_window_mgmt={}", if s.has_window_management() { "true" } else { "false" });
                    let _ = writeln!(out, "wayland_active={}", if s.session.is_active() { "true" } else { "false" });
                    let _ = writeln!(out, "wayland_app_id={}", s.session.active_app_id());
                }
            }));

            true
        }

        pub fn stop(&self) {
            self.cleanup_context(false);

            let had_popup = self.state.borrow_mut().popup.take().is_some();
            if had_popup {
                if let Some(pc) = &self.popup_controller {
                    pc.set_wayland_popup(None);
                }
            }

            unsafe {
                systemd::unref_event_source(&mut self.state.borrow_mut().repeat_timer);
            }

            self.stop_observer_display();

            {
                let mut st = self.state.borrow_mut();
                for w in st.windows.drain(..) {
                    if !w.proxy.is_null() {
                        unsafe { wl::org_kde_plasma_window_destroy(w.proxy) };
                    }
                }
                for o in st.outputs.drain(..) {
                    if !o.proxy.is_null() {
                        unsafe {
                            if wl::wl_proxy_get_version(o.proxy as *mut wl::wl_proxy)
                                >= wl::WL_OUTPUT_RELEASE_SINCE_VERSION
                            {
                                wl::wl_output_release(o.proxy);
                            } else {
                                wl::wl_proxy_destroy(o.proxy as *mut wl::wl_proxy);
                            }
                        }
                    }
                }
            }

            self.primary_loop.detach();

            {
                let mut st = self.state.borrow_mut();
                unsafe {
                    if !st.primary_pwm.is_null() {
                        wl::wl_proxy_destroy(st.primary_pwm as *mut wl::wl_proxy);
                        st.primary_pwm = ptr::null_mut();
                    }
                    if !st.fractional_scale_mgr.is_null() {
                        wl::wp_fractional_scale_manager_v1_destroy(st.fractional_scale_mgr);
                        st.fractional_scale_mgr = ptr::null_mut();
                    }
                    if !st.viewporter.is_null() {
                        wl::wp_viewporter_destroy(st.viewporter);
                        st.viewporter = ptr::null_mut();
                    }
                    if !st.input_panel.is_null() {
                        wl::wl_proxy_destroy(st.input_panel as *mut wl::wl_proxy);
                        st.input_panel = ptr::null_mut();
                    }
                    if !st.input_method.is_null() {
                        wl::wl_proxy_destroy(st.input_method as *mut wl::wl_proxy);
                        st.input_method = ptr::null_mut();
                    }
                    if !st.seat.is_null() {
                        wl::wl_proxy_destroy(st.seat as *mut wl::wl_proxy);
                        st.seat = ptr::null_mut();
                    }
                    if !st.shm.is_null() {
                        wl::wl_proxy_destroy(st.shm as *mut wl::wl_proxy);
                        st.shm = ptr::null_mut();
                    }
                    if !st.compositor.is_null() {
                        wl::wl_proxy_destroy(st.compositor as *mut wl::wl_proxy);
                        st.compositor = ptr::null_mut();
                    }
                    if !st.registry.is_null() {
                        wl::wl_proxy_destroy(st.registry as *mut wl::wl_proxy);
                        st.registry = ptr::null_mut();
                    }
                    if !st.display.is_null() {
                        wl::wl_display_disconnect(st.display);
                        st.display = ptr::null_mut();
                    }
                }
            }
            self.cleanup_xkb();
        }

        fn cleanup_xkb(&self) {
            let mut st = self.state.borrow_mut();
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
        }

        fn cleanup_context(&self, allow_commit: bool) {
            if !allow_commit {
                let (grab, ctx) = {
                    let mut st = self.state.borrow_mut();
                    let g = st.grab;
                    let c = st.ctx;
                    st.grab = ptr::null_mut();
                    st.ctx = ptr::null_mut();
                    (g, c)
                };
                unsafe {
                    if !grab.is_null() {
                        wl::wl_proxy_destroy(grab as *mut wl::wl_proxy);
                    }
                    if !ctx.is_null() {
                        wl::zwp_input_method_context_v1_destroy(ctx);
                    }
                }
                self.session.on_deactivate();
                return;
            }
            self.session.on_deactivate();
            let (display, grab, ctx) = {
                let mut st = self.state.borrow_mut();
                let d = st.display;
                let g = st.grab;
                let c = st.ctx;
                st.grab = ptr::null_mut();
                st.ctx = ptr::null_mut();
                (d, g, c)
            };
            unsafe {
                if !display.is_null() && wl::wl_display_get_error(display) == 0 {
                    wl::wl_display_flush(display);
                }
                if !grab.is_null() {
                    wl::wl_proxy_destroy(grab as *mut wl::wl_proxy);
                }
                if !ctx.is_null() {
                    wl::zwp_input_method_context_v1_destroy(ctx);
                }
            }
        }

        fn handle_primary_disconnect(&self) {
            self.primary_loop.detach();
            self.cleanup_context(false);
            let had_popup = self.state.borrow_mut().popup.take().is_some();
            if had_popup {
                if let Some(pc) = &self.popup_controller {
                    pc.set_wayland_popup(None);
                }
            }
            if self.app.options().kwin_managed {
                self.app.request_quit();
            }
        }

        fn start_observer_display(self: &Rc<Self>) {
            let Ok(wl_display) = std::env::var("WAYLAND_DISPLAY") else {
                return;
            };
            if wl_display.is_empty() {
                return;
            }
            let Ok(c_name) = CString::new(wl_display) else {
                return;
            };
            let obs_dpy = unsafe { wl::wl_display_connect(c_name.as_ptr()) };
            if obs_dpy.is_null() {
                return;
            }
            let obs_reg = unsafe { wl::wl_display_get_registry(obs_dpy) };
            {
                let mut st = self.state.borrow_mut();
                st.observer_display = obs_dpy;
                st.observer_registry = obs_reg;
            }
            static OBS_REG_LISTENER: wl::wl_registry_listener = wl::wl_registry_listener {
                global: WaylandIm::on_observer_global,
                global_remove: WaylandIm::on_observer_global_remove,
            };
            unsafe {
                wl::wl_proxy_add_listener(
                    obs_reg as *mut wl::wl_proxy,
                    (&OBS_REG_LISTENER as *const wl::wl_registry_listener) as *const *const c_void,
                    Rc::as_ptr(self) as *mut c_void,
                );
                wl::wl_display_roundtrip(obs_dpy);
            }
            if self.state.borrow().observer_pwm.is_null() {
                self.stop_observer_display();
                return;
            }
            let weak_obs = Rc::downgrade(self);
            if !self.observer_loop.attach(
                self.event,
                obs_dpy,
                Rc::new(move || {
                    if let Some(s) = weak_obs.upgrade() {
                        s.stop_observer_display();
                    }
                }),
            ) {
                self.stop_observer_display();
            }
        }

        fn stop_observer_display(&self) {
            self.observer_loop.detach();
            {
                let mut st = self.state.borrow_mut();
                for w in &mut st.windows {
                    if w.from_observer && !w.proxy.is_null() {
                        unsafe { wl::org_kde_plasma_window_destroy(w.proxy) };
                        w.proxy = ptr::null_mut();
                    }
                }
                st.windows.retain(|w| !w.from_observer);
                st.focus_tracker.remove_observer_windows();
            }
            self.sync_session_active_app();
            let mut st = self.state.borrow_mut();
            unsafe {
                if !st.observer_pwm.is_null() {
                    wl::wl_proxy_destroy(st.observer_pwm as *mut wl::wl_proxy);
                    st.observer_pwm = ptr::null_mut();
                }
                if !st.observer_registry.is_null() {
                    wl::wl_proxy_destroy(st.observer_registry as *mut wl::wl_proxy);
                    st.observer_registry = ptr::null_mut();
                }
                if !st.observer_display.is_null() {
                    wl::wl_display_disconnect(st.observer_display);
                    st.observer_display = ptr::null_mut();
                }
            }
        }

        fn sync_observer_display(&self) -> bool {
            if self.state.borrow().observer_display.is_null() || !self.observer_loop.attached() {
                return false;
            }
            self.observer_loop.sync(15)
        }

        fn maybe_create_popup(&self) {
            let popup = {
                let mut st = self.state.borrow_mut();
                if st.popup.is_some()
                    || st.display.is_null()
                    || st.compositor.is_null()
                    || st.shm.is_null()
                    || st.input_panel.is_null()
                {
                    return;
                }
                let p = WaylandPopup::new(
                    st.display,
                    st.compositor,
                    st.shm,
                    st.input_panel,
                    st.viewporter,
                    st.fractional_scale_mgr,
                    st.seat,
                );
                for o in &st.outputs {
                    let lw = wayland::output_logical_width(
                        o.mode_width,
                        o.mode_height,
                        o.transform,
                        o.scale,
                    );
                    if lw > 0.0 {
                        p.set_output_logical_width(o.proxy, lw);
                    }
                }
                st.popup = Some(Rc::clone(&p));
                p
            };
            if let Some(pc) = &self.popup_controller {
                pc.set_wayland_popup(Some(popup));
            }
        }

        fn sync_session_active_app(&self) {
            let active_opt = {
                let st = self.state.borrow();
                if st.focus_tracker.has_active_window() {
                    Some(st.focus_tracker.active_app_id().to_string())
                } else {
                    None
                }
            };
            if let Some(app_id) = active_opt {
                self.session.set_active_app_id(&app_id);
            } else {
                self.session.clear_active_app_scope();
            }
        }

        fn update_output_width(&self, out: &TrackedOutput) {
            let popup = self.state.borrow().popup.clone();
            if let Some(p) = popup {
                let lw = wayland::output_logical_width(
                    out.mode_width,
                    out.mode_height,
                    out.transform,
                    out.scale,
                );
                if lw > 0.0 {
                    p.set_output_logical_width(out.proxy, lw);
                }
            }
        }

        fn register_plasma_window(&self, win: *mut org_kde_plasma_window, from_observer: bool) {
            let raw_ptr = {
                let mut st = self.state.borrow_mut();
                let id = st.next_window_id;
                st.next_window_id += 1;
                st.focus_tracker.add_window(id, from_observer);
                let mut tw = Box::new(TrackedWindow {
                    owner: self as *const Self,
                    id,
                    from_observer,
                    proxy: win,
                });
                let ptr = (&mut *tw as *mut TrackedWindow) as *mut c_void;
                st.windows.push(tw);
                ptr
            };

            unsafe extern "C" fn noop_title(_: *mut c_void, _: *mut org_kde_plasma_window, _: *const c_char) {}
            unsafe extern "C" fn noop_vdesk(_: *mut c_void, _: *mut org_kde_plasma_window, _: i32) {}
            unsafe extern "C" fn noop_empty(_: *mut c_void, _: *mut org_kde_plasma_window) {}
            unsafe extern "C" fn noop_parent(_: *mut c_void, _: *mut org_kde_plasma_window, _: *mut org_kde_plasma_window) {}
            unsafe extern "C" fn noop_geom(_: *mut c_void, _: *mut org_kde_plasma_window, _: i32, _: i32, _: u32, _: u32) {}
            unsafe extern "C" fn noop_pid(_: *mut c_void, _: *mut org_kde_plasma_window, _: u32) {}
            unsafe extern "C" fn noop_app_menu(_: *mut c_void, _: *mut org_kde_plasma_window, _: *const c_char, _: *const c_char) {}

            static WIN_LISTENER: org_kde_plasma_window_listener = org_kde_plasma_window_listener {
                title_changed: noop_title,
                app_id_changed: WaylandIm::on_win_app_id_changed,
                state_changed: WaylandIm::on_win_state_changed,
                virtual_desktop_changed: noop_vdesk,
                themed_icon_name_changed: noop_title,
                unmapped: WaylandIm::on_win_unmapped,
                initial_state: noop_empty,
                parent_window: noop_parent,
                geometry: noop_geom,
                icon_changed: noop_empty,
                pid_changed: noop_pid,
                virtual_desktop_entered: noop_title,
                virtual_desktop_left: noop_title,
                application_menu: noop_app_menu,
                activity_entered: noop_title,
                activity_left: noop_title,
                resource_name_changed: WaylandIm::on_win_resource_name_changed,
                client_geometry: noop_geom,
                mapped: noop_empty,
            };
            unsafe {
                wl::wl_proxy_add_listener(
                    win as *mut wl::wl_proxy,
                    (&WIN_LISTENER as *const org_kde_plasma_window_listener) as *const *const c_void,
                    raw_ptr,
                );
            }
        }

        fn remove_plasma_window(&self, tw_ptr: *const TrackedWindow) {
            let removed = {
                let mut st = self.state.borrow_mut();
                if let Some(pos) = st
                    .windows
                    .iter()
                    .position(|w| (&**w as *const TrackedWindow) == tw_ptr)
                {
                    let w = st.windows.remove(pos);
                    if !w.proxy.is_null() {
                        unsafe { wl::org_kde_plasma_window_destroy(w.proxy) };
                    }
                    st.focus_tracker.remove_window(w.id);
                    true
                } else {
                    false
                }
            };
            if removed {
                self.sync_session_active_app();
            }
        }

        fn current_xkb_mods(&self) -> u32 {
            let st = self.state.borrow();
            if st.xkb_state.is_null() {
                return 0;
            }
            let active = |idx: xkb::xkb_mod_index_t, comp: u32| -> bool {
                idx != xkb::XKB_MOD_INVALID
                    && unsafe { xkb::xkb_state_mod_index_is_active(st.xkb_state, idx, comp) > 0 }
            };
            let mut mods = 0u32;
            if active(st.shift_idx, xkb::XKB_STATE_MODS_EFFECTIVE) {
                mods |= modifier::SHIFT;
            }
            if active(st.lock_idx, xkb::XKB_STATE_MODS_LOCKED) {
                mods |= modifier::LOCK;
            }
            if active(st.ctrl_idx, xkb::XKB_STATE_MODS_EFFECTIVE) {
                mods |= modifier::CTRL;
            }
            if active(st.alt_idx, xkb::XKB_STATE_MODS_EFFECTIVE) {
                mods |= modifier::ALT;
            }
            if active(st.super_idx, xkb::XKB_STATE_MODS_EFFECTIVE) {
                mods |= modifier::SUPER;
            }
            mods
        }

        unsafe extern "C" fn noop_show_desktop(_: *mut c_void, _: *mut org_kde_plasma_window_management, _: u32) {}
        unsafe extern "C" fn noop_stacking(_: *mut c_void, _: *mut org_kde_plasma_window_management, _: *mut wl::wl_array) {}
        unsafe extern "C" fn noop_stacking_uuid(_: *mut c_void, _: *mut org_kde_plasma_window_management, _: *const c_char) {}
        unsafe extern "C" fn noop_stacking2(_: *mut c_void, _: *mut org_kde_plasma_window_management) {}

        unsafe extern "C" fn on_primary_global(
            data: *mut c_void,
            reg: *mut wl::wl_registry,
            name: u32,
            iface: *const c_char,
            version: u32,
        ) {
            let this = &*(data as *const Self);
            let iface_str = CStr::from_ptr(iface).to_bytes();

            static IM_LISTENER: zwp_input_method_v1_listener = zwp_input_method_v1_listener {
                activate: WaylandIm::on_im_activate,
                deactivate: WaylandIm::on_im_deactivate,
            };
            static OUT_LISTENER: wl::wl_output_listener = wl::wl_output_listener {
                geometry: WaylandIm::on_output_geometry,
                mode: WaylandIm::on_output_mode,
                done: WaylandIm::on_output_done,
                scale: WaylandIm::on_output_scale,
                name: WaylandIm::on_output_name,
                description: WaylandIm::on_output_description,
            };
            static PWM_LISTENER: org_kde_plasma_window_management_listener =
                org_kde_plasma_window_management_listener {
                    show_desktop_changed: WaylandIm::noop_show_desktop,
                    window: WaylandIm::on_pwm_window,
                    stacking_order_changed: WaylandIm::noop_stacking,
                    stacking_order_uuid_changed: WaylandIm::noop_stacking_uuid,
                    window_with_uuid: WaylandIm::on_pwm_window_with_uuid,
                    stacking_order_changed_2: WaylandIm::noop_stacking2,
                };

            let mut st = this.state.borrow_mut();
            match iface_str {
                b"wl_compositor" => {
                    st.compositor = wl::wl_registry_bind(
                        reg,
                        name,
                        &raw const wl::wl_compositor_interface,
                        version.min(6),
                    ) as *mut wl::wl_compositor;
                }
                b"wl_shm" => {
                    st.shm = wl::wl_registry_bind(reg, name, &raw const wl::wl_shm_interface, 1)
                        as *mut wl::wl_shm;
                }
                b"wl_seat" => {
                    st.seat = wl::wl_registry_bind(
                        reg,
                        name,
                        &raw const wl::wl_seat_interface,
                        version.min(8),
                    ) as *mut wl::wl_seat;
                }
                b"zwp_input_method_v1" => {
                    let im = wl::wl_registry_bind(
                        reg,
                        name,
                        &raw const wl::ZWP_INPUT_METHOD_V1_INTERFACE,
                        1,
                    ) as *mut zwp_input_method_v1;
                    wl::wl_proxy_add_listener(
                        im as *mut wl::wl_proxy,
                        (&IM_LISTENER as *const zwp_input_method_v1_listener) as *const *const c_void,
                        data,
                    );
                    st.input_method = im;
                }
                b"zwp_input_panel_v1" => {
                    st.input_panel = wl::wl_registry_bind(
                        reg,
                        name,
                        &raw const wl::ZWP_INPUT_PANEL_V1_INTERFACE,
                        1,
                    ) as *mut zwp_input_panel_v1;
                }
                b"wp_viewporter" => {
                    st.viewporter = wl::wl_registry_bind(
                        reg,
                        name,
                        &raw const wl::WP_VIEWPORTER_INTERFACE,
                        1,
                    ) as *mut wp_viewporter;
                }
                b"wp_fractional_scale_manager_v1" => {
                    st.fractional_scale_mgr = wl::wl_registry_bind(
                        reg,
                        name,
                        &raw const wl::WP_FRACTIONAL_SCALE_MANAGER_V1_INTERFACE,
                        1,
                    ) as *mut wp_fractional_scale_manager_v1;
                }
                b"wl_output" => {
                    let proxy = wl::wl_registry_bind(
                        reg,
                        name,
                        &raw const wl::wl_output_interface,
                        version.min(4),
                    ) as *mut wl::wl_output;
                    let mut out = Box::new(TrackedOutput {
                        owner: this as *const Self,
                        global_name: name,
                        proxy,
                        mode_width: 0,
                        mode_height: 0,
                        transform: wl::WL_OUTPUT_TRANSFORM_NORMAL,
                        scale: 1,
                    });
                    let out_ptr = (&mut *out as *mut TrackedOutput) as *mut c_void;
                    wl::wl_proxy_add_listener(
                        proxy as *mut wl::wl_proxy,
                        (&OUT_LISTENER as *const wl::wl_output_listener) as *const *const c_void,
                        out_ptr,
                    );
                    st.outputs.push(out);
                }
                b"org_kde_plasma_window_management" => {
                    let pwm = wl::wl_registry_bind(
                        reg,
                        name,
                        &raw const wl::ORG_KDE_PLASMA_WINDOW_MANAGEMENT_INTERFACE,
                        version.min(16),
                    ) as *mut org_kde_plasma_window_management;
                    wl::wl_proxy_add_listener(
                        pwm as *mut wl::wl_proxy,
                        (&PWM_LISTENER as *const org_kde_plasma_window_management_listener)
                            as *const *const c_void,
                        data,
                    );
                    st.primary_pwm = pwm;
                }
                _ => {}
            }
        }

        unsafe extern "C" fn on_primary_global_remove(
            data: *mut c_void,
            _: *mut wl::wl_registry,
            name: u32,
        ) {
            let this = &*(data as *const Self);
            let mut st = this.state.borrow_mut();
            if let Some(pos) = st.outputs.iter().position(|o| o.global_name == name) {
                let out = st.outputs.remove(pos);
                if let Some(p) = &st.popup {
                    p.remove_output(out.proxy);
                }
                if !out.proxy.is_null() {
                    if wl::wl_proxy_get_version(out.proxy as *mut wl::wl_proxy)
                        >= wl::WL_OUTPUT_RELEASE_SINCE_VERSION
                    {
                        wl::wl_output_release(out.proxy);
                    } else {
                        wl::wl_proxy_destroy(out.proxy as *mut wl::wl_proxy);
                    }
                }
            }
        }

        unsafe extern "C" fn on_output_geometry(
            data: *mut c_void, _: *mut wl::wl_output,
            _: i32, _: i32, _: i32, _: i32, _: i32,
            _: *const c_char, _: *const c_char, transform: i32,
        ) {
            let out = &mut *(data as *mut TrackedOutput);
            out.transform = transform;
            (*out.owner).update_output_width(out);
        }

        unsafe extern "C" fn on_output_mode(
            data: *mut c_void, _: *mut wl::wl_output,
            flags: u32, width: i32, height: i32, _: i32,
        ) {
            let out = &mut *(data as *mut TrackedOutput);
            if (flags & wl::WL_OUTPUT_MODE_CURRENT) != 0 {
                out.mode_width = width;
                out.mode_height = height;
                (*out.owner).update_output_width(out);
            }
        }

        unsafe extern "C" fn on_output_done(data: *mut c_void, _: *mut wl::wl_output) {
            let out = &*(data as *const TrackedOutput);
            (*out.owner).update_output_width(out);
        }

        unsafe extern "C" fn on_output_scale(data: *mut c_void, _: *mut wl::wl_output, factor: i32) {
            let out = &mut *(data as *mut TrackedOutput);
            out.scale = factor.max(1);
            (*out.owner).update_output_width(out);
        }

        unsafe extern "C" fn on_output_name(_: *mut c_void, _: *mut wl::wl_output, _: *const c_char) {}
        unsafe extern "C" fn on_output_description(_: *mut c_void, _: *mut wl::wl_output, _: *const c_char) {}

        unsafe extern "C" fn on_observer_global(
            data: *mut c_void,
            reg: *mut wl::wl_registry,
            name: u32,
            iface: *const c_char,
            version: u32,
        ) {
            let this = &*(data as *const Self);
            if CStr::from_ptr(iface).to_bytes() == b"org_kde_plasma_window_management" {
                let mut st = this.state.borrow_mut();
                if st.observer_pwm.is_null() {
                    let pwm = wl::wl_registry_bind(
                        reg,
                        name,
                        &raw const wl::ORG_KDE_PLASMA_WINDOW_MANAGEMENT_INTERFACE,
                        version.min(16),
                    ) as *mut org_kde_plasma_window_management;
                    static PWM_LISTENER: org_kde_plasma_window_management_listener =
                        org_kde_plasma_window_management_listener {
                            show_desktop_changed: WaylandIm::noop_show_desktop,
                            window: WaylandIm::on_pwm_window,
                            stacking_order_changed: WaylandIm::noop_stacking,
                            stacking_order_uuid_changed: WaylandIm::noop_stacking_uuid,
                            window_with_uuid: WaylandIm::on_pwm_window_with_uuid,
                            stacking_order_changed_2: WaylandIm::noop_stacking2,
                        };
                    wl::wl_proxy_add_listener(
                        pwm as *mut wl::wl_proxy,
                        (&PWM_LISTENER as *const org_kde_plasma_window_management_listener)
                            as *const *const c_void,
                        data,
                    );
                    st.observer_pwm = pwm;
                }
            }
        }

        unsafe extern "C" fn on_observer_global_remove(_: *mut c_void, _: *mut wl::wl_registry, _: u32) {}

        unsafe extern "C" fn on_im_activate(
            data: *mut c_void,
            _: *mut zwp_input_method_v1,
            ctx: *mut zwp_input_method_context_v1,
        ) {
            let this = &*(data as *const Self);
            this.cleanup_context(true);
            this.state.borrow_mut().ctx = ctx;

            static CTX_LISTENER: zwp_input_method_context_v1_listener =
                zwp_input_method_context_v1_listener {
                    surrounding_text: WaylandIm::on_ctx_surrounding_text,
                    reset: WaylandIm::on_ctx_reset,
                    content_type: WaylandIm::on_ctx_content_type,
                    invoke_action: WaylandIm::on_ctx_invoke_action,
                    commit_state: WaylandIm::on_ctx_commit_state,
                    preferred_language: WaylandIm::on_ctx_preferred_language,
                };
            wl::wl_proxy_add_listener(
                ctx as *mut wl::wl_proxy,
                (&CTX_LISTENER as *const zwp_input_method_context_v1_listener) as *const *const c_void,
                data,
            );

            let mut mods_map = *b"Shift\0Control\0Mod1\0Mod4\0";
            let mut mods_arr = wl::wl_array {
                size: mods_map.len(),
                alloc: mods_map.len(),
                data: mods_map.as_mut_ptr() as *mut c_void,
            };
            wl::zwp_input_method_context_v1_modifiers_map(ctx, &mut mods_arr);

            let grab = wl::zwp_input_method_context_v1_grab_keyboard(ctx);
            if !grab.is_null() {
                let grab_ver = wl::wl_proxy_get_version(grab as *mut wl::wl_proxy);
                {
                    let mut st = this.state.borrow_mut();
                    st.grab = grab;
                    st.grab_version = grab_ver;
                }
                if grab_ver < wl::WL_KEYBOARD_REPEAT_INFO_SINCE_VERSION {
                    this.session.set_repeat_info(25, 600);
                } else {
                    this.session.set_repeat_info(0, 600);
                }
                static KB_LISTENER: wl::wl_keyboard_listener = wl::wl_keyboard_listener {
                    keymap: WaylandIm::on_kb_keymap,
                    enter: WaylandIm::on_kb_enter,
                    leave: WaylandIm::on_kb_leave,
                    key: WaylandIm::on_kb_key,
                    modifiers: WaylandIm::on_kb_modifiers,
                    repeat_info: WaylandIm::on_kb_repeat_info,
                };
                wl::wl_proxy_add_listener(
                    grab as *mut wl::wl_proxy,
                    (&KB_LISTENER as *const wl::wl_keyboard_listener) as *const *const c_void,
                    data,
                );
            }

            let display = this.state.borrow().display;
            if !display.is_null() {
                while wl::wl_display_flush(display) < 0 {
                    if libc_sys::last_errno() == libc_sys::EINTR {
                        continue;
                    }
                    break;
                }
            }

            let synced = this.sync_observer_display()
                && this.state.borrow().focus_tracker.has_active_window();
            this.session.on_activate(synced);
        }

        unsafe extern "C" fn on_im_deactivate(
            data: *mut c_void,
            _: *mut zwp_input_method_v1,
            ctx: *mut zwp_input_method_context_v1,
        ) {
            let this = &*(data as *const Self);
            if this.state.borrow().ctx == ctx {
                this.cleanup_context(true);
            } else if !ctx.is_null() {
                wl::zwp_input_method_context_v1_destroy(ctx);
            }
        }

        unsafe extern "C" fn on_ctx_surrounding_text(
            data: *mut c_void,
            ctx: *mut zwp_input_method_context_v1,
            text: *const c_char,
            cursor: u32,
            anchor: u32,
        ) {
            let this = &*(data as *const Self);
            if this.state.borrow().ctx != ctx {
                return;
            }
            let s = if text.is_null() {
                ""
            } else {
                CStr::from_ptr(text).to_str().unwrap_or("")
            };
            this.session.on_surrounding_text(s, cursor, anchor);
        }

        unsafe extern "C" fn on_ctx_reset(
            data: *mut c_void,
            ctx: *mut zwp_input_method_context_v1,
        ) {
            let this = &*(data as *const Self);
            if this.state.borrow().ctx != ctx {
                return;
            }
            this.session.on_reset();
        }

        unsafe extern "C" fn on_ctx_content_type(
            data: *mut c_void,
            ctx: *mut zwp_input_method_context_v1,
            hint: u32,
            purpose: u32,
        ) {
            let this = &*(data as *const Self);
            if this.state.borrow().ctx != ctx {
                return;
            }
            this.session.on_content_type(hint, purpose);
        }

        unsafe extern "C" fn on_ctx_invoke_action(
            _: *mut c_void, _: *mut zwp_input_method_context_v1, _: u32, _: u32,
        ) {}

        unsafe extern "C" fn on_ctx_commit_state(
            data: *mut c_void,
            ctx: *mut zwp_input_method_context_v1,
            serial: u32,
        ) {
            let this = &*(data as *const Self);
            if this.state.borrow().ctx != ctx {
                return;
            }
            this.session.on_commit_state(serial);
        }

        unsafe extern "C" fn on_ctx_preferred_language(
            _: *mut c_void, _: *mut zwp_input_method_context_v1, _: *const c_char,
        ) {}

        unsafe extern "C" fn on_kb_keymap(
            data: *mut c_void,
            _: *mut wl::wl_keyboard,
            format: u32,
            fd: i32,
            size: u32,
        ) {
            let this = &*(data as *const Self);
            if fd < 0 {
                return;
            }
            let xkb_ctx = this.state.borrow().xkb_ctx;
            if format != wl::WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1 || size == 0 || xkb_ctx.is_null() {
                libc_sys::close(fd);
                return;
            }
            let mapped = libc_sys::mmap(
                ptr::null_mut(),
                size as usize,
                libc_sys::PROT_READ,
                libc_sys::MAP_PRIVATE,
                fd,
                0,
            );
            libc_sys::close(fd);
            if mapped == libc_sys::MAP_FAILED {
                return;
            }
            let km = xkb::xkb_keymap_new_from_string(
                xkb_ctx,
                mapped as *const c_char,
                xkb::XKB_KEYMAP_FORMAT_TEXT_V1,
                xkb::XKB_KEYMAP_COMPILE_NO_FLAGS,
            );
            libc_sys::munmap(mapped, size as usize);
            if km.is_null() {
                return;
            }
            let st_xkb = xkb::xkb_state_new(km);
            if st_xkb.is_null() {
                xkb::xkb_keymap_unref(km);
                return;
            }
            let mut st = this.state.borrow_mut();
            if !st.xkb_state.is_null() {
                xkb::xkb_state_unref(st.xkb_state);
            }
            if !st.xkb_keymap.is_null() {
                xkb::xkb_keymap_unref(st.xkb_keymap);
            }
            st.xkb_keymap = km;
            st.xkb_state = st_xkb;
            st.shift_idx = xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_SHIFT.as_ptr() as *const c_char);
            st.lock_idx = xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_CAPS.as_ptr() as *const c_char);
            st.ctrl_idx = xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_CTRL.as_ptr() as *const c_char);
            st.alt_idx = xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_ALT.as_ptr() as *const c_char);
            st.super_idx = xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_LOGO.as_ptr() as *const c_char);
        }

        unsafe extern "C" fn on_kb_enter(
            _: *mut c_void, _: *mut wl::wl_keyboard, _: u32, _: *mut wl::wl_surface, _: *mut wl::wl_array,
        ) {}
        unsafe extern "C" fn on_kb_leave(_: *mut c_void, _: *mut wl::wl_keyboard, _: u32, _: *mut wl::wl_surface) {}

        unsafe extern "C" fn on_kb_key(
            data: *mut c_void,
            _: *mut wl::wl_keyboard,
            _: u32,
            time: u32,
            key: u32,
            state: u32,
        ) {
            let this = &*(data as *const Self);
            let (has_ctx, xkb_st, xkb_km) = {
                let st = this.state.borrow();
                (!st.ctx.is_null(), st.xkb_state, st.xkb_keymap)
            };
            if !has_ctx {
                return;
            }
            if xkb_st.is_null() || xkb_km.is_null() {
                this.send_forward_key(this.session.serial(), time, key, state);
                return;
            }
            let xkb_code = key + 8;
            let sym = xkb::xkb_state_key_get_one_sym(xkb_st, xkb_code);
            let mods = this.current_xkb_mods();
            let repeats = xkb::xkb_keymap_key_repeats(xkb_km, xkb_code) != 0;
            this.session.on_key(time, key, sym, mods, state, repeats);
        }

        unsafe extern "C" fn on_kb_modifiers(
            data: *mut c_void,
            _: *mut wl::wl_keyboard,
            _: u32,
            mods_depressed: u32,
            mods_latched: u32,
            mods_locked: u32,
            group: u32,
        ) {
            let this = &*(data as *const Self);
            let caps_locked = {
                let st = this.state.borrow();
                if !st.xkb_state.is_null() {
                    xkb::xkb_state_update_mask(
                        st.xkb_state,
                        mods_depressed,
                        mods_latched,
                        mods_locked,
                        0,
                        0,
                        group,
                    );
                    st.lock_idx != xkb::XKB_MOD_INVALID
                        && xkb::xkb_state_mod_index_is_active(
                            st.xkb_state,
                            st.lock_idx,
                            xkb::XKB_STATE_MODS_LOCKED,
                        ) > 0
                } else {
                    false
                }
            };
            this.session
                .on_modifiers(mods_depressed, mods_latched, mods_locked, group, caps_locked);
        }

        unsafe extern "C" fn on_kb_repeat_info(
            data: *mut c_void,
            _: *mut wl::wl_keyboard,
            rate: i32,
            delay: i32,
        ) {
            let this = &*(data as *const Self);
            this.session.set_repeat_info(rate, delay);
        }

        unsafe extern "C" fn on_pwm_window(
            data: *mut c_void,
            mgr: *mut org_kde_plasma_window_management,
            id: u32,
        ) {
            let this = &*(data as *const Self);
            if wl::wl_proxy_get_version(mgr as *mut wl::wl_proxy) >= 13 {
                return;
            }
            let win = wl::org_kde_plasma_window_management_get_window(mgr, id);
            if !win.is_null() {
                let from_obs = mgr == this.state.borrow().observer_pwm;
                this.register_plasma_window(win, from_obs);
            }
        }

        unsafe extern "C" fn on_pwm_window_with_uuid(
            data: *mut c_void,
            mgr: *mut org_kde_plasma_window_management,
            _: u32,
            uuid: *const c_char,
        ) {
            let this = &*(data as *const Self);
            if uuid.is_null() || *uuid == 0 {
                return;
            }
            let win = wl::org_kde_plasma_window_management_get_window_by_uuid(mgr, uuid);
            if !win.is_null() {
                let from_obs = mgr == this.state.borrow().observer_pwm;
                this.register_plasma_window(win, from_obs);
            }
        }

        unsafe extern "C" fn on_win_app_id_changed(
            data: *mut c_void,
            _: *mut org_kde_plasma_window,
            app_id: *const c_char,
        ) {
            let tw = &*(data as *const TrackedWindow);
            let owner = &*tw.owner;
            let s = if app_id.is_null() {
                ""
            } else {
                CStr::from_ptr(app_id).to_str().unwrap_or("")
            };
            owner.state.borrow_mut().focus_tracker.set_app_id(tw.id, s);
            owner.sync_session_active_app();
        }

        unsafe extern "C" fn on_win_resource_name_changed(
            data: *mut c_void,
            _: *mut org_kde_plasma_window,
            resource_name: *const c_char,
        ) {
            let tw = &*(data as *const TrackedWindow);
            let owner = &*tw.owner;
            let s = if resource_name.is_null() {
                ""
            } else {
                CStr::from_ptr(resource_name).to_str().unwrap_or("")
            };
            owner
                .state
                .borrow_mut()
                .focus_tracker
                .set_resource_name(tw.id, s);
            owner.sync_session_active_app();
        }

        unsafe extern "C" fn on_win_state_changed(
            data: *mut c_void,
            _: *mut org_kde_plasma_window,
            flags: u32,
        ) {
            let tw = &*(data as *const TrackedWindow);
            let owner = &*tw.owner;
            owner.state.borrow_mut().focus_tracker.set_state(
                tw.id,
                flags,
                wl::ORG_KDE_PLASMA_WINDOW_MANAGEMENT_STATE_ACTIVE,
            );
            owner.sync_session_active_app();
        }

        unsafe extern "C" fn on_win_unmapped(data: *mut c_void, _: *mut org_kde_plasma_window) {
            let tw = data as *const TrackedWindow;
            let owner = &*(*tw).owner;
            owner.remove_plasma_window(tw);
        }

        unsafe extern "C" fn on_repeat_timeout(
            _: *mut sd_event_source,
            _: u64,
            userdata: *mut c_void,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            this.session.on_repeat_timer_tick();
            0
        }
    }

    impl WaylandContextSink for WaylandIm {
        fn send_commit_string(&self, serial: u32, text: &str) {
            let ctx = self.state.borrow().ctx;
            if !ctx.is_null() {
                let c = CString::new(text).unwrap_or_default();
                unsafe { wl::zwp_input_method_context_v1_commit_string(ctx, serial, c.as_ptr()) };
            }
        }

        fn send_preedit_styling(&self, index: u32, length: u32, style: u32) {
            let ctx = self.state.borrow().ctx;
            if !ctx.is_null() {
                unsafe { wl::zwp_input_method_context_v1_preedit_styling(ctx, index, length, style) };
            }
        }

        fn send_preedit_cursor(&self, index: i32) {
            let ctx = self.state.borrow().ctx;
            if !ctx.is_null() {
                unsafe { wl::zwp_input_method_context_v1_preedit_cursor(ctx, index) };
            }
        }

        fn send_preedit_string(&self, serial: u32, text: &str, commit_text: &str) {
            let ctx = self.state.borrow().ctx;
            if !ctx.is_null() {
                let ct = CString::new(text).unwrap_or_default();
                let cc = CString::new(commit_text).unwrap_or_default();
                unsafe {
                    wl::zwp_input_method_context_v1_preedit_string(ctx, serial, ct.as_ptr(), cc.as_ptr());
                }
            }
        }

        fn send_delete_surrounding_text(&self, index: i32, length: u32) {
            let ctx = self.state.borrow().ctx;
            if !ctx.is_null() {
                unsafe { wl::zwp_input_method_context_v1_delete_surrounding_text(ctx, index, length) };
            }
        }

        fn send_forward_key(&self, serial: u32, time: u32, key: u32, state: u32) {
            let ctx = self.state.borrow().ctx;
            if !ctx.is_null() {
                unsafe { wl::zwp_input_method_context_v1_key(ctx, serial, time, key, state) };
            }
        }

        fn send_forward_modifiers(
            &self,
            serial: u32,
            mods_depressed: u32,
            mods_latched: u32,
            mods_locked: u32,
            group: u32,
        ) {
            let ctx = self.state.borrow().ctx;
            if !ctx.is_null() {
                unsafe {
                    wl::zwp_input_method_context_v1_modifiers(
                        ctx,
                        serial,
                        mods_depressed,
                        mods_latched,
                        mods_locked,
                        group,
                    );
                }
            }
        }

        fn arm_repeat_timer(&self, delay_ms: u32) {
            if self.event.is_null() {
                return;
            }
            let mut now_us: u64 = 0;
            unsafe {
                sd_event_now(self.event, libc_sys::CLOCK_MONOTONIC, &mut now_us);
            }
            let delay_us = (delay_ms as u64) * 1000;
            let mut st = self.state.borrow_mut();
            if st.repeat_timer.is_null() {
                let mut src = ptr::null_mut();
                unsafe {
                    sd_event_add_time(
                        self.event,
                        &mut src,
                        libc_sys::CLOCK_MONOTONIC,
                        now_us + delay_us,
                        1000,
                        Some(Self::on_repeat_timeout),
                        (self as *const Self) as *mut c_void,
                    );
                }
                st.repeat_timer = src;
            } else {
                unsafe {
                    sd_event_source_set_time(st.repeat_timer, now_us + delay_us);
                    sd_event_source_set_enabled(st.repeat_timer, SD_EVENT_ONESHOT);
                }
            }
        }

        fn disarm_repeat_timer(&self) {
            let timer = self.state.borrow().repeat_timer;
            if !timer.is_null() {
                unsafe {
                    sd_event_source_set_enabled(timer, SD_EVENT_OFF);
                }
            }
        }

        fn on_popup_update(&self, update: &PanelUpdate) {
            let Some(pc) = &self.popup_controller else {
                return;
            };
            let (lang, trad, icon) = self.app.with_core_mut(|c| {
                let l = c.language();
                (l, l == Lang::Chinese && c.alternate(), c.icon())
            });
            pc.show_update(
                PopupBackend::Wayland,
                update,
                lang,
                self.app.ui_language(),
                trad,
                &icon,
                CaretRect::default(),
            );
        }

        fn on_popup_hide(&self, immediate: bool) {
            if let Some(pc) = &self.popup_controller {
                pc.hide(immediate);
            }
        }

        fn on_popup_hide_notice(&self) {
            if let Some(pc) = &self.popup_controller {
                pc.hide_notice();
            }
        }
    }

    impl Drop for WaylandIm {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(has_system_libs)]
pub use live::{WaylandDisplaySource, WaylandIm};
