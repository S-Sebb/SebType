//! TSF text service lifecycle, COM identity, focus, language profiles, and compartment hooks.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicI32, Ordering};

use sebtype_core::{modifier, not_ready_icon, Lang, MenuItem, Preedit, Readiness};
use sebtype_win_server::protocol::{left_in_field, DrawQueue, Op, Reply, Request};

use crate::candidate_window::CandidateWindow;
use crate::com::*;
use crate::dll::DLL_REFS;
use crate::edit_session::edit_session_sync;
use crate::guids::*;
use crate::langbar::LangBarButton;
use crate::surrounding::SurroundingGate;
use crate::ui_element::com_impl::CandidateUiElement;
use crate::ui_element::conversion_mode_for_icon;
use crate::win32::*;

mod candidates;
mod edit;
mod ipc;
mod keys;
mod vtables;

use ipc::{close_idle_server_pipes, ACTIVE_SERVICES};
pub(crate) use keys::K_REPLAY_WINDOW_CLASS_W;
use vtables::{
    TS_ATTR_PROV_VTBL, TS_COMPART_SINK_VTBL, TS_COMP_SINK_VTBL, TS_KEY_SINK_VTBL,
    TS_PROFILE_SINK_VTBL, TS_TIP_VTBL, TS_TM_SINK_VTBL,
};

