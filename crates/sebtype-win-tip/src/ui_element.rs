//! TSF UI-less candidate list helpers (`ITfCandidateListUIElement` snapshot state,
//! Z-order band resolution, and input-mode conversion constants).
//!
//! The pure state and helper functions compile and test on Linux and Windows; the COM
//! `CandidateUiElement` implementation compiles on Windows with `feature = "full"`.

use sebtype_core::Lang;

// --- Window Z-order band constants ---

/// Standard desktop Z-order band (`ZBID_DESKTOP`).
pub const ZBID_DESKTOP: u32 = 1;

/// Resolves the Z-order band for the candidate window from the focused host window's band.
///
/// Hosts such as Windows 10 `SearchApp.exe` and Windows 11 `SearchHost.exe` sit in an elevated
/// band (e.g. `ZBID_IMMERSIVE_SEARCH`). Creating the candidate window in the same band keeps it
/// visible above the search surface.
#[inline]
pub const fn resolve_candidate_band(host_band: u32) -> u32 {
    if host_band > ZBID_DESKTOP {
        host_band
    } else {
        ZBID_DESKTOP
    }
}

// --- Standard TSF conversion mode constants (`TF_CONVERSIONMODE_*`) ---

pub const TF_CONVERSIONMODE_ALPHANUMERIC: i32 = 0x0000;
pub const TF_CONVERSIONMODE_NATIVE: i32 = 0x0001;
pub const TF_CONVERSIONMODE_KATAKANA: i32 = 0x0002;
pub const TF_CONVERSIONMODE_FULLSHAPE: i32 = 0x0008;
pub const TF_CONVERSIONMODE_ROMAN: i32 = 0x0010;
pub const TF_CONVERSIONMODE_CHARCODE: i32 = 0x0020;
pub const TF_CONVERSIONMODE_SOFTKEYBOARD: i32 = 0x0080;
pub const TF_CONVERSIONMODE_NOCONVERSION: i32 = 0x0100;
pub const TF_CONVERSIONMODE_EUDC: i32 = 0x0200;
pub const TF_CONVERSIONMODE_SYMBOL: i32 = 0x0400;
pub const TF_CONVERSIONMODE_FIXED: i32 = 0x0800;

/// Returns true when the tray icon represents direct Latin/ASCII input mode.
#[inline]
pub fn is_latin_icon(icon: &str) -> bool {
    icon == "en" || icon.ends_with("-a") || icon.ends_with("-caps")
}

/// Maps SebType's active language and tray icon key to a standard TSF conversion mode value
/// for `GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION`.
pub fn conversion_mode_for_icon(lang: Lang, icon: &str) -> i32 {
    if lang == Lang::English || is_latin_icon(icon) {
        TF_CONVERSIONMODE_ALPHANUMERIC
    } else if icon == "kata" {
        TF_CONVERSIONMODE_NATIVE | TF_CONVERSIONMODE_KATAKANA | TF_CONVERSIONMODE_FULLSHAPE
    } else if icon == "hira" {
        TF_CONVERSIONMODE_NATIVE | TF_CONVERSIONMODE_FULLSHAPE
    } else {
        TF_CONVERSIONMODE_NATIVE
    }
}

// --- `ITfCandidateListUIElement::GetUpdatedFlags` bitmask (`TF_CLUIE_*`) ---

pub const TF_CLUIE_DOCUMENTMGR: u32 = 0x0001;
pub const TF_CLUIE_COUNT: u32 = 0x0002;
pub const TF_CLUIE_SELECTION: u32 = 0x0004;
pub const TF_CLUIE_STRING: u32 = 0x0008;
pub const TF_CLUIE_PAGEINDEX: u32 = 0x0010;
pub const TF_CLUIE_CURRENTPAGE: u32 = 0x0020;

pub const TF_CLUIE_ALL: u32 = TF_CLUIE_DOCUMENTMGR
    | TF_CLUIE_COUNT
    | TF_CLUIE_SELECTION
    | TF_CLUIE_STRING
    | TF_CLUIE_PAGEINDEX
    | TF_CLUIE_CURRENTPAGE;

