//! Standalone zero-overhead English passthrough text service (`sebtype-en.dll`).

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};

use crate::com::*;
use crate::guids::*;
use crate::reg_util::*;
use crate::resource::IDI_EN;
use crate::tray_util::{
    build_english_tray_menu,
    win::{can_launch_configurator, launch_configurator, populate_tf_menu, show_tray_popup_menu},
    TrayMenuEntry, MENU_ID_OPEN_CONFIGURATOR, MENU_ID_SWITCH_CHINESE, MENU_ID_SWITCH_JAPANESE,
    MENU_ID_SWITCH_WUBI,
};
use crate::win32::*;

static EN_DLL_INSTANCE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static EN_DLL_REFS: AtomicI32 = AtomicI32::new(0);

const K_SINK_COOKIE: DWORD = 1;

fn en_instance() -> HINSTANCE {
    EN_DLL_INSTANCE.load(Ordering::Relaxed)
}

fn query_enabled_sebtype_profiles() -> (bool, bool, bool) {
    let mut has_zh = false;
    let mut has_wb = false;
    let mut has_ja = false;
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: Standard in-process COM instantiation of `ITfInputProcessorProfileMgr`.
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_TF_INPUT_PROCESSOR_PROFILES,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_INPUT_PROCESSOR_PROFILE_MGR,
            &mut raw,
        )
    };
    if failed(hr) || raw.is_null() {
        return (false, false, false);
    }
    let mgr = raw as *mut ITfInputProcessorProfileMgr;
    let mut en: *mut IEnumTfInputProcessorProfiles = ptr::null_mut();
    // SAFETY: `mgr` is a valid `ITfInputProcessorProfileMgr` pointer and `en` receives the enumerator.
    let enum_hr = unsafe { ITfInputProcessorProfileMgr::enum_profiles(mgr, 0, &mut en) };
    if succeeded(enum_hr) && !en.is_null() {
        let mut p = TfInputProcessorProfile::default();
        let mut fetched: ULONG = 0;
        loop {
            // SAFETY: `en` is a valid `IEnumTfInputProcessorProfiles` pointer and `p`/`fetched` are stack-owned.
            let next_hr =
                unsafe { IEnumTfInputProcessorProfiles::next(en, 1, &mut p, &mut fetched) };
            if next_hr != S_OK || fetched != 1 {
                break;
            }
            if p.dw_profile_type == TF_PROFILETYPE_INPUTPROCESSOR
                && p.clsid == K_CLSID
                && (p.dw_flags & TF_IPP_FLAG_ENABLED) != 0
            {
                if p.langid == K_LANG_ZH && p.guid_profile == K_PROFILE_ZH {
                    has_zh = true;
                }
                if p.langid == K_LANG_ZH && p.guid_profile == K_PROFILE_WB {
                    has_wb = true;
                }
                if p.langid == K_LANG_JA && p.guid_profile == K_PROFILE_JA {
                    has_ja = true;
                }
            }
        }
        // SAFETY: Releases the COM enumerator obtained from `enum_profiles`.
        unsafe { com_release(en) };
    }
    // SAFETY: Releases the COM profile manager obtained from `CoCreateInstance`.
    unsafe { com_release(mgr) };
    (has_zh, has_wb, has_ja)
}

