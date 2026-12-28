//! Display-attribute COM objects and static COM vtables/thunks for `TextService`.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicI32, Ordering};

use super::TextService;
use crate::com::*;
use crate::dll::DLL_REFS;
use crate::guids::*;
use crate::win32::*;

// --- Display Attributes (ITfDisplayAttributeInfo + IEnumTfDisplayAttributeInfo) ---

#[repr(C)]
struct AttributeInfo {
    vtbl: *const ITfDisplayAttributeInfoVtbl,
    refs: AtomicI32,
    guid: Guid,
    name: &'static str,
    attr: TfDisplayAttribute,
}

static ATTR_INFO_VTBL: ITfDisplayAttributeInfoVtbl = ITfDisplayAttributeInfoVtbl {
    base: IUnknownVtbl {
        QueryInterface: ai_qi,
        AddRef: ai_addref,
        Release: ai_release,
    },
    GetGUID: ai_get_guid,
    GetDescription: ai_get_desc,
    GetAttributeInfo: ai_get_attr,
    SetAttributeInfo: ai_set_attr,
    Reset: ai_reset,
};

impl AttributeInfo {
    fn new_com(guid: Guid, name: &'static str, line: i32, bold: bool) -> *mut c_void {
        let attr = TfDisplayAttribute {
            ls_style: line,
            f_bold_line: if bold { 1 } else { 0 },
            b_attr: if bold {
                TF_ATTR_TARGET_CONVERTED
            } else {
                TF_ATTR_INPUT
            },
            ..TfDisplayAttribute::default()
        };
        DLL_REFS.fetch_add(1, Ordering::SeqCst);
        Box::into_raw(Box::new(Self {
            vtbl: &ATTR_INFO_VTBL,
            refs: AtomicI32::new(1),
            guid,
            name,
            attr,
        })) as *mut c_void
    }
}

fn attribute_info(i: i32) -> *mut c_void {
    match i {
        0 => AttributeInfo::new_com(K_ATTR_INPUT, "SebType input", TF_LS_DOT, false),
        1 => AttributeInfo::new_com(K_ATTR_TARGET, "SebType converted", TF_LS_SOLID, true),
        _ => ptr::null_mut(),
    }
}

unsafe extern "system" fn ai_qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let id = *riid;
    if id == IID_IUNKNOWN || id == IID_ITF_DISPLAY_ATTRIBUTE_INFO {
        *out = this;
        ai_addref(this);
        S_OK
    } else {
        *out = ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn ai_addref(this: *mut c_void) -> ULONG {
    let s = &*(this as *const AttributeInfo);
    (s.refs.fetch_add(1, Ordering::SeqCst) + 1) as ULONG
}

unsafe extern "system" fn ai_release(this: *mut c_void) -> ULONG {
    let s = &*(this as *const AttributeInfo);
    let n = s.refs.fetch_sub(1, Ordering::SeqCst) - 1;
    if n == 0 {
        drop(Box::from_raw(this as *mut AttributeInfo));
        DLL_REFS.fetch_sub(1, Ordering::SeqCst);
    }
    n as ULONG
}

unsafe extern "system" fn ai_get_guid(this: *mut c_void, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = (*(this as *const AttributeInfo)).guid;
    S_OK
}

unsafe extern "system" fn ai_get_desc(this: *mut c_void, out: *mut BSTR) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let w = to_wide_str((*(this as *const AttributeInfo)).name);
    *out = SysAllocString(w.as_ptr());
    if (*out).is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}

unsafe extern "system" fn ai_get_attr(this: *mut c_void, out: *mut TfDisplayAttribute) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = (*(this as *const AttributeInfo)).attr;
    S_OK
}