/// Portable candidate list state exposed through `ITfCandidateListUIElement`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CandidateListSnapshot {
    candidates: Vec<String>,
    selection: u32,
    current_page: u32,
    updated_flags: u32,
}

impl CandidateListSnapshot {
    pub const fn new() -> Self {
        Self {
            candidates: Vec::new(),
            selection: 0,
            current_page: 0,
            updated_flags: 0,
        }
    }

    /// Replaces the snapshot with the current candidate page items and highlighted index.
    pub fn update(&mut self, items: Vec<String>, cursor: i32) {
        self.candidates = items;
        self.selection = if self.candidates.is_empty() || cursor < 0 {
            0
        } else {
            let max_idx = (self.candidates.len() - 1) as u32;
            (cursor as u32).min(max_idx)
        };
        self.current_page = 0;
        self.updated_flags = TF_CLUIE_ALL;
    }

    pub fn clear(&mut self) {
        self.candidates.clear();
        self.selection = 0;
        self.current_page = 0;
        self.updated_flags = 0;
    }

    pub fn description(&self) -> &'static str {
        "SebType Candidates"
    }

    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }

    pub fn count(&self) -> u32 {
        self.candidates.len() as u32
    }

    pub fn selection(&self) -> u32 {
        if self.candidates.is_empty() {
            0
        } else {
            self.selection.min((self.candidates.len() - 1) as u32)
        }
    }

    pub fn get_string(&self, index: u32) -> Option<&str> {
        self.candidates.get(index as usize).map(String::as_str)
    }

    /// Number of pages represented by this snapshot (0 when empty, 1 otherwise).
    pub fn page_count(&self) -> u32 {
        if self.candidates.is_empty() {
            0
        } else {
            1
        }
    }

    /// Writes page start indices into `out`. Returns the required page count when `out` is
    /// empty (query mode) or `Ok(page_count)` if `out` is large enough; `Err(page_count)` if
    /// `out` is non-empty and too small.
    pub fn get_page_indices(&self, out: &mut [u32]) -> Result<u32, u32> {
        let count = self.page_count();
        if out.is_empty() {
            return Ok(count);
        }
        if (out.len() as u32) < count {
            return Err(count);
        }
        if count == 1 {
            out[0] = 0;
        }
        Ok(count)
    }

    /// Validates a `SetPageIndex` request for this single-page snapshot.
    pub fn set_page_indices(&mut self, indices: &[u32]) -> bool {
        if self.candidates.is_empty() {
            return indices.is_empty();
        }
        if indices.len() == 1 && indices[0] == 0 {
            self.current_page = 0;
            true
        } else {
            false
        }
    }

    pub fn current_page(&self) -> u32 {
        self.current_page
    }

    pub fn updated_flags(&self) -> u32 {
        self.updated_flags
    }
}

