//! Candidate window selection/paging/expansion actions and taskbar language-bar commands.

use std::ffi::c_void;

use sebtype_core::{modifier, not_ready_icon, Readiness, EXPANDED_FETCH_COUNT};
use sebtype_win_server::protocol::{Op, Request};

use super::ipc::server;
use super::{compartment_value, TextService};
use crate::guids::GUID_COMPARTMENT_KEYBOARD_OPENCLOSE;
use crate::win32::{GetKeyState, VK_CAPITAL};

impl TextService {
    pub(super) unsafe fn update_button(&self) {
        self.update_conversion_mode(false);
        let btn = self.button.get();
        if !btn.is_null() {
            (*btn).update();
        }
    }

    pub unsafe fn select(&self, index_on_page: i32) {
        if self.list_waiting.get() {
            return;
        }
        let mut q = Request::new(Op::Select);
        q.index = index_on_page;
        if self.send(&q) {
            self.apply(self.context.get());
        }
    }

    pub unsafe fn select_at(&self, global_index: i32) {
        if self.list_waiting.get() {
            return;
        }
        let mut q = Request::new(Op::SelectAt);
        q.index = global_index;
        if self.send(&q) {
            self.apply(self.context.get());
        }
    }

    pub unsafe fn page(&self, next: bool) {
        if self.list_waiting.get() {
            return;
        }
        let mut q = Request::new(Op::Page);
        q.next = next;
        if self.send(&q) {
            self.apply(self.context.get());
        }
    }

    pub unsafe fn fetch_expanded(&self, offset: i32, count: i32) {
        if self.list_waiting.get() {
            return;
        }
        let Some(win) = self.window_ref() else {
            return;
        };
        let mut q = Request::new(Op::Candidates);
        q.lang = self.lang.get();
        q.index = offset;
        q.count = if count > 0 {
            count
        } else {
            EXPANDED_FETCH_COUNT
        };
        match server().call(q) {
            Ok(r) if r.refreshed => {
                let caret = self.caret.get();
                win.show_expanded(&r, !self.inline_preedit(), &caret);
            }
            _ => {
                win.collapse(false);
            }
        }
    }

    pub unsafe fn collapse_expanded(&self, global_cursor: i32) {
        if self.list_waiting.get() {
            return;
        }
        let mut q = Request::new(if global_cursor >= 0 {
            Op::HighlightAt
        } else {
            Op::State
        });
        q.lang = self.lang.get();
        q.index = global_cursor;
        if self.send(&q) {
            self.apply(self.context.get());
        }
    }

    pub unsafe fn menu(&self, index: i32) {
        self.follow_layout();
        let mut q = Request::new(Op::Menu);
        q.lang = self.lang.get();
        q.index = index;
        if self.send(&q) {
            self.apply(self.context.get());
        }
    }

    pub unsafe fn refresh_menu(&self) {
        self.follow_layout();
        let mut q = Request::new(Op::State);
        q.lang = self.lang.get();
        // Always receive into a temporary Reply and copy only tray metadata (lang/icon/menu) so an
        // idle menu refresh never inherits another app's preedit, page, or commit (#872).
        if let Some(r) = self.send_into(&q) {
            {
                let mut cur = self.reply.borrow_mut();
                cur.lang = r.lang;
                cur.icon = r.icon;
                cur.menu = r.menu;
            }
            self.update_button();
        }
    }

    pub unsafe fn toggle_latin(&self) {
        self.follow_layout();
        if compartment_value(
            self.thread_mgr.get() as *mut c_void,
            &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
            1,
        ) == 0
        {
            self.set_open();
            self.refresh_menu();
            self.update_button();
            return;
        }
        let mut q = Request::new(Op::Latin);
        q.lang = self.lang.get();
        q.key.mods = if (GetKeyState(VK_CAPITAL as i32) & 1) != 0 {
            modifier::LOCK
        } else {
            0
        };
        if self.send(&q) {
            self.apply(self.context.get());
        } else {
            {
                let mut r = self.reply.borrow_mut();
                r.lang = self.lang.get();
                r.icon = not_ready_icon(self.lang.get(), Readiness::Unavailable);
            }
            self.update_button();
            self.watch_readiness();
        }
    }
}