unsafe extern "system" fn ai_set_attr(
    _this: *mut c_void,
    _attr: *const TfDisplayAttribute,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn ai_reset(_this: *mut c_void) -> HRESULT {
    S_OK
}

#[repr(C)]
struct AttributeEnum {
    vtbl: *const IEnumTfDisplayAttributeInfoVtbl,
    refs: AtomicI32,
    next: Cell<u32>,
}

static ATTR_ENUM_VTBL: IEnumTfDisplayAttributeInfoVtbl = IEnumTfDisplayAttributeInfoVtbl {
    base: IUnknownVtbl {
        QueryInterface: ae_qi,
        AddRef: ae_addref,
        Release: ae_release,
    },
    Clone: ae_clone,
    Next: ae_next,
    Reset: ae_reset,
    Skip: ae_skip,
};

impl AttributeEnum {
    fn new_com(next: u32) -> *mut c_void {
        DLL_REFS.fetch_add(1, Ordering::SeqCst);
        Box::into_raw(Box::new(Self {
            vtbl: &ATTR_ENUM_VTBL,
            refs: AtomicI32::new(1),
            next: Cell::new(next),
        })) as *mut c_void
    }
}

unsafe extern "system" fn ae_qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let id = *riid;
    if id == IID_IUNKNOWN || id == IID_IENUM_TF_DISPLAY_ATTRIBUTE_INFO {
        *out = this;
        ae_addref(this);
        S_OK
    } else {
        *out = ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn ae_addref(this: *mut c_void) -> ULONG {
    let s = &*(this as *const AttributeEnum);
    (s.refs.fetch_add(1, Ordering::SeqCst) + 1) as ULONG
}

unsafe extern "system" fn ae_release(this: *mut c_void) -> ULONG {
    let s = &*(this as *const AttributeEnum);
    let n = s.refs.fetch_sub(1, Ordering::SeqCst) - 1;
    if n == 0 {
        drop(Box::from_raw(this as *mut AttributeEnum));
        DLL_REFS.fetch_sub(1, Ordering::SeqCst);
    }
    n as ULONG
}

unsafe extern "system" fn ae_clone(this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let s = &*(this as *const AttributeEnum);
    *out = AttributeEnum::new_com(s.next.get());
    S_OK
}

unsafe extern "system" fn ae_next(
    this: *mut c_void,
    count: ULONG,
    out: *mut *mut c_void,
    fetched: *mut ULONG,
) -> HRESULT {
    if count > 0 && out.is_null() {
        if !fetched.is_null() {
            *fetched = 0;
        }
        return E_INVALIDARG;
    }
    let s = &*(this as *const AttributeEnum);
    let mut n = 0u32;
    while n < count {
        let cur = s.next.get();
        let item = attribute_info(cur as i32);
        *out.add(n as usize) = item;
        if item.is_null() {
            break;
        }
        s.next.set(cur + 1);
        n += 1;
    }
    if !fetched.is_null() {
        *fetched = n;
    }
    if n == count {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "system" fn ae_reset(this: *mut c_void) -> HRESULT {
    (*(this as *const AttributeEnum)).next.set(0);
    S_OK
}

unsafe extern "system" fn ae_skip(this: *mut c_void, count: ULONG) -> HRESULT {
    let s = &*(this as *const AttributeEnum);
    let sum = s.next.get().saturating_add(count);
    s.next.set(sum.min(2));
    if sum <= 2 {
        S_OK
    } else {
        S_FALSE
    }
}

// --- COM Vtable Thunks for TextService (slots 0..6) ---

macro_rules! iunknown_thunks {
    ($slot:expr, $qi:ident, $addref:ident, $release:ident) => {
        unsafe extern "system" fn $qi(
            this: *mut c_void,
            riid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            TextService::from_slot(this, $slot).query_interface(riid, out)
        }
        unsafe extern "system" fn $addref(this: *mut c_void) -> ULONG {
            TextService::from_slot(this, $slot).add_ref()
        }
        unsafe extern "system" fn $release(this: *mut c_void) -> ULONG {
            TextService::from_slot(this, $slot).release()
        }
    };
}

iunknown_thunks!(0, ts0_qi, ts0_addref, ts0_release);
iunknown_thunks!(1, ts1_qi, ts1_addref, ts1_release);
iunknown_thunks!(2, ts2_qi, ts2_addref, ts2_release);
iunknown_thunks!(3, ts3_qi, ts3_addref, ts3_release);
iunknown_thunks!(4, ts4_qi, ts4_addref, ts4_release);
iunknown_thunks!(5, ts5_qi, ts5_addref, ts5_release);
iunknown_thunks!(6, ts6_qi, ts6_addref, ts6_release);

// Slot 0: ITfTextInputProcessorEx
unsafe extern "system" fn ts_activate(
    this: *mut c_void,
    tm: *mut ITfThreadMgr,
    tid: DWORD,
) -> HRESULT {
    TextService::from_slot(this, 0).activate_ex(tm, tid, 0)
}

unsafe extern "system" fn ts_deactivate(this: *mut c_void) -> HRESULT {
    TextService::from_slot(this, 0).deactivate()
}

unsafe extern "system" fn ts_activate_ex(
    this: *mut c_void,
    tm: *mut ITfThreadMgr,
    tid: DWORD,
    flags: DWORD,
) -> HRESULT {
    TextService::from_slot(this, 0).activate_ex(tm, tid, flags)
}

// Slot 1: ITfThreadMgrEventSink
unsafe extern "system" fn ts_noop_doc(_: *mut c_void, _: *mut ITfDocumentMgr) -> HRESULT {
    S_OK
}

unsafe extern "system" fn ts_tm_set_focus(
    this: *mut c_void,
    focused: *mut ITfDocumentMgr,
    _prev: *mut ITfDocumentMgr,
) -> HRESULT {
    TextService::from_slot(this, 1).focus(focused);
    S_OK
}

unsafe extern "system" fn ts_noop_ctx(_: *mut c_void, _: *mut ITfContext) -> HRESULT {
    S_OK
}

// Slot 2: ITfKeyEventSink
unsafe extern "system" fn ts_key_set_focus(this: *mut c_void, foreground: BOOL) -> HRESULT {
    TextService::from_slot(this, 2).on_key_set_focus(foreground)
}

unsafe extern "system" fn ts_test_key_down(
    this: *mut c_void,
    ctx: *mut ITfContext,
    w: WPARAM,
    l: LPARAM,
    eaten: *mut BOOL,
) -> HRESULT {
    TextService::from_slot(this, 2).key_event(ctx, w, l, false, true, eaten);
    S_OK
}

unsafe extern "system" fn ts_test_key_up(
    this: *mut c_void,
    ctx: *mut ITfContext,
    w: WPARAM,
    l: LPARAM,
    eaten: *mut BOOL,
) -> HRESULT {
    TextService::from_slot(this, 2).key_event(ctx, w, l, true, true, eaten);
    S_OK
}

unsafe extern "system" fn ts_key_down(
    this: *mut c_void,
    ctx: *mut ITfContext,
    w: WPARAM,
    l: LPARAM,
    eaten: *mut BOOL,
) -> HRESULT {
    TextService::from_slot(this, 2).key_event(ctx, w, l, false, false, eaten);
    S_OK
}

unsafe extern "system" fn ts_key_up(
    this: *mut c_void,
    ctx: *mut ITfContext,
    w: WPARAM,
    l: LPARAM,
    eaten: *mut BOOL,
) -> HRESULT {
    TextService::from_slot(this, 2).key_event(ctx, w, l, true, false, eaten);
    S_OK
}

unsafe extern "system" fn ts_preserved_key(
    _: *mut c_void,
    _: *mut ITfContext,
    _: *const Guid,
    eaten: *mut BOOL,
) -> HRESULT {
    if !eaten.is_null() {
        *eaten = 0;
    }
    S_OK
}

// Slot 3: ITfCompositionSink
unsafe extern "system" fn ts_comp_terminated(
    this: *mut c_void,
    ec: DWORD,
    comp: *mut ITfComposition,
) -> HRESULT {
    TextService::from_slot(this, 3).on_composition_terminated(ec, comp)
}

// Slot 4: ITfDisplayAttributeProvider
unsafe extern "system" fn ts_enum_attr(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = AttributeEnum::new_com(0);
    S_OK
}

unsafe extern "system" fn ts_get_attr(
    _this: *mut c_void,
    guid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || guid.is_null() {
        return E_INVALIDARG;
    }
    let g = *guid;
    *out = if g == K_ATTR_INPUT {
        attribute_info(0)
    } else if g == K_ATTR_TARGET {
        attribute_info(1)
    } else {
        ptr::null_mut()
    };
    if (*out).is_null() {
        E_INVALIDARG
    } else {
        S_OK
    }
}

// Slot 5: ITfInputProcessorProfileActivationSink
unsafe extern "system" fn ts_on_activated(
    this: *mut c_void,
    profile_type: DWORD,
    _langid: LANGID,
    clsid: *const Guid,
    _catid: *const Guid,
    profile: *const Guid,
    _hkl: HKL,
    flags: DWORD,
) -> HRESULT {
    if profile_type != TF_PROFILETYPE_INPUTPROCESSOR
        || clsid.is_null()
        || *clsid != K_CLSID
        || profile.is_null()
    {
        return S_OK;
    }
    let svc = TextService::from_slot(this, 5);
    let leaving = (flags & TF_IPSINK_FLAG_ACTIVE) == 0;
    svc.leaving.set(leaving);
    if !leaving {
        svc.set_open();
        svc.set_language(&*profile);
    }
    S_OK
}

// Slot 6: ITfCompartmentEventSink
unsafe extern "system" fn ts_on_change(this: *mut c_void, guid: *const Guid) -> HRESULT {
    let svc = TextService::from_slot(this, 6);
    if !svc.leaving.get()
        && !guid.is_null()
        && *guid == GUID_COMPARTMENT_KEYBOARD_OPENCLOSE
        && !svc.thread_mgr.get().is_null()
        && svc.bypassed(ptr::null_mut())
    {
        svc.drop_composition();
    }
    S_OK
}

pub(super) static TS_TIP_VTBL: ITfTextInputProcessorExVtbl = ITfTextInputProcessorExVtbl {
    base: ITfTextInputProcessorVtbl {
        base: IUnknownVtbl {
            QueryInterface: ts0_qi,
            AddRef: ts0_addref,
            Release: ts0_release,
        },
        Activate: ts_activate,
        Deactivate: ts_deactivate,
    },
    ActivateEx: ts_activate_ex,
};

pub(super) static TS_TM_SINK_VTBL: ITfThreadMgrEventSinkVtbl = ITfThreadMgrEventSinkVtbl {
    base: IUnknownVtbl {
        QueryInterface: ts1_qi,
        AddRef: ts1_addref,
        Release: ts1_release,
    },
    OnInitDocumentMgr: ts_noop_doc,
    OnUninitDocumentMgr: ts_noop_doc,
    OnSetFocus: ts_tm_set_focus,
    OnPushContext: ts_noop_ctx,
    OnPopContext: ts_noop_ctx,
};

pub(super) static TS_KEY_SINK_VTBL: ITfKeyEventSinkVtbl = ITfKeyEventSinkVtbl {
    base: IUnknownVtbl {
        QueryInterface: ts2_qi,
        AddRef: ts2_addref,
        Release: ts2_release,
    },
    OnSetFocus: ts_key_set_focus,
    OnTestKeyDown: ts_test_key_down,
    OnTestKeyUp: ts_test_key_up,
    OnKeyDown: ts_key_down,
    OnKeyUp: ts_key_up,
    OnPreservedKey: ts_preserved_key,
};

pub(super) static TS_COMP_SINK_VTBL: ITfCompositionSinkVtbl = ITfCompositionSinkVtbl {
    base: IUnknownVtbl {
        QueryInterface: ts3_qi,
        AddRef: ts3_addref,
        Release: ts3_release,
    },
    OnCompositionTerminated: ts_comp_terminated,
};

pub(super) static TS_ATTR_PROV_VTBL: ITfDisplayAttributeProviderVtbl =
    ITfDisplayAttributeProviderVtbl {
        base: IUnknownVtbl {
            QueryInterface: ts4_qi,
            AddRef: ts4_addref,
            Release: ts4_release,
        },
        EnumDisplayAttributeInfo: ts_enum_attr,
        GetDisplayAttributeInfo: ts_get_attr,
    };

pub(super) static TS_PROFILE_SINK_VTBL: ITfInputProcessorProfileActivationSinkVtbl =
    ITfInputProcessorProfileActivationSinkVtbl {
        base: IUnknownVtbl {
            QueryInterface: ts5_qi,
            AddRef: ts5_addref,
            Release: ts5_release,
        },
        OnActivated: ts_on_activated,
    };

pub(super) static TS_COMPART_SINK_VTBL: ITfCompartmentEventSinkVtbl = ITfCompartmentEventSinkVtbl {
    base: IUnknownVtbl {
        QueryInterface: ts6_qi,
        AddRef: ts6_addref,
        Release: ts6_release,
    },
    OnChange: ts_on_change,
};
