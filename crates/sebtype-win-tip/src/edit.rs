//! TSF edit-session text mutations: commits, compositions, surrounding-text reads, and caret geometry.

use std::ffi::c_void;
use std::ptr;

use sebtype_core::Lang;

use crate::candidate_window::pinyin_row_setting;
use crate::com::*;
use crate::edit_session::{edit_session, edit_session_sync};
use crate::guids::*;
use crate::surrounding::sanitize_surrounding_utf16;
use crate::textservice::TextService;
use crate::tray_util::{
    resolve_chinese_icon, resolve_chinese_notice, win::query_enabled_sebtype_profiles,
};
use crate::win32::*;

/// Where the caret is, in screen pixels (DPI-unaware apps' coordinates are converted to physical).
unsafe fn caret_rect(ec: DWORD, context: *mut ITfContext, range: *mut ITfRange) -> Rect {
    let mut rect = Rect::default();
    let mut wnd: HWND = ptr::null_mut();
    let mut view: *mut ITfContextView = ptr::null_mut();
    let mut clipped: BOOL = 0;
    if !range.is_null()
        && succeeded(ITfContext::get_active_view(context, &mut view))
        && !view.is_null()
    {
        if failed(ITfContextView::get_text_ext(
            view,
            ec,
            range,
            &mut rect,
            &mut clipped,
        )) {
            rect = Rect::default();
        }
        if failed(ITfContextView::get_wnd(view, &mut wnd)) {
            wnd = ptr::null_mut();
        }
        com_release(view);
    }
    if rect.left == 0 && rect.top == 0 && rect.right == 0 && rect.bottom == 0 {
        let mut gui = GuiThreadInfo {
            cb_size: std::mem::size_of::<GuiThreadInfo>() as DWORD,
            ..GuiThreadInfo::default()
        };
        if GetGUIThreadInfo(GetCurrentThreadId(), &mut gui) != 0 && !gui.hwnd_caret.is_null() {
            rect = gui.rc_caret;
            let mut pts = [
                Point {
                    x: rect.left,
                    y: rect.top,
                },
                Point {
                    x: rect.right,
                    y: rect.bottom,
                },
            ];
            MapWindowPoints(gui.hwnd_caret, ptr::null_mut(), pts.as_mut_ptr(), 2);
            rect = Rect {
                left: pts[0].x,
                top: pts[0].y,
                right: pts[1].x,
                bottom: pts[1].y,
            };
            wnd = gui.hwnd_caret;
        }
    }
    if rect.left == 0 && rect.top == 0 && rect.right == 0 && rect.bottom == 0 {
        return rect;
    }
    if wnd.is_null() {
        let mut gui = GuiThreadInfo {
            cb_size: std::mem::size_of::<GuiThreadInfo>() as DWORD,
            ..GuiThreadInfo::default()
        };
        if GetGUIThreadInfo(GetCurrentThreadId(), &mut gui) != 0 {
            wnd = if !gui.hwnd_focus.is_null() {
                gui.hwnd_focus
            } else {
                gui.hwnd_active
            };
        }
    }
    let mut corners = [
        Point {
            x: rect.left,
            y: rect.top,
        },
        Point {
            x: rect.right,
            y: rect.bottom,
        },
    ];
    if !wnd.is_null()
        && LogicalToPhysicalPointForPerMonitorDPI(wnd, &mut corners[0]) != 0
        && LogicalToPhysicalPointForPerMonitorDPI(wnd, &mut corners[1]) != 0
    {
        rect = Rect {
            left: corners[0].x,
            top: corners[0].y,
            right: corners[1].x,
            bottom: corners[1].y,
        };
    }
    rect
}

unsafe fn set_selection(ec: DWORD, context: *mut ITfContext, range: *mut ITfRange) {
    let sel = TfSelection {
        range,
        style: TfSelectionStyle {
            ase: TF_AE_NONE,
            f_interim_char: 0,
        },
    };
    ITfContext::set_selection(context, ec, 1, &sel);
}