/// Switches the active thread's input language and activates the target SebType profile. Uses
/// `ITfInputProcessorProfiles::ChangeCurrentLanguage` + `ActivateLanguageProfile` first so
/// cross-language switches from English (0x0409) to Chinese (0x0804) / Japanese (0x0411) take
/// effect immediately, with a `TF_IPPMF_FORPROCESS` fallback if needed (#872).
fn activate_sebtype_profile(langid: LANGID, profile: &Guid) -> bool {
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: Standard in-process COM instantiation of `ITfInputProcessorProfiles`.
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_TF_INPUT_PROCESSOR_PROFILES,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_INPUT_PROCESSOR_PROFILES,
            &mut raw,
        )
    };
    if failed(hr) || raw.is_null() {
        return false;
    }
    let profiles = raw as *mut ITfInputProcessorProfiles;
    // SAFETY: `profiles` is a valid `ITfInputProcessorProfiles` pointer.
    let mut hr = unsafe { ITfInputProcessorProfiles::change_current_language(profiles, langid) };
    if succeeded(hr) {
        // SAFETY: `profiles` is valid and `profile`/`K_CLSID` are valid `Guid` references.
        hr = unsafe {
            ITfInputProcessorProfiles::activate_language_profile(
                profiles, &K_CLSID, langid, profile,
            )
        };
    }
    if failed(hr) {
        let mut mgr_raw: *mut c_void = ptr::null_mut();
        // SAFETY: Queries `ITfInputProcessorProfileMgr` on the valid `profiles` COM object.
        let qi_hr = unsafe {
            IUnknown::query_interface(
                profiles as *mut c_void,
                &IID_ITF_INPUT_PROCESSOR_PROFILE_MGR,
                &mut mgr_raw,
            )
        };
        if succeeded(qi_hr) && !mgr_raw.is_null() {
            let mgr = mgr_raw as *mut ITfInputProcessorProfileMgr;
            // SAFETY: `mgr` is a valid `ITfInputProcessorProfileMgr` pointer released immediately after.
            hr = unsafe {
                ITfInputProcessorProfileMgr::activate_profile(
                    mgr,
                    TF_PROFILETYPE_INPUTPROCESSOR,
                    langid,
                    &K_CLSID,
                    profile,
                    ptr::null_mut(),
                    TF_IPPMF_FORPROCESS,
                )
            };
            // SAFETY: Releases the COM interface returned by `query_interface`.
            unsafe { com_release(mgr) };
        }
    }
    // SAFETY: Releases the COM interface returned by `CoCreateInstance`.
    unsafe { com_release(profiles) };
    succeeded(hr)
}

// --- EnglishLangBarButton (ITfLangBarItemButton + ITfSource) ---

#[repr(C)]
struct EnglishLangBarButton {
    vtbl_button: *const ITfLangBarItemButtonVtbl,
    vtbl_source: *const ITfSourceVtbl,
    refs: AtomicI32,
    sink: Cell<*mut ITfLangBarItemSink>,
}

const _: () = assert!(
    std::mem::offset_of!(EnglishLangBarButton, vtbl_source) == std::mem::size_of::<usize>()
);

impl EnglishLangBarButton {
    fn new_com() -> *mut Self {
        EN_DLL_REFS.fetch_add(1, Ordering::SeqCst);
        Box::into_raw(Box::new(Self {
            vtbl_button: &EN_BTN_VTBL,
            vtbl_source: &EN_BTN_SOURCE_VTBL,
            refs: AtomicI32::new(1),
            sink: Cell::new(ptr::null_mut()),
        }))
    }

    unsafe fn from_button<'a>(this: *mut c_void) -> &'a Self {
        &*(this as *const Self)
    }

    unsafe fn from_source<'a>(this: *mut c_void) -> &'a Self {
        &*((this as *const u8).sub(std::mem::size_of::<usize>()) as *const Self)
    }

    fn add_ref(&self) -> ULONG {
        (self.refs.fetch_add(1, Ordering::SeqCst) + 1) as ULONG
    }

    unsafe fn release(&self) -> ULONG {
        let prev = self.refs.fetch_sub(1, Ordering::SeqCst);
        let n = prev - 1;
        if n == 0 {
            let ptr = self as *const Self as *mut Self;
            let boxed = Box::from_raw(ptr);
            com_release(boxed.sink.replace(ptr::null_mut()));
            drop(boxed);
            EN_DLL_REFS.fetch_sub(1, Ordering::SeqCst);
        }
        n as ULONG
    }

