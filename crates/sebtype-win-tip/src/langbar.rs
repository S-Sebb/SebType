//! Taskbar input-indicator button (`ITfLangBarItemButton` + `ITfSource`) for `sebtype.dll`.
//!
//! Displays the active mode icon, toggles English/Latin mode on left click, and opens
//! the language switch + SebType Configurator menu on right click or language-bar click.

use std::cell::Cell;
use std::ffi::c_void;
use std::ops::Deref;
use std::ptr;
use std::sync::atomic::{AtomicI32, Ordering};

use sebtype_core::Lang;

use crate::com::*;
use crate::dll::{dll_instance, DLL_REFS};
use crate::guids::*;
use crate::resource::*;
use crate::textservice::TextService;
use crate::tray_util::{
    build_lang_bar_menu, mode_label, resolve_chinese_icon,
    win::{
        can_launch_configurator, current_tray_locale, launch_configurator, populate_tf_menu,
        query_enabled_sebtype_profiles, show_tray_popup_menu,
    },
    MENU_ID_OPEN_CONFIGURATOR, MENU_ID_SWITCH_BASE,
};
use crate::win32::*;

const K_COOKIE: DWORD = 1;

fn icon_id(name: &str, lang: Lang, both_chinese: bool) -> u16 {
    match name {
        "zh-a" => IDI_ZH_A,
        "zh-caps" => IDI_ZH_CAPS,
        "py" => IDI_PY,
        "py-wait" => IDI_PY_WAIT,
        "py-off" => IDI_PY_OFF,
        "wb-a" => IDI_WB_A,
        "wb-caps" => IDI_WB_CAPS,
        "hira" => IDI_HIRA,
        "kata" => IDI_KATA,
        "ja-a" => IDI_JA_A,
        "ja-caps" => IDI_JA_CAPS,
        "zh-wait" => IDI_ZH_WAIT,
        "zh-off" => IDI_ZH_OFF,
        "wb-wait" => IDI_WB_WAIT,
        "wb-off" => IDI_WB_OFF,
        "hira-wait" => IDI_HIRA_WAIT,
        "hira-off" => IDI_HIRA_OFF,
        "wb" => IDI_WB,
        "zh" => IDI_ZH,
        _ => match lang {
            Lang::Japanese => IDI_HIRA,
            Lang::Wubi => {
                if both_chinese {
                    IDI_WB
                } else {
                    IDI_ZH
                }
            }
            Lang::Chinese => {
                if both_chinese {
                    IDI_PY
                } else {
                    IDI_ZH
                }
            }
            Lang::English => IDI_ZH,
        },
    }
}

struct ServiceRef(*const TextService);

impl Deref for ServiceRef {
    type Target = TextService;

    fn deref(&self) -> &Self::Target {
        // SAFETY: `ServiceRef` holds an active COM reference to `self.0` acquired via `add_ref`.
        unsafe { &*self.0 }
    }
}

impl Drop for ServiceRef {
    fn drop(&mut self) {
        // SAFETY: Releases the COM reference taken when this `ServiceRef` was constructed.
        unsafe { (*self.0).release() };
    }
}

#[repr(C)]
pub struct LangBarButton {
    vtbl_button: *const ITfLangBarItemButtonVtbl,
    vtbl_source: *const ITfSourceVtbl,
    refs: AtomicI32,
    service: Cell<*const TextService>,
    sink: Cell<*mut ITfLangBarItemSink>,
}

const _: () =
    assert!(std::mem::offset_of!(LangBarButton, vtbl_source) == std::mem::size_of::<usize>());

impl LangBarButton {
    pub fn new_com(service: *const TextService) -> *mut Self {
        DLL_REFS.fetch_add(1, Ordering::SeqCst);
        Box::into_raw(Box::new(Self {
            vtbl_button: &LANGBAR_BTN_VTBL,
            vtbl_source: &LANGBAR_SRC_VTBL,
            refs: AtomicI32::new(1),
            service: Cell::new(service),
            sink: Cell::new(ptr::null_mut()),
        }))
    }

    pub fn detach(&self) {
        self.service.set(ptr::null());
    }

    unsafe fn from_button<'a>(this: *mut c_void) -> &'a Self {
        &*(this as *const Self)
    }

    unsafe fn from_source<'a>(this: *mut c_void) -> &'a Self {
        &*((this as *const u8).sub(std::mem::size_of::<usize>()) as *const Self)
    }

    pub fn add_ref(&self) -> ULONG {
        (self.refs.fetch_add(1, Ordering::SeqCst) + 1) as ULONG
    }