pub(super) const K_MAX_SURROUNDING_UNITS: LONG = 256;
pub(super) const PTR_SIZE: usize = std::mem::size_of::<usize>();

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum InputField {
    Unknown,
    Text,
    Private,
    Password,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Tested {
    pub(super) w_param: WPARAM,
    pub(super) release: bool,
    pub(super) eaten: bool,
    pub(super) pending: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Held {
    pub(super) w_param: WPARAM,
    pub(super) l_param: LPARAM,
    pub(super) state: [u8; 256],
    pub(super) own: bool,
}

/// RAII COM reference guard for `TextService` callbacks (Win32 timers, window procedures).
/// Uses [`TextService::try_add_ref`] so reentrant callbacks during final teardown (`refs == 0`)
/// fail safely instead of reviving a dying object and triggering a recursive double-free.
pub(crate) struct ServiceRefGuard(*const TextService);

impl ServiceRefGuard {
    pub(crate) unsafe fn try_acquire(svc: *const TextService) -> Option<Self> {
        if svc.is_null() || !(*svc).try_add_ref() {
            return None;
        }
        Some(Self(svc))
    }

    pub(crate) unsafe fn get(&self) -> &TextService {
        &*self.0
    }
}

impl Drop for ServiceRefGuard {
    fn drop(&mut self) {
        // SAFETY: Releases the COM reference taken in `ServiceRefGuard::try_acquire`.
        unsafe { (*self.0).release() };
    }
}

pub(super) unsafe fn get_compartment(owner: *mut c_void, guid: &Guid) -> *mut ITfCompartment {
    if owner.is_null() {
        return ptr::null_mut();
    }
    let mut mgr_raw: *mut c_void = ptr::null_mut();
    let mut comp: *mut ITfCompartment = ptr::null_mut();
    if succeeded(IUnknown::query_interface(
        owner,
        &IID_ITF_COMPARTMENT_MGR,
        &mut mgr_raw,
    )) && !mgr_raw.is_null()
    {
        let mgr = mgr_raw as *mut ITfCompartmentMgr;
        ITfCompartmentMgr::get_compartment(mgr, guid, &mut comp);
        com_release(mgr);
    }
    comp
}

pub(super) unsafe fn compartment_value(owner: *mut c_void, guid: &Guid, fallback: i32) -> i32 {
    let comp = get_compartment(owner, guid);
    if comp.is_null() {
        return fallback;
    }
    let mut v = Variant::default();
    VariantInit(&mut v);
    let val = if ITfCompartment::get_value(comp, &mut v) == S_OK && v.vt == VT_I4 {
        v.data.l_val
    } else {
        fallback
    };
    VariantClear(&mut v);
    com_release(comp);
    val
}

// --- TextService (7 COM interfaces) ---

#[repr(C)]
pub struct TextService {
    // 7 COM interface vtable pointers at offsets 0..6 * sizeof(usize).
    vtbl_tip: *const ITfTextInputProcessorExVtbl,
    vtbl_thread_mgr_sink: *const ITfThreadMgrEventSinkVtbl,
    vtbl_key_sink: *const ITfKeyEventSinkVtbl,
    vtbl_comp_sink: *const ITfCompositionSinkVtbl,
    vtbl_attr_provider: *const ITfDisplayAttributeProviderVtbl,
    vtbl_profile_sink: *const ITfInputProcessorProfileActivationSinkVtbl,
    vtbl_compart_sink: *const ITfCompartmentEventSinkVtbl,

    refs: AtomicI32,
    pub(super) thread_mgr: Cell<*mut ITfThreadMgr>,
    pub(super) client_id: Cell<DWORD>,
    thread_mgr_cookie: Cell<DWORD>,
    activation_cookie: Cell<DWORD>,
    open_cookie: Cell<DWORD>,
    pub(super) composition: Cell<*mut ITfComposition>,
    pub(super) context: Cell<*mut ITfContext>,
    pub(super) field: Cell<InputField>,
    pub(super) surrounding_gate: Cell<SurroundingGate>,
    attr_input: Cell<DWORD>,
    attr_target: Cell<DWORD>,
    pub(super) lang: Cell<Lang>,
    pub(super) reply: RefCell<Reply>,
    pub(super) leaving: Cell<bool>,
    pub(super) foreground: Cell<bool>,
    pub(super) shift_focus: Cell<HWND>,
    pub(super) shift_interrupted: Cell<bool>,
    pinyin_row: Cell<bool>,
    pub(super) caret: Cell<Rect>,
    pub(super) tested: Cell<Tested>,
    pub(super) window: RefCell<Option<Rc<CandidateWindow>>>,
    pub(super) button: Cell<*mut LangBarButton>,
    ui_element: Cell<*mut CandidateUiElement>,
    ui_element_id: Cell<DWORD>,
    ui_element_active: Cell<bool>,
    ui_session_gen: Cell<u64>,
    pub(super) secure_mode: Cell<bool>,
    last_conversion_mode: Cell<Option<i32>>,
    pub(super) server_started: Cell<u64>,
    pub(super) held: RefCell<Vec<Held>>,
    pub(super) replayed: RefCell<Vec<Held>>,
    pub(super) held_for: Cell<HWND>,
    pub(super) replay_window: Cell<HWND>,
    pub(super) real_state: RefCell<[u8; 256]>,
    pub(super) settling: Cell<bool>,
    pub(super) settle_own: Cell<bool>,
    pub(super) committed: RefCell<Vec<u16>>,
    pub(super) rejected: Cell<bool>,
    pub(super) replaying: Cell<bool>,
    pub(super) replay_own: Cell<bool>,
    pub(super) warned: Cell<bool>,
    pub(super) poll: Cell<usize>,
    pub(super) refresh_timer: Cell<usize>,
    pub(super) refresh_until: Cell<u64>,
    pub(super) list_waiting: Cell<bool>,
    pub(super) list_wait_since: Cell<u64>,
    pub(super) draw_queue: RefCell<DrawQueue<Held>>,
    pub(super) draw_gen: Cell<u32>,
    pub(super) draw_timer: Cell<usize>,
    pub(super) draw_context: Cell<*mut ITfContext>,
}

const _: () = assert!(std::mem::offset_of!(TextService, vtbl_thread_mgr_sink) == PTR_SIZE);
const _: () = assert!(std::mem::offset_of!(TextService, vtbl_key_sink) == 2 * PTR_SIZE);
const _: () = assert!(std::mem::offset_of!(TextService, vtbl_comp_sink) == 3 * PTR_SIZE);
const _: () = assert!(std::mem::offset_of!(TextService, vtbl_attr_provider) == 4 * PTR_SIZE);
const _: () = assert!(std::mem::offset_of!(TextService, vtbl_profile_sink) == 5 * PTR_SIZE);
const _: () = assert!(std::mem::offset_of!(TextService, vtbl_compart_sink) == 6 * PTR_SIZE);

impl TextService {
    pub fn new_com() -> *mut Self {
        DLL_REFS.fetch_add(1, Ordering::SeqCst);
        Box::into_raw(Box::new(Self {
            vtbl_tip: &TS_TIP_VTBL,
            vtbl_thread_mgr_sink: &TS_TM_SINK_VTBL,
            vtbl_key_sink: &TS_KEY_SINK_VTBL,
            vtbl_comp_sink: &TS_COMP_SINK_VTBL,
            vtbl_attr_provider: &TS_ATTR_PROV_VTBL,
            vtbl_profile_sink: &TS_PROFILE_SINK_VTBL,
            vtbl_compart_sink: &TS_COMPART_SINK_VTBL,
            refs: AtomicI32::new(1),
            thread_mgr: Cell::new(ptr::null_mut()),
            client_id: Cell::new(TF_CLIENTID_NULL),
            thread_mgr_cookie: Cell::new(TF_INVALID_COOKIE),
            activation_cookie: Cell::new(TF_INVALID_COOKIE),
            open_cookie: Cell::new(TF_INVALID_COOKIE),
            composition: Cell::new(ptr::null_mut()),
            context: Cell::new(ptr::null_mut()),
            field: Cell::new(InputField::Unknown),
            surrounding_gate: Cell::new(SurroundingGate::new()),
            attr_input: Cell::new(TF_INVALID_GUIDATOM),
            attr_target: Cell::new(TF_INVALID_GUIDATOM),
            lang: Cell::new(Lang::Chinese),
            reply: RefCell::new(Reply::default()),
            leaving: Cell::new(false),
            foreground: Cell::new(true),
            shift_focus: Cell::new(ptr::null_mut()),
            shift_interrupted: Cell::new(false),
            pinyin_row: Cell::new(true),
            caret: Cell::new(Rect::default()),
            tested: Cell::new(Tested::default()),
            window: RefCell::new(None),
            button: Cell::new(ptr::null_mut()),
            ui_element: Cell::new(ptr::null_mut()),
            ui_element_id: Cell::new(0),
            ui_element_active: Cell::new(false),
            ui_session_gen: Cell::new(0),
            secure_mode: Cell::new(false),
            last_conversion_mode: Cell::new(None),
            server_started: Cell::new(0),
            held: RefCell::new(Vec::new()),
            replayed: RefCell::new(Vec::new()),
            held_for: Cell::new(ptr::null_mut()),
            replay_window: Cell::new(ptr::null_mut()),
            real_state: RefCell::new([0u8; 256]),
            settling: Cell::new(false),
            settle_own: Cell::new(false),
            committed: RefCell::new(Vec::new()),
            rejected: Cell::new(false),
            replaying: Cell::new(false),
            replay_own: Cell::new(false),
            warned: Cell::new(false),
            poll: Cell::new(0),
            refresh_timer: Cell::new(0),
            refresh_until: Cell::new(0),
            list_waiting: Cell::new(false),
            list_wait_since: Cell::new(0),
            draw_queue: RefCell::new(DrawQueue::default()),
            draw_gen: Cell::new(0),
            draw_timer: Cell::new(0),
            draw_context: Cell::new(ptr::null_mut()),
        }))
    }

    pub(super) unsafe fn from_slot<'a>(this: *mut c_void, slot: usize) -> &'a Self {
        &*((this as *const u8).sub(slot * PTR_SIZE) as *const Self)
    }

    pub fn add_ref(&self) -> ULONG {
        (self.refs.fetch_add(1, Ordering::SeqCst) + 1) as ULONG
    }

    /// Increments the COM refcount only if it is currently positive, preventing reentrant
    /// Win32 callbacks during final teardown (`refs == 0`) from reviving a dying `TextService`.
    pub(crate) fn try_add_ref(&self) -> bool {
        let mut cur = self.refs.load(Ordering::SeqCst);
        loop {
            if cur <= 0 {
                return false;
            }
            match self
                .refs
                .compare_exchange_weak(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    pub unsafe fn release(&self) -> ULONG {
        let prev = self.refs.fetch_sub(1, Ordering::SeqCst);
        let n = prev - 1;
        if n == 0 {
            // Phase 1: Mark inactive and detach all callback/hook/timer/window sources before
            // releasing any external COM references that could reenter into this thread.
            self.leaving.set(true);
            let tm = self.thread_mgr.replace(ptr::null_mut());
            self.disarm_shift_hook();
            self.stop_watching();
            self.stop_refreshing();
            *self.draw_queue.borrow_mut() = DrawQueue::default();
            let draw_ctx = self.detach_draw_timer();
            self.end_replay();
            let rw = self.replay_window.replace(ptr::null_mut());
            if !rw.is_null() {
                SetWindowLongPtrW(rw, GWLP_USERDATA, 0);
                DestroyWindow(rw);
            }
            let btn = self.button.replace(ptr::null_mut());
            if !btn.is_null() {
                (*btn).detach();
            }
            let elem = self.ui_element.replace(ptr::null_mut());
            if !elem.is_null() {
                (*elem).detach_service();
            }
            if let Some(win) = self.window.borrow_mut().take() {
                win.destroy_window();
            }
            let comp = self.composition.replace(ptr::null_mut());
            let ctx = self.context.replace(ptr::null_mut());

            // Phase 2: Release owned COM objects and external host references.
            if !btn.is_null() {
                (*btn).release();
            }
            if !elem.is_null() {
                (*elem).clear();
                (*elem).release();
            }
            com_release(draw_ctx);
            com_release(comp);
            com_release(ctx);
            if !tm.is_null() {
                com_release(tm);
                if ACTIVE_SERVICES.fetch_sub(1, Ordering::SeqCst) == 1 {
                    close_idle_server_pipes();
                }
            } else if ACTIVE_SERVICES.load(Ordering::SeqCst) == 0 {
                close_idle_server_pipes();
            }
            drop(Box::from_raw(self as *const Self as *mut Self));
            DLL_REFS.fetch_sub(1, Ordering::SeqCst);
        }
        n as ULONG
    }

    pub unsafe fn query_interface(&self, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return E_INVALIDARG;
        }
        let id = *riid;
        if id == IID_IUNKNOWN
            || id == IID_ITF_TEXT_INPUT_PROCESSOR
            || id == IID_ITF_TEXT_INPUT_PROCESSOR_EX
        {
            *out = &self.vtbl_tip as *const _ as *mut c_void;
        } else if id == IID_ITF_THREAD_MGR_EVENT_SINK {
            *out = &self.vtbl_thread_mgr_sink as *const _ as *mut c_void;
        } else if id == IID_ITF_KEY_EVENT_SINK {
            *out = &self.vtbl_key_sink as *const _ as *mut c_void;
        } else if id == IID_ITF_COMPOSITION_SINK {
            *out = &self.vtbl_comp_sink as *const _ as *mut c_void;
        } else if id == IID_ITF_DISPLAY_ATTRIBUTE_PROVIDER {
            *out = &self.vtbl_attr_provider as *const _ as *mut c_void;
        } else if id == IID_ITF_INPUT_PROCESSOR_PROFILE_ACTIVATION_SINK {
            *out = &self.vtbl_profile_sink as *const _ as *mut c_void;
        } else if id == IID_ITF_COMPARTMENT_EVENT_SINK {
            *out = &self.vtbl_compart_sink as *const _ as *mut c_void;
        } else {
            *out = ptr::null_mut();
            return E_NOINTERFACE;
        }
        self.add_ref();
        S_OK
    }

    // --- Accessors for edit.rs, langbar.rs, candidate_window.rs ---

    pub fn lang(&self) -> Lang {
        self.lang.get()
    }

    pub fn is_activated(&self) -> bool {
        !self.thread_mgr.get().is_null()
    }

    pub fn reply_lang(&self) -> Lang {
        self.reply.borrow().lang
    }

    pub fn reply_icon(&self) -> String {
        self.reply.borrow().icon.clone()
    }

    pub fn reply_menu(&self) -> Vec<MenuItem> {
        self.reply.borrow().menu.clone()
    }

    pub(crate) fn reply_clone(&self) -> Reply {
        self.reply.borrow().clone()
    }

    pub(crate) fn reply_preedit_clone(&self) -> Preedit {
        self.reply.borrow().preedit.clone()
    }

    pub(crate) fn reply_preedit_text(&self) -> String {
        let r = self.reply.borrow();
        let mut s = String::new();
        for seg in &r.preedit.segments {
            s.push_str(&seg.text);
        }
        s
    }

    pub(crate) fn reply_is_composing(&self) -> bool {
        let r = self.reply.borrow();
        !r.preedit.is_empty() || !r.page.is_empty() || !r.aux.is_empty()
    }

    pub(crate) fn take_reply_commit(&self) -> String {
        std::mem::take(&mut self.reply.borrow_mut().commit)
    }

    pub(crate) fn take_reply_notice_and_icon(&self) -> (String, String) {
        let mut r = self.reply.borrow_mut();
        let notice = std::mem::take(&mut r.notice);
        let icon = r.icon.clone();
        (notice, icon)
    }

    pub(crate) fn ui_element_hidden(&self) -> bool {
        if !self.ui_element_active.get() {
            return false;
        }
        let elem = self.ui_element.get();
        !elem.is_null() && unsafe { !(*elem).is_shown() }
    }

    pub(crate) fn inline_preedit(&self) -> bool {
        self.reply.borrow().lang == Lang::Japanese
            || !self.pinyin_row.get()
            || self.ui_element_hidden()
    }

    pub(crate) fn client_id(&self) -> DWORD {
        self.client_id.get()
    }

    pub(crate) fn composition_ptr(&self) -> *mut ITfComposition {
        self.composition.get()
    }

    pub(crate) fn set_composition(&self, comp: *mut ITfComposition) {
        self.composition.set(comp);
    }

    pub(crate) fn take_composition(&self) -> *mut ITfComposition {
        self.composition.replace(ptr::null_mut())
    }

    pub(crate) fn context_ptr(&self) -> *mut ITfContext {
        self.context.get()
    }

    pub(crate) fn composition_sink_ptr(&self) -> *mut c_void {
        &self.vtbl_comp_sink as *const _ as *mut c_void
    }

    pub(crate) fn attr_input(&self) -> DWORD {
        self.attr_input.get()
    }

    pub(crate) fn attr_target(&self) -> DWORD {
        self.attr_target.get()
    }

    pub(crate) fn set_leaving(&self, v: bool) {
        self.leaving.set(v);
    }

    pub(crate) fn set_pinyin_row(&self, v: bool) {
        self.pinyin_row.set(v);
    }

    pub(crate) fn set_list_waiting(&self, v: bool) {
        self.list_waiting.set(v);
    }

    pub(crate) fn caret(&self) -> Rect {
        self.caret.get()
    }

    pub(crate) fn set_caret(&self, r: Rect) {
        self.caret.set(r);
    }

    pub(crate) fn committed_snapshot(&self) -> Vec<u16> {
        self.committed.borrow().clone()
    }

    pub(crate) fn set_committed(&self, w: Vec<u16>) {
        *self.committed.borrow_mut() = w;
    }

    pub(crate) fn window_rc(&self) -> Option<Rc<CandidateWindow>> {
        self.window.borrow().clone()
    }

    pub(crate) fn filter_surrounding_read(&self, raw: Option<String>) -> Option<String> {
        let mut gate = self.surrounding_gate.get();
        let out = gate.filter(raw);
        self.surrounding_gate.set(gate);
        out
    }

    pub(super) fn reset_surrounding_gate(&self) {
        let mut gate = self.surrounding_gate.get();
        gate.reset();
        self.surrounding_gate.set(gate);
    }

    // --- Activation & Deactivation ---

    pub(super) unsafe fn activate_ex(
        &self,
        thread_mgr: *mut ITfThreadMgr,
        client_id: DWORD,
        flags: DWORD,
    ) -> HRESULT {
        if thread_mgr.is_null() {
            return E_INVALIDARG;
        }
        if !self.thread_mgr.get().is_null() {
            self.deactivate();
        }
        self.secure_mode.set((flags & TF_TMAE_SECUREMODE) != 0);
        self.last_conversion_mode.set(None);
        self.thread_mgr.set(thread_mgr);
        IUnknown::add_ref(thread_mgr as *mut c_void);
        ACTIVE_SERVICES.fetch_add(1, Ordering::SeqCst);
        self.client_id.set(client_id);
        self.leaving.set(false);
        self.foreground.set(true);
        self.field.set(InputField::Unknown);
        self.reset_surrounding_gate();
        self.shift_focus.set(ptr::null_mut());
        self.shift_interrupted.set(false);

        let mut src_raw: *mut c_void = ptr::null_mut();
        if succeeded(IUnknown::query_interface(
            thread_mgr as *mut c_void,
            &IID_ITF_SOURCE,
            &mut src_raw,
        )) && !src_raw.is_null()
        {
            let src = src_raw as *mut ITfSource;
            let mut tm_cookie = TF_INVALID_COOKIE;
            let mut act_cookie = TF_INVALID_COOKIE;
            ITfSource::advise_sink(
                src,
                &IID_ITF_THREAD_MGR_EVENT_SINK,
                &self.vtbl_thread_mgr_sink as *const _ as *mut c_void,
                &mut tm_cookie,
            );
            ITfSource::advise_sink(
                src,
                &IID_ITF_INPUT_PROCESSOR_PROFILE_ACTIVATION_SINK,
                &self.vtbl_profile_sink as *const _ as *mut c_void,
                &mut act_cookie,
            );
            self.thread_mgr_cookie.set(tm_cookie);
            self.activation_cookie.set(act_cookie);
            com_release(src);
        }

        let mut keys_raw: *mut c_void = ptr::null_mut();
        if succeeded(IUnknown::query_interface(
            thread_mgr as *mut c_void,
            &IID_ITF_KEYSTROKE_MGR,
            &mut keys_raw,
        )) && !keys_raw.is_null()
        {
            let keys = keys_raw as *mut ITfKeystrokeMgr;
            ITfKeystrokeMgr::advise_key_event_sink(
                keys,
                client_id,
                &self.vtbl_key_sink as *const _ as *mut c_void,
                1,
            );
            com_release(keys);
        }

        let mut cat_raw: *mut c_void = ptr::null_mut();
        if succeeded(CoCreateInstance(
            &CLSID_TF_CATEGORY_MGR,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_CATEGORY_MGR,
            &mut cat_raw,
        )) && !cat_raw.is_null()
        {
            let cats = cat_raw as *mut ITfCategoryMgr;
            let mut a_in = TF_INVALID_GUIDATOM;
            let mut a_tgt = TF_INVALID_GUIDATOM;
            ITfCategoryMgr::register_guid(cats, &K_ATTR_INPUT, &mut a_in);
            ITfCategoryMgr::register_guid(cats, &K_ATTR_TARGET, &mut a_tgt);
            self.attr_input.set(a_in);
            self.attr_target.set(a_tgt);
            com_release(cats);
        }

        let prev_win = self
            .window
            .borrow_mut()
            .replace(CandidateWindow::new(self as *const Self));
        if let Some(old_win) = prev_win {
            old_win.destroy_window();
        }

        let btn = LangBarButton::new_com(self as *const Self);
        self.button.set(btn);
        let mut items_raw: *mut c_void = ptr::null_mut();
        if succeeded(IUnknown::query_interface(
            thread_mgr as *mut c_void,
            &IID_ITF_LANG_BAR_ITEM_MGR,
            &mut items_raw,
        )) && !items_raw.is_null()
        {
            let items = items_raw as *mut ITfLangBarItemMgr;
            ITfLangBarItemMgr::add_item(items, btn as *mut c_void);
            com_release(items);
        }

        self.set_open();
        let open = get_compartment(
            thread_mgr as *mut c_void,
            &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
        );
        if !open.is_null() {
            let mut open_src_raw: *mut c_void = ptr::null_mut();
            if succeeded(IUnknown::query_interface(
                open as *mut c_void,
                &IID_ITF_SOURCE,
                &mut open_src_raw,
            )) && !open_src_raw.is_null()
            {
                let open_src = open_src_raw as *mut ITfSource;
                let mut open_cookie = TF_INVALID_COOKIE;
                ITfSource::advise_sink(
                    open_src,
                    &IID_ITF_COMPARTMENT_EVENT_SINK,
                    &self.vtbl_compart_sink as *const _ as *mut c_void,
                    &mut open_cookie,
                );
                self.open_cookie.set(open_cookie);
                com_release(open_src);
            }
            com_release(open);
        }

        // Determine active profile: 中文 or 日本語.
        let mut initialized = false;
        let mut prof_raw: *mut c_void = ptr::null_mut();
        if succeeded(CoCreateInstance(
            &CLSID_TF_INPUT_PROCESSOR_PROFILES,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_INPUT_PROCESSOR_PROFILE_MGR,
            &mut prof_raw,
        )) && !prof_raw.is_null()
        {
            let profiles = prof_raw as *mut ITfInputProcessorProfileMgr;
            let mut p = TfInputProcessorProfile::default();
            if succeeded(ITfInputProcessorProfileMgr::get_active_profile(
                profiles,
                &GUID_TFCAT_TIP_KEYBOARD,
                &mut p,
            )) && p.clsid == K_CLSID
            {
                self.set_language(&p.guid_profile);
                initialized = true;
            }
            com_release(profiles);
        }
        if !initialized {
            let layout_lang = primary_lang_id((GetKeyboardLayout(0) as usize & 0xffff) as u16);
            self.set_language(if layout_lang == LANG_JAPANESE {
                &K_PROFILE_JA
            } else {
                &K_PROFILE_ZH
            });
        }

        let mut focused: *mut ITfDocumentMgr = ptr::null_mut();
        if succeeded(ITfThreadMgr::get_focus(thread_mgr, &mut focused)) && !focused.is_null() {
            self.focus(focused);
            com_release(focused);
        }
        S_OK
    }

    pub(super) unsafe fn deactivate(&self) -> HRESULT {
        self.leaving.set(true);
        self.foreground.set(true);
        self.disarm_shift_hook();
        self.shift_focus.set(ptr::null_mut());
        self.shift_interrupted.set(false);
        self.forget_held();

        let ctx = self.context.get();
        if !self.composition.get().is_null() && !ctx.is_null() {
            edit_session_sync(ctx, self.client_id.get(), TF_ES_READWRITE, |ec| {
                self.end_composition(ec, ctx)
            });
        }
        let ctx = self.context.replace(ptr::null_mut());
        if !ctx.is_null() {
            let mut q = Request::new(Op::FocusOut);
            q.lang = self.lang.get();
            if self.send(&q) {
                self.reply.borrow_mut().commit.clear();
            }
            com_release(ctx);
        }

        self.stop_watching();
        self.stop_refreshing();
        self.end_ui_element();
        let elem = self.ui_element.replace(ptr::null_mut());
        if !elem.is_null() {
            (*elem).detach_service();
            (*elem).clear();
            (*elem).release();
        }
        let win = self.window.borrow_mut().take();
        if let Some(win) = win {
            win.destroy_window();
        }
        self.last_conversion_mode.set(None);
        self.secure_mode.set(false);
        self.field.set(InputField::Unknown);
        self.reset_surrounding_gate();
        self.end_replay();
        self.held.borrow_mut().clear();
        self.settling.set(false);
        self.rejected.set(false);
        let rw = self.replay_window.replace(ptr::null_mut());
        if !rw.is_null() {
            SetWindowLongPtrW(rw, GWLP_USERDATA, 0);
            DestroyWindow(rw);
        }

        let tm = self.thread_mgr.get();
        let was_active = !tm.is_null();
        let btn = self.button.replace(ptr::null_mut());
        if !btn.is_null() {
            if !tm.is_null() {
                let mut items_raw: *mut c_void = ptr::null_mut();
                if succeeded(IUnknown::query_interface(
                    tm as *mut c_void,
                    &IID_ITF_LANG_BAR_ITEM_MGR,
                    &mut items_raw,
                )) && !items_raw.is_null()
                {
                    let items = items_raw as *mut ITfLangBarItemMgr;
                    ITfLangBarItemMgr::remove_item(items, btn as *mut c_void);
                    com_release(items);
                }
            }
            (*btn).detach();
            (*btn).release();
        }

        if !tm.is_null() {
            let mut keys_raw: *mut c_void = ptr::null_mut();
            if succeeded(IUnknown::query_interface(
                tm as *mut c_void,
                &IID_ITF_KEYSTROKE_MGR,
                &mut keys_raw,
            )) && !keys_raw.is_null()
            {
                let keys = keys_raw as *mut ITfKeystrokeMgr;
                ITfKeystrokeMgr::unadvise_key_event_sink(keys, self.client_id.get());
                com_release(keys);
            }

            let open = get_compartment(tm as *mut c_void, &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE);
            if !open.is_null() {
                let mut open_src_raw: *mut c_void = ptr::null_mut();
                if succeeded(IUnknown::query_interface(
                    open as *mut c_void,
                    &IID_ITF_SOURCE,
                    &mut open_src_raw,
                )) && !open_src_raw.is_null()
                {
                    let open_src = open_src_raw as *mut ITfSource;
                    ITfSource::unadvise_sink(open_src, self.open_cookie.get());
                    com_release(open_src);
                }
                com_release(open);
            }
            self.open_cookie.set(TF_INVALID_COOKIE);

            let mut src_raw: *mut c_void = ptr::null_mut();
            if succeeded(IUnknown::query_interface(
                tm as *mut c_void,
                &IID_ITF_SOURCE,
                &mut src_raw,
            )) && !src_raw.is_null()
            {
                let src = src_raw as *mut ITfSource;
                ITfSource::unadvise_sink(src, self.thread_mgr_cookie.get());
                ITfSource::unadvise_sink(src, self.activation_cookie.get());
                com_release(src);
            }
            self.thread_mgr_cookie.set(TF_INVALID_COOKIE);
            self.activation_cookie.set(TF_INVALID_COOKIE);
            self.thread_mgr.set(ptr::null_mut());
            com_release(tm);
        }
        self.client_id.set(TF_CLIENTID_NULL);
        if was_active && ACTIVE_SERVICES.fetch_sub(1, Ordering::SeqCst) == 1 {
            close_idle_server_pipes();
        }
        S_OK
    }

    pub(super) unsafe fn set_open(&self) {
        let tm = self.thread_mgr.get();
        let open = get_compartment(tm as *mut c_void, &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE);
        if !open.is_null() {
            let v = Variant::i4(1);
            ITfCompartment::set_value(open, self.client_id.get(), &v);
            com_release(open);
        }
        self.update_conversion_mode(true);
    }

    pub(super) unsafe fn update_conversion_mode(&self, force: bool) {
        let tm = self.thread_mgr.get();
        if tm.is_null() {
            return;
        }
        let mode = {
            let r = self.reply.borrow();
            let eff_lang = if r.lang == Lang::English && self.lang.get() != Lang::English {
                self.lang.get()
            } else {
                r.lang
            };
            conversion_mode_for_icon(eff_lang, &r.icon)
        };
        if !force && self.last_conversion_mode.get() == Some(mode) {
            return;
        }
        let comp = get_compartment(
            tm as *mut c_void,
            &GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION,
        );
        if !comp.is_null() {
            let v = Variant::i4(mode);
            if succeeded(ITfCompartment::set_value(comp, self.client_id.get(), &v)) {
                self.last_conversion_mode.set(Some(mode));
            }
            com_release(comp);
        }
    }

    /// Updates the live candidate window when the TSF host calls `ITfUIElement::Show`.
    pub(crate) unsafe fn on_ui_element_show_changed(&self, visible: bool) {
        if self.leaving.get() || self.thread_mgr.get().is_null() {
            return;
        }
        if let Some(win) = self.window_rc() {
            if !visible {
                win.hide_visual();
            } else if self.ui_element_active.get() {
                let reply = self.reply_clone();
                let caret = self.caret();
                win.show_visual_only(&reply, !self.inline_preedit(), &caret);
            }
        }
    }

    /// Updates the active TSF `ITfCandidateListUIElement` with an empty snapshot so UI-less
    /// hosts clear stale candidates without ending host visibility ownership.
    pub(crate) unsafe fn clear_ui_element_items(&self) -> bool {
        if !self.ui_element_active.get() {
            return !self.leaving.get() && !self.thread_mgr.get().is_null();
        }
        let tm = self.thread_mgr.get();
        if self.leaving.get() || tm.is_null() {
            return false;
        }
        let elem = self.ui_element.get();
        if elem.is_null() {
            return false;
        }
        let mut focused: *mut ITfDocumentMgr = ptr::null_mut();
        if failed(ITfThreadMgr::get_focus(tm, &mut focused)) {
            focused = ptr::null_mut();
        }
        (*elem).update(Vec::new(), -1, focused);
        com_release(focused);

        let mut mgr_raw: *mut c_void = ptr::null_mut();
        if failed(IUnknown::query_interface(
            tm as *mut c_void,
            &IID_ITF_UI_ELEMENT_MGR,
            &mut mgr_raw,
        )) || mgr_raw.is_null()
        {
            return (*elem).is_shown();
        }
        let mgr = mgr_raw as *mut ITfUIElementMgr;
        struct Guard<'a> {
            svc: &'a TextService,
            elem: *mut CandidateUiElement,
        }
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                // SAFETY: Releases extra `CandidateUiElement` ref before `TextService` ref.
                unsafe {
                    (*self.elem).release();
                    self.svc.release();
                }
            }
        }
        self.add_ref();
        (*elem).add_ref();
        let _guard = Guard { svc: self, elem };
        let gen = self.ui_session_gen.get();
        ITfUIElementMgr::update_ui_element(mgr, self.ui_element_id.get());
        com_release(mgr);
        if self.leaving.get() || self.thread_mgr.get() != tm || self.ui_session_gen.get() != gen {
            false
        } else {
            (*elem).is_shown()
        }
    }

    /// Updates the TSF `ITfCandidateListUIElement` snapshot and notifies `ITfUIElementMgr`.
    /// Returns `true` if SebType should render its own `CandidateWindow`, or `false` if the
    /// host took over rendering (UI-less mode) or the service deactivated reentrantly.
    pub(crate) unsafe fn update_ui_element_items(&self, items: Vec<String>, cursor: i32) -> bool {
        if items.is_empty() {
            return self.clear_ui_element_items();
        }
        let tm = self.thread_mgr.get();
        if self.leaving.get() || tm.is_null() {
            return false;
        }

        let mut elem = self.ui_element.get();
        if elem.is_null() {
            elem = CandidateUiElement::new_com(self as *const Self);
            self.ui_element.set(elem);
        }

        let mut focused: *mut ITfDocumentMgr = ptr::null_mut();
        if failed(ITfThreadMgr::get_focus(tm, &mut focused)) {
            focused = ptr::null_mut();
        }
        (*elem).update(items, cursor, focused);
        com_release(focused);

        let mut mgr_raw: *mut c_void = ptr::null_mut();
        if failed(IUnknown::query_interface(
            tm as *mut c_void,
            &IID_ITF_UI_ELEMENT_MGR,
            &mut mgr_raw,
        )) || mgr_raw.is_null()
        {
            return !self.leaving.get() && !self.thread_mgr.get().is_null();
        }
        let mgr = mgr_raw as *mut ITfUIElementMgr;

        // Guard both `TextService` and `CandidateUiElement` across reentrant host callbacks.
        struct UiCallbackGuard<'a> {
            svc: &'a TextService,
            elem: *mut CandidateUiElement,
        }
        impl Drop for UiCallbackGuard<'_> {
            fn drop(&mut self) {
                // SAFETY: Releases the extra `CandidateUiElement` ref and finally `TextService`.
                unsafe {
                    if !self.elem.is_null() {
                        (*self.elem).release();
                    }
                    self.svc.release();
                }
            }
        }

        self.add_ref();
        (*elem).add_ref();
        let _guard = UiCallbackGuard { svc: self, elem };

        let gen = self.ui_session_gen.get();
        let show_self = if !self.ui_element_active.get() {
            let mut show: BOOL = 1;
            let mut id: DWORD = 0;
            let hr =
                ITfUIElementMgr::begin_ui_element(mgr, elem as *mut c_void, &mut show, &mut id);
            if self.leaving.get() || self.thread_mgr.get() != tm || self.ui_session_gen.get() != gen
            {
                if succeeded(hr) {
                    ITfUIElementMgr::end_ui_element(mgr, id);
                }
                false
            } else if succeeded(hr) {
                self.ui_element_id.set(id);
                self.ui_element_active.set(true);
                let visible = show != 0;
                (*elem).set_shown(visible);
                visible
            } else {
                true
            }
        } else {
            ITfUIElementMgr::update_ui_element(mgr, self.ui_element_id.get());
            if self.leaving.get() || self.thread_mgr.get() != tm || self.ui_session_gen.get() != gen
            {
                false
            } else {
                (*elem).is_shown()
            }
        };
        com_release(mgr);
        show_self
    }

    /// Ends the active `ITfUIElementMgr` session, if any, and clears the snapshot.
    pub(crate) unsafe fn end_ui_element(&self) {
        self.ui_session_gen
            .set(self.ui_session_gen.get().wrapping_add(1));
        let was_active = self.ui_element_active.replace(false);
        let id = self.ui_element_id.replace(0);
        let elem = self.ui_element.get();
        if !elem.is_null() {
            (*elem).clear();
        }
        if was_active {
            let tm = self.thread_mgr.get();
            if !tm.is_null() {
                let mut mgr_raw: *mut c_void = ptr::null_mut();
                if succeeded(IUnknown::query_interface(
                    tm as *mut c_void,
                    &IID_ITF_UI_ELEMENT_MGR,
                    &mut mgr_raw,
                )) && !mgr_raw.is_null()
                {
                    let mgr = mgr_raw as *mut ITfUIElementMgr;
                    self.add_ref();
                    ITfUIElementMgr::end_ui_element(mgr, id);
                    com_release(mgr);
                    self.release();
                }
            }
        }
    }

    pub(super) unsafe fn bypassed(&self, context: *mut ITfContext) -> bool {
        compartment_value(
            self.thread_mgr.get() as *mut c_void,
            &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
            1,
        ) == 0
            || (!context.is_null()
                && compartment_value(
                    context as *mut c_void,
                    &GUID_COMPARTMENT_KEYBOARD_DISABLED,
                    0,
                ) != 0)
    }

    pub(super) unsafe fn drop_composition(&self) {
        self.forget_held();
        self.rejected.set(false);
        if self.settling.replace(false) {
            self.replay();
        }
        if !self.composition.get().is_null() && !self.context.get().is_null() {
            self.type_in(Vec::new());
        }
        if self.reply_is_composing() {
            self.drop_undo();
        }
        if let Some(win) = self.window_rc() {
            win.hide();
        }
    }

    pub(super) unsafe fn set_language(&self, profile: &Guid) {
        let lang = if *profile == K_PROFILE_JA {
            Lang::Japanese
        } else if *profile == K_PROFILE_WB {
            Lang::Wubi
        } else {
            Lang::Chinese
        };
        let switched = lang != self.lang.get();
        if switched {
            self.warned.set(false);
            self.forget_held();
            self.rejected.set(false);
            if self.settling.replace(false) {
                self.replay();
            }
        }
        self.lang.set(lang);
        let mut q = Request::new(Op::Language);
        q.lang = lang;
        q.key.mods = if (GetKeyState(VK_CAPITAL as i32) & 1) != 0 {
            modifier::LOCK
        } else {
            0
        };
        let unsent = self.take_reply_commit();
        if !self.send(&q) {
            *self.reply.borrow_mut() = Reply {
                lang,
                icon: not_ready_icon(lang, Readiness::Unavailable),
                ..Reply::default()
            };
        }
        if !unsent.is_empty() {
            self.reply.borrow_mut().commit.insert_str(0, &unsent);
        }
        if switched && !self.context.get().is_null() {
            let commit = self.take_reply_commit();
            self.type_in(to_wide_units(&commit));
        }
        if let Some(win) = self.window_rc() {
            win.hide();
        }
        self.update_button();
        self.watch_readiness();
    }

    pub(super) unsafe fn active(&self) -> bool {
        let mut ours = true;
        let mut raw: *mut c_void = ptr::null_mut();
        if succeeded(CoCreateInstance(
            &CLSID_TF_INPUT_PROCESSOR_PROFILES,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_INPUT_PROCESSOR_PROFILE_MGR,
            &mut raw,
        )) && !raw.is_null()
        {
            let profiles = raw as *mut ITfInputProcessorProfileMgr;
            let mut p = TfInputProcessorProfile::default();
            if succeeded(ITfInputProcessorProfileMgr::get_active_profile(
                profiles,
                &GUID_TFCAT_TIP_KEYBOARD,
                &mut p,
            )) {
                ours = p.clsid == K_CLSID;
            }
            com_release(profiles);
        }
        ours
    }

    pub(super) unsafe fn follow_layout(&self) {
        let mut raw: *mut c_void = ptr::null_mut();
        if succeeded(CoCreateInstance(
            &CLSID_TF_INPUT_PROCESSOR_PROFILES,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_INPUT_PROCESSOR_PROFILE_MGR,
            &mut raw,
        )) && !raw.is_null()
        {
            let profiles = raw as *mut ITfInputProcessorProfileMgr;
            let mut p = TfInputProcessorProfile::default();
            let ok = succeeded(ITfInputProcessorProfileMgr::get_active_profile(
                profiles,
                &GUID_TFCAT_TIP_KEYBOARD,
                &mut p,
            ));
            com_release(profiles);
            if ok && p.clsid == K_CLSID {
                let target = if p.guid_profile == K_PROFILE_JA {
                    Lang::Japanese
                } else if p.guid_profile == K_PROFILE_WB {
                    Lang::Wubi
                } else {
                    Lang::Chinese
                };
                if self.lang.get() != target {
                    self.set_language(&p.guid_profile);
                }
                return;
            }
        }
        let lang = primary_lang_id((GetKeyboardLayout(0) as usize & 0xffff) as u16);
        if lang == LANG_JAPANESE && self.lang.get() != Lang::Japanese {
            self.set_language(&K_PROFILE_JA);
        }
        if lang == LANG_CHINESE && !matches!(self.lang.get(), Lang::Chinese | Lang::Wubi) {
            self.set_language(&K_PROFILE_ZH);
        }
    }

    pub(super) unsafe fn on_composition_terminated(
        &self,
        ec: DWORD,
        composition: *mut ITfComposition,
    ) -> HRESULT {
        if composition == self.composition.get() && !composition.is_null() {
            self.drop_held();
            let unsent = self.take_reply_commit();
            let shown = self.reply_preedit_clone();
            let mut q = Request::new(Op::FocusOut);
            q.lang = self.lang.get();
            let answered = self.send(&q);
            let mut typed_str = left_in_field(answered, &self.reply.borrow(), &unsent, &shown);
            self.reply.borrow_mut().commit.clear();
            if !self.leaving.get() && !self.active() {
                self.leaving.set(true);
            }
            if self.leaving.get() {
                typed_str.clear();
            }
            let typed = to_wide_units(&typed_str);
            if self.leaving.get() || !typed.is_empty() {
                let mut range: *mut ITfRange = ptr::null_mut();
                if succeeded(ITfComposition::get_range(composition, &mut range)) && !range.is_null()
                {
                    let ptr_text = if typed.is_empty() {
                        [0u16; 1].as_ptr()
                    } else {
                        typed.as_ptr()
                    };
                    ITfRange::set_text(range, ec, 0, ptr_text, typed.len() as LONG);
                    com_release(range);
                }
            }
            com_release(self.composition.replace(ptr::null_mut()));
            if let Some(win) = self.window_rc() {
                win.hide();
            }
        }
        S_OK
    }
}