    unsafe fn query_interface(&self, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return E_INVALIDARG;
        }
        let id = *riid;
        if id == IID_IUNKNOWN || id == IID_ITF_LANG_BAR_ITEM || id == IID_ITF_LANG_BAR_ITEM_BUTTON {
            *out = &self.vtbl_button as *const _ as *mut c_void;
        } else if id == IID_ITF_SOURCE {
            *out = &self.vtbl_source as *const _ as *mut c_void;
        } else {
            *out = ptr::null_mut();
            return E_NOINTERFACE;
        }
        self.add_ref();
        S_OK
    }

    fn menu_entries() -> Vec<TrayMenuEntry> {
        let (has_zh, has_wb, has_ja) = query_enabled_sebtype_profiles();
        build_english_tray_menu(has_zh, has_wb, has_ja, can_launch_configurator())
    }

    fn handle_command(id: UINT) {
        if id == MENU_ID_SWITCH_CHINESE {
            activate_sebtype_profile(K_LANG_ZH, &K_PROFILE_ZH);
        } else if id == MENU_ID_SWITCH_WUBI {
            activate_sebtype_profile(K_LANG_ZH, &K_PROFILE_WB);
        } else if id == MENU_ID_SWITCH_JAPANESE {
            activate_sebtype_profile(K_LANG_JA, &K_PROFILE_JA);
        } else if id == MENU_ID_OPEN_CONFIGURATOR {
            launch_configurator(en_instance());
        }
    }
}

unsafe extern "system" fn en_btn_qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    EnglishLangBarButton::from_button(this).query_interface(riid, out)
}
unsafe extern "system" fn en_btn_addref(this: *mut c_void) -> ULONG {
    EnglishLangBarButton::from_button(this).add_ref()
}
unsafe extern "system" fn en_btn_release(this: *mut c_void) -> ULONG {
    EnglishLangBarButton::from_button(this).release()
}
unsafe extern "system" fn en_btn_get_info(
    _this: *mut c_void,
    info: *mut TfLangBarItemInfo,
) -> HRESULT {
    if info.is_null() {
        return E_INVALIDARG;
    }
    (*info).clsid_service = K_CLSID_EN;
    (*info).guid_item = K_LBI_INPUT_MODE;
    (*info).dw_style = TF_LBI_STYLE_BTN_BUTTON | TF_LBI_STYLE_BTN_MENU | TF_LBI_STYLE_SHOWNINTRAY;
    (*info).ul_sort = 0;
    copy_wide_trunc(&mut (*info).sz_description, "English");
    S_OK
}
unsafe extern "system" fn en_btn_get_status(_this: *mut c_void, status: *mut DWORD) -> HRESULT {
    if status.is_null() {
        return E_INVALIDARG;
    }
    *status = 0;
    S_OK
}
unsafe extern "system" fn en_btn_show(_this: *mut c_void, _show: BOOL) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "system" fn en_btn_get_tooltip(_this: *mut c_void, out: *mut BSTR) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let w = to_wide_str("English");
    *out = SysAllocString(w.as_ptr());
    if (*out).is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}
unsafe extern "system" fn en_btn_on_click(
    this: *mut c_void,
    click: i32,
    pt: Point,
    _area: *const Rect,
) -> HRESULT {
    if click == TF_LBI_CLK_LEFT || click == TF_LBI_CLK_RIGHT {
        let btn = EnglishLangBarButton::from_button(this);
        btn.add_ref();
        let entries = EnglishLangBarButton::menu_entries();
        let id = show_tray_popup_menu(en_instance(), pt, &entries, MENU_ID_OPEN_CONFIGURATOR);
        if id != 0 {
            EnglishLangBarButton::handle_command(id);
        }
        btn.release();
    }
    S_OK
}
unsafe extern "system" fn en_btn_init_menu(_this: *mut c_void, menu: *mut ITfMenu) -> HRESULT {
    if menu.is_null() {
        return E_INVALIDARG;
    }
    let entries = EnglishLangBarButton::menu_entries();
    populate_tf_menu(menu, &entries);
    S_OK
}
unsafe extern "system" fn en_btn_on_menu_select(_this: *mut c_void, id: UINT) -> HRESULT {
    EnglishLangBarButton::handle_command(id);
    S_OK
}
unsafe extern "system" fn en_btn_get_icon(_this: *mut c_void, out: *mut HICON) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let tray_cls = to_wide_str("Shell_TrayWnd");
    let taskbar = FindWindowW(tray_cls.as_ptr(), ptr::null());
    let dpi = if !taskbar.is_null() {
        GetDpiForWindow(taskbar)
    } else {
        GetDpiForSystem()
    };
    let size = GetSystemMetricsForDpi(SM_CXSMICON, dpi);
    if !old.is_null() {
        SetThreadDpiAwarenessContext(old);
    }
    *out = LoadImageW(
        en_instance(),
        make_int_resource(IDI_EN),
        IMAGE_ICON,
        size,
        size,
        LR_DEFAULTCOLOR,
    );
    if (*out).is_null() {
        E_FAIL
    } else {
        S_OK
    }
}

