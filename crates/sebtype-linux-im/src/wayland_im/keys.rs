//! Key dispatch, Shift-tap grace tracking, and key-repeat timer handling for [`WaylandImSession`].

use std::rc::Rc;
use std::time::Duration;

use sebtype_core::{is_modifier, keysym, modifier, types_text, Key, Lang};

use crate::app::FrontendSink;
use crate::wayland_im::state::{WaylandImSession, LATE_APP_ID_GRACE};
use crate::wayland_im::wayland;

const SHIFT_TAP_WINDOW: Duration = Duration::from_millis(500);
const CANCEL_SHIFT_MODS: u32 = modifier::CTRL | modifier::ALT | modifier::SUPER | modifier::NO_TAP;

fn is_shift_sym(sym: u32) -> bool {
    sym == keysym::SHIFT_L || sym == keysym::SHIFT_R
}

impl WaylandImSession {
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
                        let clamped = wayland::floor_char_boundary(
                            &st.surrounding_text,
                            st.surrounding_cursor as usize,
                        );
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
                self.state.borrow_mut().clear_surrounding(false);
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
                st.repeating_key
                    .map(|kc| (kc, st.repeat_sym, st.repeat_mods))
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
                    let clamped = wayland::floor_char_boundary(
                        &st.surrounding_text,
                        st.surrounding_cursor as usize,
                    );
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
                    st.clear_surrounding(true);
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

    pub(crate) fn cancel_repeat(&self) {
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
}