/// The UTF-16 length of the first `bytes` bytes of a UTF-8 string.
fn length16(text: &str, bytes: usize) -> LONG {
    let end = bytes.min(text.len());
    // Clamp to a valid UTF-8 char boundary if a buggy server ever passed an interior offset.
    let mut b = end;
    while b > 0 && !text.is_char_boundary(b) {
        b -= 1;
    }
    text[..b].encode_utf16().count() as LONG
}

/// The UTF-16 length of the last `chars` characters of `text`, or `None` when it has fewer.
fn suffix16(text: &[u16], mut chars: i32) -> Option<usize> {
    if chars < 0 {
        return None;
    }
    let mut at = text.len();
    while chars > 0 && at > 0 {
        at -= 1;
        if at > 0 && is_low_surrogate(text[at]) && is_high_surrogate(text[at - 1]) {
            at -= 1;
        }
        chars -= 1;
    }
    (chars == 0).then_some(text.len() - at)
}

/// The empty selection range, or null.
unsafe fn caret_range(ec: DWORD, context: *mut ITfContext) -> *mut ITfRange {
    let mut sel = TfSelection::default();
    let mut n: ULONG = 0;
    let mut empty: BOOL = 0;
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
        return ptr::null_mut();
    }
    if succeeded(ITfRange::is_empty(sel.range, ec, &mut empty)) && empty != 0 {
        return sel.range;
    }
    com_release(sel.range);
    ptr::null_mut()
}

/// Up to `units` UTF-16 code units before `range`, read whole, or `None`.
unsafe fn read_before(ec: DWORD, range: *mut ITfRange, units: LONG) -> Option<Vec<u16>> {
    let mut moved: LONG = 0;
    let mut got: ULONG = 0;
    ITfRange::collapse(range, ec, TF_ANCHOR_START);
    if failed(ITfRange::shift_start(
        range,
        ec,
        -units,
        &mut moved,
        ptr::null(),
    )) {
        return None;
    }
    let len = (-moved).max(0) as usize;
    let mut text = vec![0u16; len];
    if failed(ITfRange::get_text(
        range,
        ec,
        0,
        text.as_mut_ptr(),
        text.len() as ULONG,
        &mut got,
    )) || got as usize != text.len()
    {
        return None;
    }
    Some(text)
}

/// Owns the COM references for an async `TextService::type_in` edit session so both
/// `ITfComposition` and `ITfContext` are released even if the TSF host discards the
/// edit session without invoking `DoEditSession`.
struct TypeInGuard {
    ctx: *mut ITfContext,
    comp: *mut ITfComposition,
}

impl TypeInGuard {
    unsafe fn new(ctx: *mut ITfContext, comp: *mut ITfComposition) -> Self {
        IUnknown::add_ref(ctx as *mut c_void);
        Self { ctx, comp }
    }

    fn take_comp(&mut self) -> *mut ITfComposition {
        std::mem::replace(&mut self.comp, ptr::null_mut())
    }

    fn ctx(&self) -> *mut ITfContext {
        self.ctx
    }
}

impl Drop for TypeInGuard {
    fn drop(&mut self) {
        // SAFETY: `comp` (if not consumed by `end_composition_with_text`) and `ctx`
        // (add-ref'd in `TypeInGuard::new`) are each owned once by this guard.
        unsafe {
            com_release(self.comp);
            com_release(self.ctx);
        }
    }
}