#[cfg(all(windows, feature = "full"))]
pub(crate) mod com_impl {
    use std::cell::{Cell, RefCell};
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicI32, Ordering};

    use super::CandidateListSnapshot;
    use crate::com::{
        com_release, ITfCandidateListUIElementVtbl, ITfDocumentMgr, ITfUIElementVtbl, IUnknown,
        IUnknownVtbl,
    };
    use crate::dll::DLL_REFS;
    use crate::guids::{
        Guid, IID_ITF_CANDIDATE_LIST_UI_ELEMENT, IID_ITF_UI_ELEMENT, IID_IUNKNOWN,
        K_CANDIDATE_UI_ELEMENT_GUID,
    };
    use crate::textservice::TextService;
    use crate::win32::*;

    /// Refcounted COM object implementing `ITfUIElement` and `ITfCandidateListUIElement`.
    #[repr(C)]
    pub struct CandidateUiElement {
        vtbl: *const ITfCandidateListUIElementVtbl,
        refs: AtomicI32,
        service: Cell<*const TextService>,
        doc_mgr: Cell<*mut ITfDocumentMgr>,
        shown: Cell<bool>,
        snapshot: RefCell<CandidateListSnapshot>,
    }

    static CANDIDATE_UI_ELEMENT_VTBL: ITfCandidateListUIElementVtbl =
        ITfCandidateListUIElementVtbl {
            base: ITfUIElementVtbl {
                base: IUnknownVtbl {
                    QueryInterface: ui_qi,
                    AddRef: ui_addref,
                    Release: ui_release,
                },
                GetDescription: ui_get_description,
                GetGUID: ui_get_guid,
                Show: ui_show,
                IsShown: ui_is_shown,
            },
            GetUpdatedFlags: ui_get_updated_flags,
            GetDocumentMgr: ui_get_document_mgr,
            GetCount: ui_get_count,
            GetSelection: ui_get_selection,
            GetString: ui_get_string,
            GetPageIndex: ui_get_page_index,
            SetPageIndex: ui_set_page_index,
            GetCurrentPage: ui_get_current_page,
        };

    impl CandidateUiElement {
        pub fn new_com(service: *const TextService) -> *mut Self {
            DLL_REFS.fetch_add(1, Ordering::SeqCst);
            Box::into_raw(Box::new(Self {
                vtbl: &CANDIDATE_UI_ELEMENT_VTBL,
                refs: AtomicI32::new(1),
                service: Cell::new(service),
                doc_mgr: Cell::new(ptr::null_mut()),
                shown: Cell::new(true),
                snapshot: RefCell::new(CandidateListSnapshot::new()),
            }))
        }

        pub fn detach_service(&self) {
            self.service.set(ptr::null());
        }

        unsafe fn from_ptr<'a>(this: *mut c_void) -> &'a Self {
            &*(this as *const Self)
        }

        pub fn add_ref(&self) -> ULONG {
            (self.refs.fetch_add(1, Ordering::SeqCst) + 1) as ULONG
        }

        pub unsafe fn release(&self) -> ULONG {
            let prev = self.refs.fetch_sub(1, Ordering::SeqCst);
            let n = prev - 1;
            if n == 0 {
                let ptr = self as *const Self as *mut Self;
                let boxed = Box::from_raw(ptr);
                com_release(boxed.doc_mgr.replace(ptr::null_mut()));
                drop(boxed);
                DLL_REFS.fetch_sub(1, Ordering::SeqCst);
            }
            n as ULONG
        }

        pub unsafe fn update(&self, items: Vec<String>, cursor: i32, doc_mgr: *mut ITfDocumentMgr) {
            if !doc_mgr.is_null() {
                IUnknown::add_ref(doc_mgr as *mut c_void);
            }
            let old = self.doc_mgr.replace(doc_mgr);
            com_release(old);
            self.snapshot.borrow_mut().update(items, cursor);
        }

        pub fn set_shown(&self, shown: bool) {
            self.shown.set(shown);
        }

        pub fn is_shown(&self) -> bool {
            self.shown.get()
        }

        pub unsafe fn clear(&self) {
            let old = self.doc_mgr.replace(ptr::null_mut());
            com_release(old);
            self.shown.set(false);
            self.snapshot.borrow_mut().clear();
        }
    }

    unsafe extern "system" fn ui_qi(
        this: *mut c_void,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        *out = ptr::null_mut();
        if riid.is_null() {
            return E_INVALIDARG;
        }
        let id = *riid;
        if id == IID_IUNKNOWN || id == IID_ITF_UI_ELEMENT || id == IID_ITF_CANDIDATE_LIST_UI_ELEMENT
        {
            *out = this;
            CandidateUiElement::from_ptr(this).add_ref();
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn ui_addref(this: *mut c_void) -> ULONG {
        CandidateUiElement::from_ptr(this).add_ref()
    }

    unsafe extern "system" fn ui_release(this: *mut c_void) -> ULONG {
        CandidateUiElement::from_ptr(this).release()
    }

    unsafe extern "system" fn ui_get_description(this: *mut c_void, out: *mut BSTR) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let desc = CandidateUiElement::from_ptr(this)
            .snapshot
            .borrow()
            .description();
        let w = to_wide_str(desc);
        let bstr = SysAllocString(w.as_ptr());
        *out = bstr;
        if bstr.is_null() {
            E_OUTOFMEMORY
        } else {
            S_OK
        }
    }

    unsafe extern "system" fn ui_get_guid(_this: *mut c_void, out: *mut Guid) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        *out = K_CANDIDATE_UI_ELEMENT_GUID;
        S_OK
    }

    unsafe extern "system" fn ui_show(this: *mut c_void, show: BOOL) -> HRESULT {
        let elem = CandidateUiElement::from_ptr(this);
        let visible = show != 0;
        elem.shown.set(visible);
        let svc = elem.service.get();
        if !svc.is_null() {
            (*svc).on_ui_element_show_changed(visible);
        }
        S_OK
    }

    unsafe extern "system" fn ui_is_shown(this: *mut c_void, out: *mut BOOL) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        *out = if CandidateUiElement::from_ptr(this).shown.get() {
            1
        } else {
            0
        };
        S_OK
    }

    unsafe extern "system" fn ui_get_updated_flags(this: *mut c_void, out: *mut DWORD) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        *out = CandidateUiElement::from_ptr(this)
            .snapshot
            .borrow()
            .updated_flags();
        S_OK
    }

    unsafe extern "system" fn ui_get_document_mgr(
        this: *mut c_void,
        out: *mut *mut ITfDocumentMgr,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let dm = CandidateUiElement::from_ptr(this).doc_mgr.get();
        if !dm.is_null() {
            IUnknown::add_ref(dm as *mut c_void);
        }
        *out = dm;
        S_OK
    }

    unsafe extern "system" fn ui_get_count(this: *mut c_void, out: *mut UINT) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        *out = CandidateUiElement::from_ptr(this).snapshot.borrow().count();
        S_OK
    }

    unsafe extern "system" fn ui_get_selection(this: *mut c_void, out: *mut UINT) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        *out = CandidateUiElement::from_ptr(this)
            .snapshot
            .borrow()
            .selection();
        S_OK
    }

    unsafe extern "system" fn ui_get_string(
        this: *mut c_void,
        index: UINT,
        out: *mut BSTR,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        *out = ptr::null_mut();
        let snap = CandidateUiElement::from_ptr(this).snapshot.borrow();
        let Some(text) = snap.get_string(index) else {
            return E_INVALIDARG;
        };
        let w = to_wide_str(text);
        let bstr = SysAllocString(w.as_ptr());
        if bstr.is_null() {
            return E_OUTOFMEMORY;
        }
        *out = bstr;
        S_OK
    }

    unsafe extern "system" fn ui_get_page_index(
        this: *mut c_void,
        indices: *mut UINT,
        size: UINT,
        page_cnt: *mut UINT,
    ) -> HRESULT {
        if page_cnt.is_null() {
            return E_POINTER;
        }
        let snap = CandidateUiElement::from_ptr(this).snapshot.borrow();
        if indices.is_null() {
            *page_cnt = snap.page_count();
            return S_OK;
        }
        let slice = std::slice::from_raw_parts_mut(indices, size as usize);
        match snap.get_page_indices(slice) {
            Ok(n) => {
                *page_cnt = n;
                S_OK
            }
            Err(n) => {
                *page_cnt = n;
                E_INVALIDARG
            }
        }
    }

    unsafe extern "system" fn ui_set_page_index(
        this: *mut c_void,
        indices: *mut UINT,
        page_cnt: UINT,
    ) -> HRESULT {
        let mut snap = CandidateUiElement::from_ptr(this).snapshot.borrow_mut();
        if page_cnt == 0 {
            return if snap.set_page_indices(&[]) {
                S_OK
            } else {
                E_INVALIDARG
            };
        }
        if indices.is_null() {
            return E_INVALIDARG;
        }
        let slice = std::slice::from_raw_parts(indices, page_cnt as usize);
        if snap.set_page_indices(slice) {
            S_OK
        } else {
            E_INVALIDARG
        }
    }

    unsafe extern "system" fn ui_get_current_page(this: *mut c_void, out: *mut UINT) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        *out = CandidateUiElement::from_ptr(this)
            .snapshot
            .borrow()
            .current_page();
        S_OK
    }
}