    pub unsafe fn release(&self) -> ULONG {
        let prev = self.refs.fetch_sub(1, Ordering::SeqCst);
        let n = prev - 1;
        if n == 0 {
            let boxed = Box::from_raw(self as *const Self as *mut Self);
            com_release(boxed.sink.replace(ptr::null_mut()));
            drop(boxed);
            DLL_REFS.fetch_sub(1, Ordering::SeqCst);
        }
        n as ULONG
    }

    /// Acquires a temporary COM ref to the owning `TextService`, if still attached.
    unsafe fn acquire_service(&self) -> Option<ServiceRef> {
        let svc = self.service.get();
        if svc.is_null() {
            None
        } else {
            (*svc).add_ref();
            Some(ServiceRef(svc))
        }
    }

    unsafe fn effective_lang(svc: &TextService) -> Lang {
        let r_lang = svc.reply_lang();
        if r_lang == Lang::English {
            svc.lang()
        } else {
            r_lang
        }
    }

    unsafe fn state_snapshot(&self) -> (Lang, String) {
        if let Some(svc) = self.acquire_service() {
            (Self::effective_lang(&svc), svc.reply_icon())
        } else {
            (Lang::Chinese, String::new())
        }
    }

    unsafe fn handle_command(id: UINT, svc: Option<&TextService>) {
        if id == MENU_ID_OPEN_CONFIGURATOR {
            launch_configurator(dll_instance());
        } else if id >= MENU_ID_SWITCH_BASE {
            if let Some(svc) = svc {
                svc.menu((id - MENU_ID_SWITCH_BASE) as i32);
            }
        }
    }

    unsafe fn popup(&self, pt: Point) {
        self.add_ref();
        if let Some(svc) = self.acquire_service() {
            if svc.is_activated() {
                svc.refresh_menu();
                let menu_items = svc.reply_menu();
                let entries = build_lang_bar_menu(
                    &menu_items,
                    can_launch_configurator(),
                    current_tray_locale(),
                );
                let id =
                    show_tray_popup_menu(dll_instance(), pt, &entries, MENU_ID_OPEN_CONFIGURATOR);
                if id != 0 && (id == MENU_ID_OPEN_CONFIGURATOR || svc.is_activated()) {
                    Self::handle_command(id, Some(&svc));
                }
            }
        }
        self.release();
    }

    pub unsafe fn update(&self) {
        let sink = self.sink.get();
        if !sink.is_null() {
            ITfLangBarItemSink::on_update(sink, TF_LBI_ICON | TF_LBI_TEXT | TF_LBI_TOOLTIP);
        }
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
}

unsafe extern "system" fn lb_qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    LangBarButton::from_button(this).query_interface(riid, out)
}
unsafe extern "system" fn lb_addref(this: *mut c_void) -> ULONG {
    LangBarButton::from_button(this).add_ref()
}
unsafe extern "system" fn lb_release(this: *mut c_void) -> ULONG {
    LangBarButton::from_button(this).release()
}
unsafe extern "system" fn lb_get_info(this: *mut c_void, info: *mut TfLangBarItemInfo) -> HRESULT {
    if info.is_null() {
        return E_INVALIDARG;
    }
    let btn = LangBarButton::from_button(this);
    let (lang, icon) = btn.state_snapshot();
    (*info).clsid_service = K_CLSID;
    (*info).guid_item = K_LBI_INPUT_MODE;
    (*info).dw_style = TF_LBI_STYLE_BTN_BUTTON | TF_LBI_STYLE_BTN_MENU | TF_LBI_STYLE_SHOWNINTRAY;
    (*info).ul_sort = 0;
    copy_wide_trunc(
        &mut (*info).sz_description,
        mode_label(lang, &icon, current_tray_locale()),
    );
    S_OK
}
unsafe extern "system" fn lb_get_status(_this: *mut c_void, status: *mut DWORD) -> HRESULT {
    if status.is_null() {
        return E_INVALIDARG;
    }
    *status = 0;
    S_OK
}
unsafe extern "system" fn lb_show(_this: *mut c_void, _show: BOOL) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "system" fn lb_get_tooltip(this: *mut c_void, out: *mut BSTR) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let btn = LangBarButton::from_button(this);
    let (lang, icon) = btn.state_snapshot();
    let w = to_wide_str(mode_label(lang, &icon, current_tray_locale()));
    *out = SysAllocString(w.as_ptr());
    if (*out).is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}