unsafe extern "system" fn en_src_qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    EnglishLangBarButton::from_source(this).query_interface(riid, out)
}
unsafe extern "system" fn en_src_addref(this: *mut c_void) -> ULONG {
    EnglishLangBarButton::from_source(this).add_ref()
}
unsafe extern "system" fn en_src_release(this: *mut c_void) -> ULONG {
    EnglishLangBarButton::from_source(this).release()
}
unsafe extern "system" fn en_src_advise(
    this: *mut c_void,
    riid: *const Guid,
    sink: *mut c_void,
    cookie: *mut DWORD,
) -> HRESULT {
    if sink.is_null() || cookie.is_null() {
        return E_INVALIDARG;
    }
    if *riid != IID_ITF_LANG_BAR_ITEM_SINK {
        return CONNECT_E_CANNOTCONNECT;
    }
    let btn = EnglishLangBarButton::from_source(this);
    if !btn.sink.get().is_null() {
        return CONNECT_E_ADVISELIMIT;
    }
    let mut out_sink: *mut c_void = ptr::null_mut();
    if failed(IUnknown::query_interface(
        sink,
        &IID_ITF_LANG_BAR_ITEM_SINK,
        &mut out_sink,
    )) {
        return E_NOINTERFACE;
    }
    btn.sink.set(out_sink as *mut ITfLangBarItemSink);
    *cookie = K_SINK_COOKIE;
    S_OK
}
unsafe extern "system" fn en_src_unadvise(this: *mut c_void, cookie: DWORD) -> HRESULT {
    let btn = EnglishLangBarButton::from_source(this);
    let cur = btn.sink.get();
    if cookie != K_SINK_COOKIE || cur.is_null() {
        return CONNECT_E_NOCONNECTION;
    }
    btn.sink.set(ptr::null_mut());
    com_release(cur);
    S_OK
}

static EN_BTN_VTBL: ITfLangBarItemButtonVtbl = ITfLangBarItemButtonVtbl {
    base: ITfLangBarItemVtbl {
        base: IUnknownVtbl {
            QueryInterface: en_btn_qi,
            AddRef: en_btn_addref,
            Release: en_btn_release,
        },
        GetInfo: en_btn_get_info,
        GetStatus: en_btn_get_status,
        Show: en_btn_show,
        GetTooltipString: en_btn_get_tooltip,
    },
    OnClick: en_btn_on_click,
    InitMenu: en_btn_init_menu,
    OnMenuSelect: en_btn_on_menu_select,
    GetIcon: en_btn_get_icon,
    GetText: en_btn_get_tooltip,
};

static EN_BTN_SOURCE_VTBL: ITfSourceVtbl = ITfSourceVtbl {
    base: IUnknownVtbl {
        QueryInterface: en_src_qi,
        AddRef: en_src_addref,
        Release: en_src_release,
    },
    AdviseSink: en_src_advise,
    UnadviseSink: en_src_unadvise,
};

// --- EnglishService (ITfTextInputProcessorEx) ---

#[repr(C)]
struct EnglishService {
    vtbl: *const ITfTextInputProcessorExVtbl,
    refs: AtomicI32,
    thread_mgr: Cell<*mut ITfThreadMgr>,
    button: Cell<*mut EnglishLangBarButton>,
}

