//! Surrounding-text tracking, client preedit updates, and [`FrontendSink`] implementation
//! for [`WaylandImSession`].

use sebtype_core::{is_chinese, Field, Lang};

use crate::app::{
    extract_surrounding_context, FrontendSink, PanelUpdate, SurroundingContext,
    MAX_SURROUNDING_AFTER_BYTES, MAX_SURROUNDING_BEFORE_BYTES,
};
use crate::wayland_im::state::WaylandImSession;
use crate::wayland_im::wayland;

impl WaylandImSession {
    pub fn on_surrounding_text_bytes(
        &self,
        text: Option<&[u8]>,
        cursor_bytes: u32,
        anchor_bytes: u32,
    ) {
        let Some(bytes) = text else {
            self.state.borrow_mut().clear_surrounding(true);
            return;
        };
        let Ok(s) = std::str::from_utf8(bytes) else {
            self.state.borrow_mut().clear_surrounding(true);
            return;
        };
        self.on_surrounding_text(s, cursor_bytes, anchor_bytes);
    }

    pub fn on_surrounding_text(&self, text: &str, cursor_bytes: u32, anchor_bytes: u32) {
        let mut st = self.state.borrow_mut();
        if st.policy.bypass_ime || st.policy.field == Field::Password {
            st.clear_surrounding(true);
            return;
        }
        let max_len = text.len().min(u32::MAX as usize) as u32;
        st.surrounding_text = text.to_string();
        st.surrounding_cursor = cursor_bytes.min(max_len);
        st.surrounding_anchor = anchor_bytes.min(max_len);
        st.has_surrounding = true;
    }

    pub(crate) fn clear_client_preedit(&self) {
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

    pub(crate) fn invalidate_pushed_context(&self) {
        let mut st = self.state.borrow_mut();
        st.has_pushed_context = false;
        st.last_context = SurroundingContext::default();
    }

    pub(crate) fn forward_surrounding_context(&self, allow_start: bool) {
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
                let clamped = wayland::floor_char_boundary(
                    &st.surrounding_text,
                    st.surrounding_cursor as usize,
                );
                let del = wayland::utf8_delete_bytes_before(
                    &st.surrounding_text,
                    clamped as u32,
                    u.delete_before,
                );
                if del > 0 {
                    let start = wayland::floor_char_boundary(
                        &st.surrounding_text,
                        clamped.saturating_sub(del as usize),
                    );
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
                self.invalidate_pushed_context();
            }
        }

        if !u.commit.is_empty() {
            if self.state.borrow().client_preedit_visible {
                self.clear_client_preedit();
            }
            sink.send_commit_string(serial, &u.commit);
            {
                let mut st = self.state.borrow_mut();
                if st.has_surrounding {
                    st.apply_optimistic_commit(&u.commit);
                } else {
                    st.clear_surrounding(true);
                }
            }
            self.invalidate_pushed_context();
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
                .with_core(|c| is_chinese(c.language()) && c.settings().pinyin_row);
            sink.on_popup_update(&popup_update);
        }
    }

    fn hide_notice(&self) {
        if let Some(sink) = self.sink() {
            sink.on_popup_hide_notice();
        }
    }
}
