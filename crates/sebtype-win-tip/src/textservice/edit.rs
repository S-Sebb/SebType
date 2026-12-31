//! Focus transitions, `ITfInputScope` inspection, and deferred edit-session dispatch.

use std::ffi::c_void;
use std::ptr;

use sebtype_core::modifier;
use sebtype_win_server::protocol::{left_in_field, Op, Request};

use super::{InputField, TextService, K_MAX_SURROUNDING_UNITS};
use crate::com::*;
use crate::edit_session::{edit_session, edit_session_sync};
use crate::guids::*;
use crate::surrounding::resolve_field_probe;
use crate::win32::*;

/// Keeps both `TextService` and `ITfContext` COM references alive until a possibly
/// asynchronous TSF edit session finishes (or is dropped without running).
struct SessionGuard {
    svc: *const TextService,
    ctx: *mut ITfContext,
}

impl SessionGuard {
    unsafe fn acquire(svc: &TextService, ctx: *mut ITfContext) -> Self {
        svc.add_ref();
        IUnknown::add_ref(ctx as *mut c_void);
        Self {
            svc: svc as *const TextService,
            ctx,
        }
    }

    fn svc(&self) -> *const TextService {
        self.svc
    }

    fn ctx(&self) -> *mut ITfContext {
        self.ctx
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        // SAFETY: `SessionGuard::acquire` took one COM reference on both `ctx` and `svc`,
        // which are released symmetrically here once the edit session closure drops.
        unsafe {
            com_release(self.ctx);
            (*self.svc).release();
        }
    }
}

impl TextService {
    pub(super) unsafe fn on_key_set_focus(&self, foreground: BOOL) -> HRESULT {
        if foreground != 0 {
            self.field.set(InputField::Unknown);
            let returning = !self.foreground.replace(true);
            let ctx = self.context.get();
            if returning
                && !ctx.is_null()
                && self.composition.get().is_null()
                && self.reply.borrow().commit.is_empty()
            {
                let mut q = Request::new(Op::FocusIn);
                q.lang = self.lang.get();
                let mut before = String::new();
                let mut has_before = false;
                let f = self.query_field(ctx, Some((&mut before, &mut has_before)));
                q.before = before;
                q.has_before = has_before;
                q.learning = f == InputField::Text;
                q.password = f == InputField::Password;
                q.key.mods = if (GetKeyState(VK_CAPITAL as i32) & 1) != 0 {
                    modifier::LOCK
                } else {
                    0
                };
                self.send(&q);
                self.update_button();
            }
            self.watch_readiness();
        } else {
            self.foreground.set(false);
            self.disarm_shift_hook();
            self.shift_focus.set(ptr::null_mut());
            self.shift_interrupted.set(true);
            self.stop_watching();
            self.stop_refreshing();
            self.drop_held();
        }
        S_OK
    }

    pub(super) unsafe fn focus(&self, focused: *mut ITfDocumentMgr) {
        self.disarm_shift_hook();
        self.shift_focus.set(ptr::null_mut());
        self.shift_interrupted.set(true);
        self.forget_held();
        let prev_ctx = self.context.get();
        if !prev_ctx.is_null() {
            let unsent = self.take_reply_commit();
            let shown = self.reply_preedit_clone();
            let mut q = Request::new(Op::FocusOut);
            q.lang = self.lang.get();
            let answered = self.send(&q);
            let mut typed_str = left_in_field(answered, &self.reply.borrow(), &unsent, &shown);
            self.reply.borrow_mut().commit.clear();
            if self.leaving.get() {
                typed_str.clear();
            }
            self.type_in(to_wide_units(&typed_str));
            self.context.set(ptr::null_mut());
            com_release(prev_ctx);
        }
        if let Some(win) = self.window_rc() {
            win.hide();
        }
        self.field.set(InputField::Unknown);
        self.reset_surrounding_gate();
        self.held.borrow_mut().clear();
        self.replayed.borrow_mut().clear();
        self.settling.set(false);
        self.rejected.set(false);
        self.list_waiting.set(false);
        self.stop_watching();
        self.stop_refreshing();
        if !focused.is_null() {
            let mut top: *mut ITfContext = ptr::null_mut();
            if succeeded(ITfDocumentMgr::get_top(focused, &mut top)) && !top.is_null() {
                self.context.set(top);
                self.foreground.set(true);
                let mut q = Request::new(Op::FocusIn);
                q.lang = self.lang.get();
                let mut before = String::new();
                let mut has_before = false;
                let f = self.query_field(top, Some((&mut before, &mut has_before)));
                q.before = before;
                q.has_before = has_before;
                q.learning = f == InputField::Text;
                q.password = f == InputField::Password;
                q.key.mods = if (GetKeyState(VK_CAPITAL as i32) & 1) != 0 {
                    modifier::LOCK
                } else {
                    0
                };
                self.send(&q);
                self.watch_readiness();
            }
        }
        self.update_button();
    }