impl TextService {
    /// Reads up to `max_units` UTF-16 code units before `selection_range` (sanitizing U+FFFC
    /// `TS_CHAR_EMBEDDED` and orphan surrogates). Returns `Some(Vec::new())` only when TSF
    /// reports `moved == 0`, and `None` on TSF failure or when a non-empty raw read becomes empty
    /// after sanitization.
    pub(crate) unsafe fn read_surrounding_before(
        ec: DWORD,
        selection_range: *mut ITfRange,
        max_units: LONG,
    ) -> Option<Vec<u16>> {
        if selection_range.is_null() || max_units <= 0 {
            return None;
        }
        let mut range: *mut ITfRange = ptr::null_mut();
        if failed(ITfRange::clone_range(selection_range, &mut range)) || range.is_null() {
            return None;
        }
        let mut moved: LONG = 0;
        let mut out = None;
        if succeeded(ITfRange::collapse(range, ec, TF_ANCHOR_START))
            && succeeded(ITfRange::shift_start(
                range,
                ec,
                -max_units,
                &mut moved,
                ptr::null(),
            ))
            && moved <= 0
        {
            if moved == 0 {
                out = Some(Vec::new());
            } else {
                let want = (moved.unsigned_abs() as usize).min(max_units as usize);
                let mut buf = vec![0u16; want];
                let mut got: ULONG = 0;
                if succeeded(ITfRange::get_text(
                    range,
                    ec,
                    0,
                    buf.as_mut_ptr(),
                    buf.len() as ULONG,
                    &mut got,
                )) {
                    let got_len = (got as usize).min(buf.len());
                    if got_len > 0 {
                        buf.truncate(got_len);
                        out = sanitize_surrounding_utf16(&buf);
                    }
                }
            }
        }
        com_release(range);
        out
    }

    pub(crate) unsafe fn text_before(
        &self,
        context: *mut ITfContext,
        max_units: LONG,
        require_empty_selection: bool,
    ) -> Option<String> {
        if context.is_null() || max_units <= 0 {
            return None;
        }
        let mut text_w: Option<Vec<u16>> = None;
        let hr = edit_session_sync(context, self.client_id(), TF_ES_READ, |ec| {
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
            let allowed = if require_empty_selection {
                let mut empty: BOOL = 0;
                succeeded(ITfRange::is_empty(sel.range, ec, &mut empty)) && empty != 0
            } else {
                true
            };
            if allowed {
                text_w = Self::read_surrounding_before(ec, sel.range, max_units);
            }
            com_release(sel.range);
            S_OK
        });
        if failed(hr) {
            return None;
        }
        self.filter_surrounding_read(text_w.map(|w| String::from_utf16_lossy(&w)))
    }

    pub(crate) unsafe fn end_composition_with_text(
        ec: DWORD,
        context: *mut ITfContext,
        composition: *mut ITfComposition,
        text: &[u16],
    ) {
        let mut range: *mut ITfRange = ptr::null_mut();
        if succeeded(ITfComposition::get_range(composition, &mut range)) && !range.is_null() {
            let ptr_text = if text.is_empty() {
                [0u16; 1].as_ptr()
            } else {
                text.as_ptr()
            };
            ITfRange::set_text(range, ec, 0, ptr_text, text.len() as LONG);
            ITfRange::collapse(range, ec, TF_ANCHOR_END);
            set_selection(ec, context, range);
            com_release(range);
        }
        ITfComposition::end_composition(composition, ec);
        com_release(composition);
    }

    pub(crate) unsafe fn type_in(&self, typed: Vec<u16>) {
        let comp = self.take_composition();
        if comp.is_null() {
            return;
        }
        let ctx = self.context_ptr();
        if ctx.is_null() {
            com_release(comp);
            return;
        }
        let guard = TypeInGuard::new(ctx, comp);
        let _ = edit_session(ctx, self.client_id(), false, TF_ES_READWRITE, move |ec| {
            // Move the entire `TypeInGuard` into the closure so both COM refs stay owned
            // until the edit session runs or is discarded by the host.
            let mut guard = guard;
            let comp = guard.take_comp();
            if !comp.is_null() {
                Self::end_composition_with_text(ec, guard.ctx(), comp, &typed);
            }
            S_OK
        });
    }

    pub(crate) unsafe fn end_composition(&self, ec: DWORD, context: *mut ITfContext) -> HRESULT {
        let comp = self.take_composition();
        if !comp.is_null() {
            Self::end_composition_with_text(ec, context, comp, &[]);
        }
        S_OK
    }