unsafe extern "system" fn lb_on_click(
    this: *mut c_void,
    click: i32,
    pt: Point,
    _area: *const Rect,
) -> HRESULT {
    let btn = LangBarButton::from_button(this);
    if click == TF_LBI_CLK_LEFT {
        btn.add_ref();
        if let Some(svc) = btn.acquire_service() {
            if svc.is_activated() {
                svc.toggle_latin();
            }
        }
        btn.release();
    }
    if click == TF_LBI_CLK_RIGHT {
        btn.popup(pt);
    }
    S_OK
}
unsafe extern "system" fn lb_init_menu(this: *mut c_void, menu: *mut ITfMenu) -> HRESULT {
    if menu.is_null() {
        return E_INVALIDARG;
    }
    let btn = LangBarButton::from_button(this);
    btn.add_ref();
    let menu_items = if let Some(svc) = btn.acquire_service() {
        if svc.is_activated() {
            svc.refresh_menu();
            svc.reply_menu()
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let entries = build_lang_bar_menu(
        &menu_items,
        can_launch_configurator(),
        current_tray_locale(),
    );
    populate_tf_menu(menu, &entries);
    btn.release();
    S_OK
}
unsafe extern "system" fn lb_on_menu_select(this: *mut c_void, id: UINT) -> HRESULT {
    let btn = LangBarButton::from_button(this);
    btn.add_ref();
    let svc = btn.acquire_service();
    if id == MENU_ID_OPEN_CONFIGURATOR {
        LangBarButton::handle_command(id, svc.as_deref());
    } else if let Some(ref svc) = svc {
        if svc.is_activated() {
            LangBarButton::handle_command(id, Some(svc));
        }
    }
    drop(svc);
    btn.release();
    S_OK
}
unsafe extern "system" fn lb_get_icon(this: *mut c_void, out: *mut HICON) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let btn = LangBarButton::from_button(this);
    let (lang, icon) = btn.state_snapshot();
    let both_chinese = if matches!(icon.as_str(), "" | "zh" | "py" | "wb")
        || matches!(icon.as_str(), "zh-wait" | "py-wait" | "wb-wait")
        || matches!(icon.as_str(), "zh-off" | "py-off" | "wb-off")
    {
        let (has_zh, has_wb, _) = query_enabled_sebtype_profiles();
        has_zh && has_wb
    } else {
        false
    };
    let resolved = resolve_chinese_icon(&icon, lang, both_chinese);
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
        dll_instance(),
        make_int_resource(icon_id(resolved, lang, both_chinese)),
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

unsafe extern "system" fn lb_src_qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    LangBarButton::from_source(this).query_interface(riid, out)
}
unsafe extern "system" fn lb_src_addref(this: *mut c_void) -> ULONG {
    LangBarButton::from_source(this).add_ref()
}
unsafe extern "system" fn lb_src_release(this: *mut c_void) -> ULONG {
    LangBarButton::from_source(this).release()
}
unsafe extern "system" fn lb_src_advise(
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
    let btn = LangBarButton::from_source(this);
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
    *cookie = K_COOKIE;
    S_OK
}
unsafe extern "system" fn lb_src_unadvise(this: *mut c_void, cookie: DWORD) -> HRESULT {
    let btn = LangBarButton::from_source(this);
    let cur = btn.sink.get();
    if cookie != K_COOKIE || cur.is_null() {
        return CONNECT_E_NOCONNECTION;
    }
    btn.sink.set(ptr::null_mut());
    com_release(cur);
    S_OK
}

static LANGBAR_BTN_VTBL: ITfLangBarItemButtonVtbl = ITfLangBarItemButtonVtbl {
    base: ITfLangBarItemVtbl {
        base: IUnknownVtbl {
            QueryInterface: lb_qi,
            AddRef: lb_addref,
            Release: lb_release,
        },
        GetInfo: lb_get_info,
        GetStatus: lb_get_status,
        Show: lb_show,
        GetTooltipString: lb_get_tooltip,
    },
    OnClick: lb_on_click,
    InitMenu: lb_init_menu,
    OnMenuSelect: lb_on_menu_select,
    GetIcon: lb_get_icon,
    GetText: lb_get_tooltip,
};

static LANGBAR_SRC_VTBL: ITfSourceVtbl = ITfSourceVtbl {
    base: IUnknownVtbl {
        QueryInterface: lb_src_qi,
        AddRef: lb_src_addref,
        Release: lb_src_release,
    },
    AdviseSink: lb_src_advise,
    UnadviseSink: lb_src_unadvise,
};