    pub(super) unsafe fn query_field(
        &self,
        context: *mut ITfContext,
        mut before_out: Option<(&mut String, &mut bool)>,
    ) -> InputField {
        if let Some((b, has)) = before_out.as_mut() {
            b.clear();
            **has = false;
        }
        let cached = self.field.get();
        if cached != InputField::Unknown {
            if cached != InputField::Password {
                if let Some((b, has)) = before_out {
                    if let Some(s) = self.text_before(context, K_MAX_SURROUNDING_UNITS, false) {
                        *b = s;
                        *has = true;
                    }
                }
            }
            return cached;
        }

        let mut found = InputField::Text;
        let mut prop: *mut ITfReadOnlyProperty = ptr::null_mut();
        let has_prop = succeeded(ITfContext::get_app_property(
            context,
            &GUID_PROP_INPUTSCOPE,
            &mut prop,
        )) && !prop.is_null();
        if !has_prop && before_out.is_none() {
            self.field.set(found);
            return found;
        }

        let mut inspected = false;
        let mut before_w: Option<Vec<u16>> = None;
        let want_before = before_out.is_some();
        let read_hr = edit_session_sync(context, self.client_id.get(), TF_ES_READ, |ec| {
            let mut sel = TfSelection::default();
            let mut n: ULONG = 0;
            if failed(ITfContext::get_selection(
                context,
                ec,
                TF_DEFAULT_SELECTION,
                1,
                &mut sel,
                &mut n,
            )) || n == 0
                || sel.range.is_null()
            {
                return S_OK;
            }
            if !prop.is_null() {
                let mut v = Variant::default();
                VariantInit(&mut v);
                if succeeded(ITfReadOnlyProperty::get_value(prop, ec, sel.range, &mut v)) {
                    if v.vt == VT_UNKNOWN && !v.data.punk_val.is_null() {
                        let mut scope_raw: *mut c_void = ptr::null_mut();
                        let qi_hr = IUnknown::query_interface(
                            v.data.punk_val,
                            &IID_ITF_INPUT_SCOPE,
                            &mut scope_raw,
                        );
                        if succeeded(qi_hr) && !scope_raw.is_null() {
                            let scope = scope_raw as *mut ITfInputScope;
                            let mut scopes: *mut i32 = ptr::null_mut();
                            let mut count: UINT = 0;
                            if succeeded(ITfInputScope::get_input_scopes(
                                scope,
                                &mut scopes,
                                &mut count,
                            )) {
                                inspected = true;
                                if !scopes.is_null() {
                                    for i in 0..count as usize {
                                        let sc = *scopes.add(i);
                                        if sc == IS_PASSWORD {
                                            found = InputField::Password;
                                        } else if sc == IS_PRIVATE && found == InputField::Text {
                                            found = InputField::Private;
                                        }
                                    }
                                    CoTaskMemFree(scopes as *mut c_void);
                                }
                            }
                            com_release(scope);
                        } else if qi_hr == E_NOINTERFACE {
                            inspected = true;
                        }
                    } else {
                        inspected = true;
                    }
                }
                VariantClear(&mut v);
            }
            if found != InputField::Password && (prop.is_null() || inspected) && want_before {
                before_w = Self::read_surrounding_before(ec, sel.range, K_MAX_SURROUNDING_UNITS);
            }
            com_release(sel.range);
            S_OK
        });
        com_release(prop);
        let (cache_update, result) =
            resolve_field_probe(has_prop, succeeded(read_hr), inspected, found);
        if let Some(f) = cache_update {
            self.field.set(f);
        }
        if succeeded(read_hr) && matches!(result, InputField::Text | InputField::Private) {
            if let Some((b, has)) = before_out {
                let raw = before_w.map(|w| String::from_utf16_lossy(&w));
                if let Some(s) = self.filter_surrounding_read(raw) {
                    *b = s;
                    *has = true;
                }
            }
        }
        result
    }

    pub(super) unsafe fn apply(&self, context: *mut ITfContext) {
        let deleting = std::mem::replace(&mut self.reply.borrow_mut().delete_before, 0);
        let commit = if deleting > 0 {
            self.undone(deleting)
        } else {
            Vec::new()
        };
        if deleting > 0 && commit.is_empty() {
            self.drop_undo();
        }
        if !context.is_null()
            && (!self.composition.get().is_null() || !self.reply.borrow().page.is_empty())
        {
            self.draw_queue.borrow_mut().ask(GetTickCount64() as u32);
        }
        let generation = self.draw_gen.get();
        if !context.is_null() {
            let guard = SessionGuard::acquire(self, context);
            let sync = !commit.is_empty();
            let commit_for_session = commit.clone();
            let hr = edit_session(
                context,
                self.client_id.get(),
                sync,
                TF_ES_READWRITE,
                move |ec| {
                    // Move the entire SessionGuard into the closure (avoiding Rust 2021
                    // disjoint field capture) so both COM refs live until the session ends.
                    let guard = guard;
                    let svc = &*guard.svc();
                    let ctx = guard.ctx();
                    if generation != svc.draw_gen.get() {
                        return S_OK;
                    }
                    let mut hr = svc.update(ec, ctx, &commit_for_session);
                    if generation != svc.draw_gen.get() {
                        return hr;
                    }
                    if svc.send_held() {
                        let del = std::mem::replace(&mut svc.reply.borrow_mut().delete_before, 0);
                        let undo = if del > 0 { svc.undone(del) } else { Vec::new() };
                        if del > 0 && undo.is_empty() {
                            svc.drop_undo();
                        }
                        hr = svc.update(ec, ctx, &undo);
                        if generation != svc.draw_gen.get() {
                            return hr;
                        }
                        svc.update_button();
                        svc.watch_readiness();
                        svc.watch_updates();
                    }
                    svc.rejected.set(false);
                    if svc.settling.replace(false) {
                        svc.replay();
                    }
                    hr
                },
            );
            if failed(hr) {
                self.draw_queue.borrow_mut().pending = false;
                self.rejected.set(self.settling.get());
                if !commit.is_empty() {
                    self.drop_undo();
                }
            }
        } else {
            let mut r = self.reply.borrow_mut();
            r.commit.clear();
            r.notice.clear();
        }
        self.update_button();
        self.watch_readiness();
        self.watch_updates();
    }
}