    /// 日本語's undo (#376): start a composition over the commit when it sits just before the
    /// caret with nothing selected, replacing it with the conversion returned by the server.
    unsafe fn compose_over(&self, ec: DWORD, context: *mut ITfContext, commit: &[u16]) -> bool {
        let range = caret_range(ec, context);
        if range.is_null() {
            return false;
        }
        let mut comp: *mut ITfComposition = ptr::null_mut();
        if read_before(ec, range, commit.len() as LONG).as_deref() == Some(commit) {
            let mut compose_raw: *mut c_void = ptr::null_mut();
            if succeeded(IUnknown::query_interface(
                context as *mut c_void,
                &IID_ITF_CONTEXT_COMPOSITION,
                &mut compose_raw,
            )) && !compose_raw.is_null()
            {
                let compose = compose_raw as *mut ITfContextComposition;
                if failed(ITfContextComposition::start_composition(
                    compose,
                    ec,
                    range,
                    self.composition_sink_ptr(),
                    &mut comp,
                )) {
                    comp = ptr::null_mut();
                }
                com_release(compose);
            }
        }
        com_release(range);
        if comp.is_null() {
            return false;
        }
        self.set_composition(comp);

        let preedit16 = to_wide_units(&self.reply_preedit_text());
        let mut composed: *mut ITfRange = ptr::null_mut();
        if succeeded(ITfComposition::get_range(comp, &mut composed)) && !composed.is_null() {
            let ptr_text = if preedit16.is_empty() {
                [0u16; 1].as_ptr()
            } else {
                preedit16.as_ptr()
            };
            let set_ok = succeeded(ITfRange::set_text(
                composed,
                ec,
                TF_ST_CORRECTION,
                ptr_text,
                preedit16.len() as LONG,
            ));
            com_release(composed);
            if set_ok {
                return true;
            }
        }
        let failed_comp = self.take_composition();
        if !failed_comp.is_null() {
            ITfComposition::end_composition(failed_comp, ec);
            com_release(failed_comp);
        }
        false
    }

    pub(crate) fn undone(&self, chars: i32) -> Vec<u16> {
        let committed = self.committed_snapshot();
        match suffix16(&committed, chars) {
            Some(n) => committed[committed.len() - n..].to_vec(),
            None => Vec::new(),
        }
    }

    pub(crate) unsafe fn write_inline_preedit(
        &self,
        ec: DWORD,
        context: *mut ITfContext,
        range: *mut ITfRange,
    ) {
        let preedit = self.reply_preedit_clone();
        let mut text = String::new();
        for seg in &preedit.segments {
            text.push_str(&seg.text);
        }
        let text16 = to_wide_units(&text);
        let ptr_text = if text16.is_empty() {
            [0u16; 1].as_ptr()
        } else {
            text16.as_ptr()
        };
        ITfRange::set_text(range, ec, TF_ST_CORRECTION, ptr_text, text16.len() as LONG);

        let mut attrs: *mut ITfProperty = ptr::null_mut();
        if succeeded(ITfContext::get_property(
            context,
            &GUID_PROP_ATTRIBUTE,
            &mut attrs,
        )) && !attrs.is_null()
        {
            ITfProperty::clear(attrs, ec, range);
            let mut at = 0usize;
            for seg in &preedit.segments {
                let mut part: *mut ITfRange = ptr::null_mut();
                let mut moved: LONG = 0;
                if succeeded(ITfRange::clone_range(range, &mut part)) && !part.is_null() {
                    ITfRange::collapse(part, ec, TF_ANCHOR_START);
                    ITfRange::shift_end(
                        part,
                        ec,
                        length16(&text, at + seg.text.len()),
                        &mut moved,
                        ptr::null(),
                    );
                    ITfRange::shift_start(part, ec, length16(&text, at), &mut moved, ptr::null());
                    let atom = if seg.highlight {
                        self.attr_target()
                    } else {
                        self.attr_input()
                    };
                    let v = Variant::i4(atom as i32);
                    ITfProperty::set_value(attrs, ec, part, &v);
                    com_release(part);
                }
                at += seg.text.len();
            }
            com_release(attrs);
        }

        let mut caret_r: *mut ITfRange = ptr::null_mut();
        if succeeded(ITfRange::clone_range(range, &mut caret_r)) && !caret_r.is_null() {
            let mut moved: LONG = 0;
            ITfRange::collapse(caret_r, ec, TF_ANCHOR_START);
            let at = if preedit.cursor < 0 {
                text.len()
            } else {
                preedit.cursor as usize
            };
            ITfRange::shift_start(caret_r, ec, length16(&text, at), &mut moved, ptr::null());
            ITfRange::collapse(caret_r, ec, TF_ANCHOR_START);
            set_selection(ec, context, caret_r);
            com_release(caret_r);
        }
    }