impl EnglishService {
    fn new_com() -> *mut Self {
        EN_DLL_REFS.fetch_add(1, Ordering::SeqCst);
        Box::into_raw(Box::new(Self {
            vtbl: &EN_SVC_VTBL,
            refs: AtomicI32::new(1),
            thread_mgr: Cell::new(ptr::null_mut()),
            button: Cell::new(ptr::null_mut()),
        }))
    }

    unsafe fn from_ptr<'a>(this: *mut c_void) -> &'a Self {
        &*(this as *const Self)
    }

    fn add_ref(&self) -> ULONG {
        (self.refs.fetch_add(1, Ordering::SeqCst) + 1) as ULONG
    }

    unsafe fn release(&self) -> ULONG {
        let prev = self.refs.fetch_sub(1, Ordering::SeqCst);
        let n = prev - 1;
        if n == 0 {
            self.deactivate();
            let ptr = self as *const Self as *mut Self;
            drop(Box::from_raw(ptr));
            EN_DLL_REFS.fetch_sub(1, Ordering::SeqCst);
        }
        n as ULONG
    }

    unsafe fn activate_ex(&self, thread_mgr: *mut ITfThreadMgr) -> HRESULT {
        if thread_mgr.is_null() {
            return E_INVALIDARG;
        }
        if !self.thread_mgr.get().is_null() || !self.button.get().is_null() {
            self.deactivate();
        }
        self.thread_mgr.set(thread_mgr);
        IUnknown::add_ref(thread_mgr as *mut c_void);
        let mut items_raw: *mut c_void = ptr::null_mut();
        if succeeded(IUnknown::query_interface(
            thread_mgr as *mut c_void,
            &IID_ITF_LANG_BAR_ITEM_MGR,
            &mut items_raw,
        )) && !items_raw.is_null()
        {
            let items = items_raw as *mut ITfLangBarItemMgr;
            let btn = EnglishLangBarButton::new_com();
            if succeeded(ITfLangBarItemMgr::add_item(items, btn as *mut c_void)) {
                self.button.set(btn);
            } else {
                (*btn).release();
            }
            com_release(items);
        }
        S_OK
    }

    unsafe fn deactivate(&self) -> HRESULT {
        let btn = self.button.replace(ptr::null_mut());
        let tm = self.thread_mgr.get();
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
            (*btn).release();
        }
        let tm = self.thread_mgr.replace(ptr::null_mut());
        com_release(tm);
        S_OK
    }
}

unsafe extern "system" fn en_svc_qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let id = *riid;
    if id == IID_IUNKNOWN
        || id == IID_ITF_TEXT_INPUT_PROCESSOR
        || id == IID_ITF_TEXT_INPUT_PROCESSOR_EX
    {
        *out = this;
        EnglishService::from_ptr(this).add_ref();
        S_OK
    } else {
        *out = ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn en_svc_addref(this: *mut c_void) -> ULONG {
    EnglishService::from_ptr(this).add_ref()
}
unsafe extern "system" fn en_svc_release(this: *mut c_void) -> ULONG {
    EnglishService::from_ptr(this).release()
}
unsafe extern "system" fn en_svc_activate(
    this: *mut c_void,
    thread_mgr: *mut ITfThreadMgr,
    _client_id: DWORD,
) -> HRESULT {
    EnglishService::from_ptr(this).activate_ex(thread_mgr)
}
unsafe extern "system" fn en_svc_deactivate(this: *mut c_void) -> HRESULT {
    EnglishService::from_ptr(this).deactivate()
}
unsafe extern "system" fn en_svc_activate_ex(
    this: *mut c_void,
    thread_mgr: *mut ITfThreadMgr,
    _client_id: DWORD,
    _flags: DWORD,
) -> HRESULT {
    EnglishService::from_ptr(this).activate_ex(thread_mgr)
}

static EN_SVC_VTBL: ITfTextInputProcessorExVtbl = ITfTextInputProcessorExVtbl {
    base: ITfTextInputProcessorVtbl {
        base: IUnknownVtbl {
            QueryInterface: en_svc_qi,
            AddRef: en_svc_addref,
            Release: en_svc_release,
        },
        Activate: en_svc_activate,
        Deactivate: en_svc_deactivate,
    },
    ActivateEx: en_svc_activate_ex,
};

// --- EnglishFactory (static IClassFactory) ---

#[repr(C)]
struct EnglishFactory {
    vtbl: *const IClassFactoryVtbl,
    refs: AtomicI32,
}

// SAFETY: `EnglishFactory` only stores an immutable static vtable pointer and an atomic refcount.
unsafe impl Sync for EnglishFactory {}

static EN_FACTORY_VTBL: IClassFactoryVtbl = IClassFactoryVtbl {
    base: IUnknownVtbl {
        QueryInterface: en_fac_qi,
        AddRef: en_fac_addref,
        Release: en_fac_release,
    },
    CreateInstance: en_fac_create,
    LockServer: en_fac_lock,
};

static EN_FACTORY: EnglishFactory = EnglishFactory {
    vtbl: &EN_FACTORY_VTBL,
    refs: AtomicI32::new(0),
};

unsafe extern "system" fn en_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let id = *riid;
    if id == IID_IUNKNOWN || id == IID_ICLASS_FACTORY {
        *out = this;
        en_fac_addref(this);
        S_OK
    } else {
        *out = ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn en_fac_addref(_this: *mut c_void) -> ULONG {
    EN_DLL_REFS.fetch_add(1, Ordering::SeqCst);
    (EN_FACTORY.refs.fetch_add(1, Ordering::SeqCst) + 1) as ULONG
}
unsafe extern "system" fn en_fac_release(_this: *mut c_void) -> ULONG {
    EN_DLL_REFS.fetch_sub(1, Ordering::SeqCst);
    (EN_FACTORY.refs.fetch_sub(1, Ordering::SeqCst) - 1) as ULONG
}
unsafe extern "system" fn en_fac_create(
    _this: *mut c_void,
    outer: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = ptr::null_mut();
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let svc = EnglishService::new_com();
    let hr = en_svc_qi(svc as *mut c_void, riid, out);
    (*svc).release();
    hr
}
unsafe extern "system" fn en_fac_lock(_this: *mut c_void, lock: BOOL) -> HRESULT {
    if lock != 0 {
        EN_DLL_REFS.fetch_add(1, Ordering::SeqCst);
    } else {
        EN_DLL_REFS.fetch_sub(1, Ordering::SeqCst);
    }
    S_OK
}

// --- Registration & DLL Entrypoints ---

const K_ENGLISH_CATEGORIES: &[&Guid] = &[
    &GUID_TFCAT_TIP_KEYBOARD,
    &GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    &GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
    &GUID_TFCAT_TIPCAP_COMLESS,
];

fn register_server() -> HRESULT {
    let mut buf = [0u16; MAX_PATH];
    // SAFETY: `buf` is a writable UTF-16 buffer of length `MAX_PATH` and `en_instance()`
    // is the module handle captured in `DllMain`.
    let len = unsafe { GetModuleFileNameW(en_instance(), buf.as_mut_ptr(), MAX_PATH as DWORD) };
    if len == 0 || len as usize >= MAX_PATH {
        return E_FAIL;
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    let mut hr = register_clsid(&K_CLSID_EN, &path);
    if failed(hr) {
        return hr;
    }

    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: Standard in-process COM instantiation of `ITfInputProcessorProfileMgr`.
    hr = unsafe {
        CoCreateInstance(
            &CLSID_TF_INPUT_PROCESSOR_PROFILES,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_INPUT_PROCESSOR_PROFILE_MGR,
            &mut raw,
        )
    };
    if failed(hr) || raw.is_null() {
        return hr;
    }
    let profiles = raw as *mut ITfInputProcessorProfileMgr;
    let name_w = to_wide_str("English");
    let empty_w = [0u16; 1];
    // SAFETY: `profiles` is a valid COM interface pointer and `name_w`/`empty_w` are NUL-terminated UTF-16.
    hr = unsafe {
        ITfInputProcessorProfileMgr::register_profile(
            profiles,
            &K_CLSID_EN,
            K_LANG_EN,
            &K_PROFILE_EN,
            name_w.as_ptr(),
            (name_w.len() - 1) as ULONG,
            empty_w.as_ptr(),
            0,
            0,
            ptr::null_mut(),
            0,
            1,
            0,
        )
    };
    // SAFETY: Releases the COM interface returned by `CoCreateInstance`.
    unsafe { com_release(profiles) };
    if failed(hr) {
        return hr;
    }
    clear_profile_icon(&K_CLSID_EN, K_LANG_EN, &K_PROFILE_EN);
    register_categories(&K_CLSID_EN, K_ENGLISH_CATEGORIES)
}

fn unregister_server() -> HRESULT {
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: Standard in-process COM instantiation of `ITfInputProcessorProfileMgr`.
    let created = unsafe {
        CoCreateInstance(
            &CLSID_TF_INPUT_PROCESSOR_PROFILES,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_INPUT_PROCESSOR_PROFILE_MGR,
            &mut raw,
        )
    };
    if succeeded(created) && !raw.is_null() {
        let profiles = raw as *mut ITfInputProcessorProfileMgr;
        // SAFETY: `profiles` is a valid `ITfInputProcessorProfileMgr` pointer released once below.
        unsafe {
            ITfInputProcessorProfileMgr::unregister_profile(
                profiles,
                &K_CLSID_EN,
                K_LANG_EN,
                &K_PROFILE_EN,
                0,
            );
            com_release(profiles);
        }
    }
    unregister_categories(&K_CLSID_EN, K_ENGLISH_CATEGORIES);
    let mut tip_raw: *mut c_void = ptr::null_mut();
    // SAFETY: Standard in-process COM instantiation of `ITfInputProcessorProfiles`.
    let created_tip = unsafe {
        CoCreateInstance(
            &CLSID_TF_INPUT_PROCESSOR_PROFILES,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_INPUT_PROCESSOR_PROFILES,
            &mut tip_raw,
        )
    };
    if succeeded(created_tip) && !tip_raw.is_null() {
        let tip = tip_raw as *mut ITfInputProcessorProfiles;
        // SAFETY: `tip` is a valid `ITfInputProcessorProfiles` pointer released once below.
        unsafe {
            ITfInputProcessorProfiles::unregister(tip, &K_CLSID_EN);
            com_release(tip);
        }
    }
    if let Some(key) = clsid_key(&K_CLSID_EN) {
        let key_w = to_wide_str(&key);
        // SAFETY: `key_w` is a NUL-terminated UTF-16 subkey path under `HKEY_CLASSES_ROOT`.
        unsafe {
            RegDeleteTreeW(HKEY_CLASSES_ROOT, key_w.as_ptr());
        }
    }
    S_OK
}

/// `DllMain` entrypoint implementation for `sebtype-en.dll`.
///
/// # Safety
/// Must be called by the Windows loader (or a test harness honoring `DllMain` contracts) with a
/// valid `HINSTANCE` for this DLL.
pub unsafe fn en_dll_main(instance: HINSTANCE, reason: DWORD) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        EN_DLL_INSTANCE.store(instance, Ordering::Relaxed);
        DisableThreadLibraryCalls(instance);
    }
    1
}

/// `DllGetClassObject` COM factory entrypoint for `sebtype-en.dll`.
///
/// # Safety
/// `clsid` and `riid`, when non-null, must point to valid [`Guid`] values, and `out`, when
/// non-null, must be a valid writable pointer to receive the COM interface pointer.
pub unsafe fn en_dll_get_class_object(
    clsid: *const Guid,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !clsid.is_null() && *clsid == K_CLSID_EN {
        return en_fac_qi(&EN_FACTORY as *const _ as *mut c_void, riid, out);
    }
    if !out.is_null() {
        *out = ptr::null_mut();
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub fn en_dll_can_unload_now() -> HRESULT {
    if EN_DLL_REFS.load(Ordering::SeqCst) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub fn en_dll_register_server() -> HRESULT {
    let hr = register_server();
    if failed(hr) {
        unregister_server();
    }
    hr
}

pub fn en_dll_unregister_server() -> HRESULT {
    unregister_server()
}