    pub(crate) unsafe fn refresh_inline_preedit(&self) {
        let ctx = self.context_ptr();
        let comp = self.composition_ptr();
        if ctx.is_null() || comp.is_null() {
            return;
        }
        edit_session_sync(ctx, self.client_id(), TF_ES_READWRITE, |ec| {
            let comp = self.composition_ptr();
            let mut range: *mut ITfRange = ptr::null_mut();
            if !comp.is_null()
                && succeeded(ITfComposition::get_range(comp, &mut range))
                && !range.is_null()
            {
                self.write_inline_preedit(ec, ctx, range);
                com_release(range);
            }
            S_OK
        });
    }

    pub(crate) unsafe fn update(
        &self,
        ec: DWORD,
        context: *mut ITfContext,
        undone: &[u16],
    ) -> HRESULT {
        self.set_leaving(false);
        let commit_utf8 = self.take_reply_commit();
        let commit = to_wide_units(&commit_utf8);

        if !undone.is_empty()
            && (!self.composition_ptr().is_null() || !self.compose_over(ec, context, undone))
        {
            self.drop_undo();
        }
        let composing = self.reply_is_composing();

        // The committed text goes where the composition is, or at the caret.
        if !commit.is_empty() {
            self.set_committed(commit.clone());
            let comp = self.take_composition();
            if !comp.is_null() {
                Self::end_composition_with_text(ec, context, comp, &commit);
            } else {
                let mut insert_raw: *mut c_void = ptr::null_mut();
                if succeeded(IUnknown::query_interface(
                    context as *mut c_void,
                    &IID_ITF_INSERT_AT_SELECTION,
                    &mut insert_raw,
                )) && !insert_raw.is_null()
                {
                    let insert = insert_raw as *mut ITfInsertAtSelection;
                    let mut range: *mut ITfRange = ptr::null_mut();
                    if succeeded(ITfInsertAtSelection::insert_text_at_selection(
                        insert,
                        ec,
                        0,
                        commit.as_ptr(),
                        commit.len() as LONG,
                        &mut range,
                    )) && !range.is_null()
                    {
                        ITfRange::collapse(range, ec, TF_ANCHOR_END);
                        set_selection(ec, context, range);
                        com_release(range);
                    }
                    com_release(insert);
                }
            }
        }

        if !composing {
            self.set_list_waiting(false);
            self.end_composition(ec, context);
            if let Some(win) = self.window_rc() {
                if !win.noticing() {
                    win.hide();
                }
            }
        } else {
            if self.composition_ptr().is_null() {
                self.set_pinyin_row(pinyin_row_setting());
                let mut insert_raw: *mut c_void = ptr::null_mut();
                let mut compose_raw: *mut c_void = ptr::null_mut();
                let mut range: *mut ITfRange = ptr::null_mut();
                if succeeded(IUnknown::query_interface(
                    context as *mut c_void,
                    &IID_ITF_INSERT_AT_SELECTION,
                    &mut insert_raw,
                )) && !insert_raw.is_null()
                    && succeeded(ITfInsertAtSelection::insert_text_at_selection(
                        insert_raw as *mut ITfInsertAtSelection,
                        ec,
                        TF_IAS_QUERYONLY,
                        ptr::null(),
                        0,
                        &mut range,
                    ))
                    && !range.is_null()
                    && succeeded(IUnknown::query_interface(
                        context as *mut c_void,
                        &IID_ITF_CONTEXT_COMPOSITION,
                        &mut compose_raw,
                    ))
                    && !compose_raw.is_null()
                {
                    let mut comp: *mut ITfComposition = ptr::null_mut();
                    if succeeded(ITfContextComposition::start_composition(
                        compose_raw as *mut ITfContextComposition,
                        ec,
                        range,
                        self.composition_sink_ptr(),
                        &mut comp,
                    )) {
                        self.set_composition(comp);
                    }
                }
                com_release(compose_raw as *mut IUnknown);
                com_release(range);
                com_release(insert_raw as *mut IUnknown);
            }

            let was_inline = self.inline_preedit();
            let comp = self.composition_ptr();
            let mut range: *mut ITfRange = ptr::null_mut();
            if !comp.is_null()
                && succeeded(ITfComposition::get_range(comp, &mut range))
                && !range.is_null()
            {
                if was_inline {
                    self.write_inline_preedit(ec, context, range);
                }

                let mut start: *mut ITfRange = ptr::null_mut();
                if succeeded(ITfRange::clone_range(range, &mut start)) && !start.is_null() {
                    ITfRange::collapse(start, ec, TF_ANCHOR_START);
                    self.set_caret(caret_rect(ec, context, start));
                    com_release(start);
                }
                com_release(range);
            }

            if !self.window_waits(!commit.is_empty() || !undone.is_empty()) {
                if let Some(win) = self.window_rc() {
                    let reply = self.reply_clone();
                    let caret = self.caret();
                    win.show(&reply, !was_inline, &caret);
                }
                // Entering UI-less mode (`show == 0`) on this keystroke flips `inline_preedit()`
                // to true; refresh the composition text immediately under the existing edit lock.
                if !was_inline && self.inline_preedit() {
                    let comp = self.composition_ptr();
                    let mut range: *mut ITfRange = ptr::null_mut();
                    if !comp.is_null()
                        && succeeded(ITfComposition::get_range(comp, &mut range))
                        && !range.is_null()
                    {
                        self.write_inline_preedit(ec, context, range);
                        com_release(range);
                    }
                }
            }
        }

        let (notice, icon) = self.take_reply_notice_and_icon();
        if !notice.is_empty() && !composing {
            if let Some(win) = self.window_rc() {
                let mut sel = TfSelection::default();
                let mut n: ULONG = 0;
                let mut caret = Rect::default();
                if succeeded(ITfContext::get_selection(
                    context,
                    ec,
                    TF_DEFAULT_SELECTION,
                    1,
                    &mut sel,
                    &mut n,
                )) && n != 0
                    && !sel.range.is_null()
                {
                    caret = caret_rect(ec, context, sel.range);
                    com_release(sel.range);
                }
                if caret.left != 0 || caret.top != 0 || caret.right != 0 || caret.bottom != 0 {
                    let (notice_str, icon_str) = if matches!(notice.as_str(), "中" | "拼" | "五")
                    {
                        let r_lang = self.reply_lang();
                        let eff_lang = if r_lang == Lang::English {
                            self.lang()
                        } else {
                            r_lang
                        };
                        let (has_zh, has_wb, _) = query_enabled_sebtype_profiles();
                        let both_chinese = has_zh && has_wb;
                        (
                            resolve_chinese_notice(&notice, eff_lang, both_chinese),
                            resolve_chinese_icon(&icon, eff_lang, both_chinese),
                        )
                    } else {
                        (notice.as_str(), icon.as_str())
                    };
                    self.set_caret(caret);
                    win.notice(notice_str, icon_str, &caret);
                }
            }
        }
        S_OK
    }
}
