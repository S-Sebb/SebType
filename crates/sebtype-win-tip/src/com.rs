// SebType on Windows: COM / TSF / Direct2D / DirectWrite / WIC vtable definitions and thin
// unsafe call helpers. Every vtable slot index, signature, and struct layout is verified 1:1
// against Windows SDK / windows-0.62.2 metadata for both x64 and x86. Apache-2.0, SebType.

#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::ffi::c_void;

use crate::guids::Guid;
use crate::win32::*;

// --- IUnknown ---

#[repr(C)]
pub struct IUnknownVtbl {
    pub QueryInterface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    pub AddRef: unsafe extern "system" fn(*mut c_void) -> ULONG,
    pub Release: unsafe extern "system" fn(*mut c_void) -> ULONG,
}

#[repr(C)]
pub struct IUnknown {
    pub vtbl: *const IUnknownVtbl,
}

impl IUnknown {
    #[inline]
    pub unsafe fn query_interface(
        this: *mut c_void,
        riid: &Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let vtbl = (*(this as *mut IUnknown)).vtbl;
        ((*vtbl).QueryInterface)(this, riid, out)
    }

    #[inline]
    pub unsafe fn add_ref(this: *mut c_void) -> ULONG {
        let vtbl = (*(this as *mut IUnknown)).vtbl;
        ((*vtbl).AddRef)(this)
    }

    #[inline]
    pub unsafe fn release(this: *mut c_void) -> ULONG {
        let vtbl = (*(this as *mut IUnknown)).vtbl;
        ((*vtbl).Release)(this)
    }
}

#[inline]
pub unsafe fn com_release<T>(ptr: *mut T) {
    if !ptr.is_null() {
        IUnknown::release(ptr as *mut c_void);
    }
}

// --- IClassFactory ---

#[repr(C)]
pub struct IClassFactoryVtbl {
    pub base: IUnknownVtbl,
    pub CreateInstance: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *const Guid,
        *mut *mut c_void,
    ) -> HRESULT,
    pub LockServer: unsafe extern "system" fn(*mut c_void, BOOL) -> HRESULT,
}

// --- TSF Structs ---

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TfInputProcessorProfile {
    pub dw_profile_type: DWORD,
    pub langid: LANGID,
    pub clsid: Guid,
    pub guid_profile: Guid,
    pub catid: Guid,
    pub hkl_substitute: HKL,
    pub dw_caps: DWORD,
    pub hkl: HKL,
    pub dw_flags: DWORD,
}

impl Default for TfInputProcessorProfile {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TfLangBarItemInfo {
    pub clsid_service: Guid,
    pub guid_item: Guid,
    pub dw_style: DWORD,
    pub ul_sort: ULONG,
    pub sz_description: [u16; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TfDaColor {
    pub color_type: i32,
    pub value: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TfDisplayAttribute {
    pub cr_text: TfDaColor,
    pub cr_bk: TfDaColor,
    pub ls_style: i32,
    pub f_bold_line: BOOL,
    pub cr_line: TfDaColor,
    pub b_attr: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TfSelectionStyle {
    pub ase: i32,
    pub f_interim_char: BOOL,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TfSelection {
    pub range: *mut ITfRange,
    pub style: TfSelectionStyle,
}

impl Default for TfSelection {
    fn default() -> Self {
        Self {
            range: std::ptr::null_mut(),
            style: TfSelectionStyle::default(),
        }
    }
}

// --- TSF Interfaces Implemented by SebType ---

#[repr(C)]
pub struct ITfTextInputProcessorVtbl {
    pub base: IUnknownVtbl,
    pub Activate: unsafe extern "system" fn(*mut c_void, *mut ITfThreadMgr, DWORD) -> HRESULT,
    pub Deactivate: unsafe extern "system" fn(*mut c_void) -> HRESULT,
}

#[repr(C)]
pub struct ITfTextInputProcessorExVtbl {
    pub base: ITfTextInputProcessorVtbl,
    pub ActivateEx:
        unsafe extern "system" fn(*mut c_void, *mut ITfThreadMgr, DWORD, DWORD) -> HRESULT,
}

#[repr(C)]
pub struct ITfThreadMgrEventSinkVtbl {
    pub base: IUnknownVtbl,
    pub OnInitDocumentMgr: unsafe extern "system" fn(*mut c_void, *mut ITfDocumentMgr) -> HRESULT,
    pub OnUninitDocumentMgr: unsafe extern "system" fn(*mut c_void, *mut ITfDocumentMgr) -> HRESULT,
    pub OnSetFocus:
        unsafe extern "system" fn(*mut c_void, *mut ITfDocumentMgr, *mut ITfDocumentMgr) -> HRESULT,
    pub OnPushContext: unsafe extern "system" fn(*mut c_void, *mut ITfContext) -> HRESULT,
    pub OnPopContext: unsafe extern "system" fn(*mut c_void, *mut ITfContext) -> HRESULT,
}

#[repr(C)]
pub struct ITfKeyEventSinkVtbl {
    pub base: IUnknownVtbl,
    // Slot order verified from msctf.h / windows-0.62.2:
    // OnSetFocus, OnTestKeyDown, OnTestKeyUp, OnKeyDown, OnKeyUp, OnPreservedKey!
    pub OnSetFocus: unsafe extern "system" fn(*mut c_void, BOOL) -> HRESULT,
    pub OnTestKeyDown:
        unsafe extern "system" fn(*mut c_void, *mut ITfContext, WPARAM, LPARAM, *mut BOOL) -> HRESULT,
    pub OnTestKeyUp:
        unsafe extern "system" fn(*mut c_void, *mut ITfContext, WPARAM, LPARAM, *mut BOOL) -> HRESULT,
    pub OnKeyDown:
        unsafe extern "system" fn(*mut c_void, *mut ITfContext, WPARAM, LPARAM, *mut BOOL) -> HRESULT,
    pub OnKeyUp:
        unsafe extern "system" fn(*mut c_void, *mut ITfContext, WPARAM, LPARAM, *mut BOOL) -> HRESULT,
    pub OnPreservedKey:
        unsafe extern "system" fn(*mut c_void, *mut ITfContext, *const Guid, *mut BOOL) -> HRESULT,
}

#[repr(C)]
pub struct ITfCompositionSinkVtbl {
    pub base: IUnknownVtbl,
    pub OnCompositionTerminated:
        unsafe extern "system" fn(*mut c_void, DWORD, *mut ITfComposition) -> HRESULT,
}

#[repr(C)]
pub struct ITfDisplayAttributeProviderVtbl {
    pub base: IUnknownVtbl,
    pub EnumDisplayAttributeInfo:
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    pub GetDisplayAttributeInfo:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
pub struct ITfDisplayAttributeInfoVtbl {
    pub base: IUnknownVtbl,
    pub GetGUID: unsafe extern "system" fn(*mut c_void, *mut Guid) -> HRESULT,
    pub GetDescription: unsafe extern "system" fn(*mut c_void, *mut BSTR) -> HRESULT,
    pub GetAttributeInfo: unsafe extern "system" fn(*mut c_void, *mut TfDisplayAttribute) -> HRESULT,
    pub SetAttributeInfo:
        unsafe extern "system" fn(*mut c_void, *const TfDisplayAttribute) -> HRESULT,
    pub Reset: unsafe extern "system" fn(*mut c_void) -> HRESULT,
}

#[repr(C)]
pub struct IEnumTfDisplayAttributeInfoVtbl {
    pub base: IUnknownVtbl,
    pub Clone: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    pub Next: unsafe extern "system" fn(*mut c_void, ULONG, *mut *mut c_void, *mut ULONG) -> HRESULT,
    pub Reset: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    pub Skip: unsafe extern "system" fn(*mut c_void, ULONG) -> HRESULT,
}

#[repr(C)]
pub struct ITfInputProcessorProfileActivationSinkVtbl {
    pub base: IUnknownVtbl,
    pub OnActivated: unsafe extern "system" fn(
        *mut c_void,
        DWORD,
        LANGID,
        *const Guid,
        *const Guid,
        *const Guid,
        HKL,
        DWORD,
    ) -> HRESULT,
}

#[repr(C)]
pub struct ITfCompartmentEventSinkVtbl {
    pub base: IUnknownVtbl,
    pub OnChange: unsafe extern "system" fn(*mut c_void, *const Guid) -> HRESULT,
}

#[repr(C)]
pub struct ITfEditSessionVtbl {
    pub base: IUnknownVtbl,
    pub DoEditSession: unsafe extern "system" fn(*mut c_void, DWORD) -> HRESULT,
}

#[repr(C)]
pub struct ITfLangBarItemVtbl {
    pub base: IUnknownVtbl,
    pub GetInfo: unsafe extern "system" fn(*mut c_void, *mut TfLangBarItemInfo) -> HRESULT,
    pub GetStatus: unsafe extern "system" fn(*mut c_void, *mut DWORD) -> HRESULT,
    pub Show: unsafe extern "system" fn(*mut c_void, BOOL) -> HRESULT,
    pub GetTooltipString: unsafe extern "system" fn(*mut c_void, *mut BSTR) -> HRESULT,
}

#[repr(C)]
pub struct ITfLangBarItemButtonVtbl {
    pub base: ITfLangBarItemVtbl,
    pub OnClick: unsafe extern "system" fn(*mut c_void, i32, Point, *const Rect) -> HRESULT,
    pub InitMenu: unsafe extern "system" fn(*mut c_void, *mut ITfMenu) -> HRESULT,
    pub OnMenuSelect: unsafe extern "system" fn(*mut c_void, UINT) -> HRESULT,
    pub GetIcon: unsafe extern "system" fn(*mut c_void, *mut HICON) -> HRESULT,
    pub GetText: unsafe extern "system" fn(*mut c_void, *mut BSTR) -> HRESULT,
}

#[repr(C)]
pub struct ITfSourceVtbl {
    pub base: IUnknownVtbl,
    pub AdviseSink:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut c_void, *mut DWORD) -> HRESULT,
    pub UnadviseSink: unsafe extern "system" fn(*mut c_void, DWORD) -> HRESULT,
}

// --- TSF Interfaces Called by SebType ---

#[repr(C)]
pub struct ITfSource {
    pub vtbl: *const ITfSourceVtbl,
}

impl ITfSource {
    pub unsafe fn advise_sink(
        this: *mut Self,
        riid: &Guid,
        sink: *mut c_void,
        cookie: *mut DWORD,
    ) -> HRESULT {
        ((*(*this).vtbl).AdviseSink)(this as *mut c_void, riid, sink, cookie)
    }

    pub unsafe fn unadvise_sink(this: *mut Self, cookie: DWORD) -> HRESULT {
        ((*(*this).vtbl).UnadviseSink)(this as *mut c_void, cookie)
    }
}

#[repr(C)]
pub struct ITfThreadMgrVtbl {
    pub base: IUnknownVtbl,
    pub Activate: usize,
    pub Deactivate: usize,
    pub CreateDocumentMgr: usize,
    pub EnumDocumentMgrs: usize,
    pub GetFocus: unsafe extern "system" fn(*mut c_void, *mut *mut ITfDocumentMgr) -> HRESULT,
}

#[repr(C)]
pub struct ITfThreadMgr {
    pub vtbl: *const ITfThreadMgrVtbl,
}

impl ITfThreadMgr {
    pub unsafe fn get_focus(this: *mut Self, out: *mut *mut ITfDocumentMgr) -> HRESULT {
        ((*(*this).vtbl).GetFocus)(this as *mut c_void, out)
    }
}

#[repr(C)]
pub struct ITfDocumentMgrVtbl {
    pub base: IUnknownVtbl,
    pub CreateContext: usize,
    pub Push: usize,
    pub Pop: usize,
    pub GetTop: unsafe extern "system" fn(*mut c_void, *mut *mut ITfContext) -> HRESULT,
}

#[repr(C)]
pub struct ITfDocumentMgr {
    pub vtbl: *const ITfDocumentMgrVtbl,
}

impl ITfDocumentMgr {
    pub unsafe fn get_top(this: *mut Self, out: *mut *mut ITfContext) -> HRESULT {
        ((*(*this).vtbl).GetTop)(this as *mut c_void, out)
    }
}

#[repr(C)]
pub struct ITfKeystrokeMgrVtbl {
    pub base: IUnknownVtbl,
    pub AdviseKeyEventSink:
        unsafe extern "system" fn(*mut c_void, DWORD, *mut c_void, BOOL) -> HRESULT,
    pub UnadviseKeyEventSink: unsafe extern "system" fn(*mut c_void, DWORD) -> HRESULT,
}

#[repr(C)]
pub struct ITfKeystrokeMgr {
    pub vtbl: *const ITfKeystrokeMgrVtbl,
}

impl ITfKeystrokeMgr {
    pub unsafe fn advise_key_event_sink(
        this: *mut Self,
        client_id: DWORD,
        sink: *mut c_void,
        foreground: BOOL,
    ) -> HRESULT {
        ((*(*this).vtbl).AdviseKeyEventSink)(this as *mut c_void, client_id, sink, foreground)
    }

    pub unsafe fn unadvise_key_event_sink(this: *mut Self, client_id: DWORD) -> HRESULT {
        ((*(*this).vtbl).UnadviseKeyEventSink)(this as *mut c_void, client_id)
    }
}

#[repr(C)]
pub struct ITfCategoryMgrVtbl {
    pub base: IUnknownVtbl,
    pub RegisterCategory:
        unsafe extern "system" fn(*mut c_void, *const Guid, *const Guid, *const Guid) -> HRESULT,
    pub UnregisterCategory:
        unsafe extern "system" fn(*mut c_void, *const Guid, *const Guid, *const Guid) -> HRESULT,
    pub EnumCategoriesInItem: usize,
    pub EnumItemsInCategory: usize,
    pub FindClosestCategory: usize,
    pub RegisterGUIDDescription: usize,
    pub UnregisterGUIDDescription: usize,
    pub GetGUIDDescription: usize,
    pub RegisterGUIDDWORD: usize,
    pub UnregisterGUIDDWORD: usize,
    pub GetGUIDDWORD: usize,
    pub RegisterGUID: unsafe extern "system" fn(*mut c_void, *const Guid, *mut DWORD) -> HRESULT,
}

#[repr(C)]
pub struct ITfCategoryMgr {
    pub vtbl: *const ITfCategoryMgrVtbl,
}

impl ITfCategoryMgr {
    pub unsafe fn register_category(
        this: *mut Self,
        rclsid: &Guid,
        rcatid: &Guid,
        rguid: &Guid,
    ) -> HRESULT {
        ((*(*this).vtbl).RegisterCategory)(this as *mut c_void, rclsid, rcatid, rguid)
    }

    pub unsafe fn unregister_category(
        this: *mut Self,
        rclsid: &Guid,
        rcatid: &Guid,
        rguid: &Guid,
    ) -> HRESULT {
        ((*(*this).vtbl).UnregisterCategory)(this as *mut c_void, rclsid, rcatid, rguid)
    }

    pub unsafe fn register_guid(this: *mut Self, rguid: &Guid, atom: *mut DWORD) -> HRESULT {
        ((*(*this).vtbl).RegisterGUID)(this as *mut c_void, rguid, atom)
    }
}

#[repr(C)]
pub struct ITfInputProcessorProfileMgrVtbl {
    pub base: IUnknownVtbl,
    pub ActivateProfile: unsafe extern "system" fn(
        *mut c_void,
        DWORD,
        LANGID,
        *const Guid,
        *const Guid,
        HKL,
        DWORD,
    ) -> HRESULT,
    pub DeactivateProfile: usize,
    pub GetProfile: usize,
    pub EnumProfiles:
        unsafe extern "system" fn(*mut c_void, LANGID, *mut *mut IEnumTfInputProcessorProfiles) -> HRESULT,
    pub ReleaseInputProcessor: usize,
    pub RegisterProfile: unsafe extern "system" fn(
        *mut c_void,
        *const Guid,
        LANGID,
        *const Guid,
        *const u16,
        ULONG,
        *const u16,
        ULONG,
        ULONG,
        HKL,
        DWORD,
        BOOL,
        DWORD,
    ) -> HRESULT,
    pub UnregisterProfile:
        unsafe extern "system" fn(*mut c_void, *const Guid, LANGID, *const Guid, DWORD) -> HRESULT,
    pub GetActiveProfile:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut TfInputProcessorProfile) -> HRESULT,
}

#[repr(C)]
pub struct ITfInputProcessorProfileMgr {
    pub vtbl: *const ITfInputProcessorProfileMgrVtbl,
}

impl ITfInputProcessorProfileMgr {
    pub unsafe fn activate_profile(
        this: *mut Self,
        profile_type: DWORD,
        langid: LANGID,
        clsid: &Guid,
        profile: &Guid,
        hkl: HKL,
        flags: DWORD,
    ) -> HRESULT {
        ((*(*this).vtbl).ActivateProfile)(
            this as *mut c_void,
            profile_type,
            langid,
            clsid,
            profile,
            hkl,
            flags,
        )
    }

    pub unsafe fn enum_profiles(
        this: *mut Self,
        langid: LANGID,
        out: *mut *mut IEnumTfInputProcessorProfiles,
    ) -> HRESULT {
        ((*(*this).vtbl).EnumProfiles)(this as *mut c_void, langid, out)
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn register_profile(
        this: *mut Self,
        clsid: &Guid,
        langid: LANGID,
        profile: &Guid,
        desc: *const u16,
        cch_desc: ULONG,
        icon_file: *const u16,
        cch_file: ULONG,
        icon_index: ULONG,
        hkl_substitute: HKL,
        dw_preferred_layout: DWORD,
        b_enabled_by_default: BOOL,
        dw_flags: DWORD,
    ) -> HRESULT {
        ((*(*this).vtbl).RegisterProfile)(
            this as *mut c_void,
            clsid,
            langid,
            profile,
            desc,
            cch_desc,
            icon_file,
            cch_file,
            icon_index,
            hkl_substitute,
            dw_preferred_layout,
            b_enabled_by_default,
            dw_flags,
        )
    }

    pub unsafe fn unregister_profile(
        this: *mut Self,
        clsid: &Guid,
        langid: LANGID,
        profile: &Guid,
        flags: DWORD,
    ) -> HRESULT {
        ((*(*this).vtbl).UnregisterProfile)(this as *mut c_void, clsid, langid, profile, flags)
    }

    pub unsafe fn get_active_profile(
        this: *mut Self,
        catid: &Guid,
        out: *mut TfInputProcessorProfile,
    ) -> HRESULT {
        ((*(*this).vtbl).GetActiveProfile)(this as *mut c_void, catid, out)
    }
}

#[repr(C)]
pub struct ITfInputProcessorProfilesVtbl {
    pub base: IUnknownVtbl,
    pub Register: usize,
    pub Unregister: unsafe extern "system" fn(*mut c_void, *const Guid) -> HRESULT,
    pub AddLanguageProfile: usize,
    pub RemoveLanguageProfile: usize,
    pub EnumInputProcessorInfo: usize,
    pub GetDefaultLanguageProfile: usize,
    pub SetDefaultLanguageProfile: usize,
    pub ActivateLanguageProfile:
        unsafe extern "system" fn(*mut c_void, *const Guid, LANGID, *const Guid) -> HRESULT,
    pub GetActiveLanguageProfile: usize,
    pub GetLanguageProfileDescription: usize,
    pub GetCurrentLanguage: usize,
    pub ChangeCurrentLanguage: unsafe extern "system" fn(*mut c_void, LANGID) -> HRESULT,
}

#[repr(C)]
pub struct ITfInputProcessorProfiles {
    pub vtbl: *const ITfInputProcessorProfilesVtbl,
}

impl ITfInputProcessorProfiles {
    pub unsafe fn unregister(this: *mut Self, clsid: &Guid) -> HRESULT {
        ((*(*this).vtbl).Unregister)(this as *mut c_void, clsid)
    }

    pub unsafe fn activate_language_profile(
        this: *mut Self,
        clsid: &Guid,
        langid: LANGID,
        profile: &Guid,
    ) -> HRESULT {
        ((*(*this).vtbl).ActivateLanguageProfile)(this as *mut c_void, clsid, langid, profile)
    }

    pub unsafe fn change_current_language(this: *mut Self, langid: LANGID) -> HRESULT {
        ((*(*this).vtbl).ChangeCurrentLanguage)(this as *mut c_void, langid)
    }
}

#[repr(C)]
pub struct IEnumTfInputProcessorProfilesVtbl {
    pub base: IUnknownVtbl,
    pub Clone: usize,
    pub Next: unsafe extern "system" fn(
        *mut c_void,
        ULONG,
        *mut TfInputProcessorProfile,
        *mut ULONG,
    ) -> HRESULT,
}

#[repr(C)]
pub struct IEnumTfInputProcessorProfiles {
    pub vtbl: *const IEnumTfInputProcessorProfilesVtbl,
}

impl IEnumTfInputProcessorProfiles {
    pub unsafe fn next(
        this: *mut Self,
        count: ULONG,
        profile: *mut TfInputProcessorProfile,
        fetched: *mut ULONG,
    ) -> HRESULT {
        ((*(*this).vtbl).Next)(this as *mut c_void, count, profile, fetched)
    }
}

#[repr(C)]
pub struct ITfLangBarItemMgrVtbl {
    pub base: IUnknownVtbl,
    pub EnumItems: usize,
    pub GetItem: usize,
    pub AddItem: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    pub RemoveItem: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
}

#[repr(C)]
pub struct ITfLangBarItemMgr {
    pub vtbl: *const ITfLangBarItemMgrVtbl,
}

impl ITfLangBarItemMgr {
    pub unsafe fn add_item(this: *mut Self, item: *mut c_void) -> HRESULT {
        ((*(*this).vtbl).AddItem)(this as *mut c_void, item)
    }

    pub unsafe fn remove_item(this: *mut Self, item: *mut c_void) -> HRESULT {
        ((*(*this).vtbl).RemoveItem)(this as *mut c_void, item)
    }
}

#[repr(C)]
pub struct ITfLangBarItemSinkVtbl {
    pub base: IUnknownVtbl,
    pub OnUpdate: unsafe extern "system" fn(*mut c_void, DWORD) -> HRESULT,
}

#[repr(C)]
pub struct ITfLangBarItemSink {
    pub vtbl: *const ITfLangBarItemSinkVtbl,
}

impl ITfLangBarItemSink {
    pub unsafe fn on_update(this: *mut Self, flags: DWORD) -> HRESULT {
        ((*(*this).vtbl).OnUpdate)(this as *mut c_void, flags)
    }
}

#[repr(C)]
pub struct ITfMenuVtbl {
    pub base: IUnknownVtbl,
    pub AddMenuItem: unsafe extern "system" fn(
        *mut c_void,
        UINT,
        DWORD,
        HBITMAP,
        HBITMAP,
        *const u16,
        ULONG,
        *mut *mut c_void,
    ) -> HRESULT,
}

#[repr(C)]
pub struct ITfMenu {
    pub vtbl: *const ITfMenuVtbl,
}

impl ITfMenu {
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn add_menu_item(
        this: *mut Self,
        id: UINT,
        flags: DWORD,
        hbmp: HBITMAP,
        hbmp_mask: HBITMAP,
        text: *const u16,
        cch: ULONG,
        submenu: *mut *mut c_void,
    ) -> HRESULT {
        ((*(*this).vtbl).AddMenuItem)(
            this as *mut c_void,
            id,
            flags,
            hbmp,
            hbmp_mask,
            text,
            cch,
            submenu,
        )
    }
}

#[repr(C)]
pub struct ITfCompartmentMgrVtbl {
    pub base: IUnknownVtbl,
    pub GetCompartment:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut ITfCompartment) -> HRESULT,
}

#[repr(C)]
pub struct ITfCompartmentMgr {
    pub vtbl: *const ITfCompartmentMgrVtbl,
}

impl ITfCompartmentMgr {
    pub unsafe fn get_compartment(
        this: *mut Self,
        guid: &Guid,
        out: *mut *mut ITfCompartment,
    ) -> HRESULT {
        ((*(*this).vtbl).GetCompartment)(this as *mut c_void, guid, out)
    }
}

#[repr(C)]
pub struct ITfCompartmentVtbl {
    pub base: IUnknownVtbl,
    pub SetValue: unsafe extern "system" fn(*mut c_void, DWORD, *const Variant) -> HRESULT,
    pub GetValue: unsafe extern "system" fn(*mut c_void, *mut Variant) -> HRESULT,
}

#[repr(C)]
pub struct ITfCompartment {
    pub vtbl: *const ITfCompartmentVtbl,
}

impl ITfCompartment {
    pub unsafe fn set_value(this: *mut Self, tid: DWORD, var: &Variant) -> HRESULT {
        ((*(*this).vtbl).SetValue)(this as *mut c_void, tid, var)
    }

    pub unsafe fn get_value(this: *mut Self, var: *mut Variant) -> HRESULT {
        ((*(*this).vtbl).GetValue)(this as *mut c_void, var)
    }
}

#[repr(C)]
pub struct ITfContextVtbl {
    pub base: IUnknownVtbl,
    pub RequestEditSession:
        unsafe extern "system" fn(*mut c_void, DWORD, *mut c_void, DWORD, *mut HRESULT) -> HRESULT,
    pub InWriteSession: usize,
    pub GetSelection:
        unsafe extern "system" fn(*mut c_void, DWORD, ULONG, ULONG, *mut TfSelection, *mut ULONG) -> HRESULT,
    pub SetSelection:
        unsafe extern "system" fn(*mut c_void, DWORD, ULONG, *const TfSelection) -> HRESULT,
    pub GetStart: usize,
    pub GetEnd: usize,
    pub GetActiveView: unsafe extern "system" fn(*mut c_void, *mut *mut ITfContextView) -> HRESULT,
    pub EnumViews: usize,
    pub GetStatus: usize,
    pub GetProperty:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut ITfProperty) -> HRESULT,
    pub GetAppProperty:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut ITfReadOnlyProperty) -> HRESULT,
}

#[repr(C)]
pub struct ITfContext {
    pub vtbl: *const ITfContextVtbl,
}

impl ITfContext {
    pub unsafe fn request_edit_session(
        this: *mut Self,
        tid: DWORD,
        session: *mut c_void,
        flags: DWORD,
        hr_session: *mut HRESULT,
    ) -> HRESULT {
        ((*(*this).vtbl).RequestEditSession)(this as *mut c_void, tid, session, flags, hr_session)
    }

    pub unsafe fn get_selection(
        this: *mut Self,
        ec: DWORD,
        index: ULONG,
        count: ULONG,
        sel: *mut TfSelection,
        fetched: *mut ULONG,
    ) -> HRESULT {
        ((*(*this).vtbl).GetSelection)(this as *mut c_void, ec, index, count, sel, fetched)
    }

    pub unsafe fn set_selection(
        this: *mut Self,
        ec: DWORD,
        count: ULONG,
        sel: *const TfSelection,
    ) -> HRESULT {
        ((*(*this).vtbl).SetSelection)(this as *mut c_void, ec, count, sel)
    }

    pub unsafe fn get_active_view(this: *mut Self, out: *mut *mut ITfContextView) -> HRESULT {
        ((*(*this).vtbl).GetActiveView)(this as *mut c_void, out)
    }

    pub unsafe fn get_property(
        this: *mut Self,
        guid: &Guid,
        out: *mut *mut ITfProperty,
    ) -> HRESULT {
        ((*(*this).vtbl).GetProperty)(this as *mut c_void, guid, out)
    }

    pub unsafe fn get_app_property(
        this: *mut Self,
        guid: &Guid,
        out: *mut *mut ITfReadOnlyProperty,
    ) -> HRESULT {
        ((*(*this).vtbl).GetAppProperty)(this as *mut c_void, guid, out)
    }
}

#[repr(C)]
pub struct ITfContextViewVtbl {
    pub base: IUnknownVtbl,
    pub GetRangeFromPoint: usize,
    pub GetTextExt:
        unsafe extern "system" fn(*mut c_void, DWORD, *mut ITfRange, *mut Rect, *mut BOOL) -> HRESULT,
    pub GetScreenExt: usize,
    pub GetWnd: unsafe extern "system" fn(*mut c_void, *mut HWND) -> HRESULT,
}

#[repr(C)]
pub struct ITfContextView {
    pub vtbl: *const ITfContextViewVtbl,
}

impl ITfContextView {
    pub unsafe fn get_text_ext(
        this: *mut Self,
        ec: DWORD,
        range: *mut ITfRange,
        rc: *mut Rect,
        clipped: *mut BOOL,
    ) -> HRESULT {
        ((*(*this).vtbl).GetTextExt)(this as *mut c_void, ec, range, rc, clipped)
    }

    pub unsafe fn get_wnd(this: *mut Self, hwnd: *mut HWND) -> HRESULT {
        ((*(*this).vtbl).GetWnd)(this as *mut c_void, hwnd)
    }
}

#[repr(C)]
pub struct ITfRangeVtbl {
    pub base: IUnknownVtbl,
    pub GetText:
        unsafe extern "system" fn(*mut c_void, DWORD, DWORD, *mut u16, ULONG, *mut ULONG) -> HRESULT,
    pub SetText:
        unsafe extern "system" fn(*mut c_void, DWORD, DWORD, *const u16, LONG) -> HRESULT,
    pub GetFormattedText: usize,
    pub GetEmbedded: usize,
    pub InsertEmbedded: usize,
    pub ShiftStart:
        unsafe extern "system" fn(*mut c_void, DWORD, LONG, *mut LONG, *const c_void) -> HRESULT,
    pub ShiftEnd:
        unsafe extern "system" fn(*mut c_void, DWORD, LONG, *mut LONG, *const c_void) -> HRESULT,
    pub ShiftStartToRange: usize,
    pub ShiftEndToRange: usize,
    pub ShiftStartRegion: usize,
    pub ShiftEndRegion: usize,
    pub IsEmpty: unsafe extern "system" fn(*mut c_void, DWORD, *mut BOOL) -> HRESULT,
    pub Collapse: unsafe extern "system" fn(*mut c_void, DWORD, i32) -> HRESULT,
    pub IsEqualStart: usize,
    pub IsEqualEnd: usize,
    pub CompareStart: usize,
    pub CompareEnd: usize,
    pub AdjustForInsert: usize,
    pub GetGravity: usize,
    pub SetGravity: usize,
    pub Clone: unsafe extern "system" fn(*mut c_void, *mut *mut ITfRange) -> HRESULT,
    pub GetContext: usize,
}

#[repr(C)]
pub struct ITfRange {
    pub vtbl: *const ITfRangeVtbl,
}

impl ITfRange {
    pub unsafe fn get_text(
        this: *mut Self,
        ec: DWORD,
        flags: DWORD,
        buf: *mut u16,
        max: ULONG,
        got: *mut ULONG,
    ) -> HRESULT {
        ((*(*this).vtbl).GetText)(this as *mut c_void, ec, flags, buf, max, got)
    }

    pub unsafe fn set_text(
        this: *mut Self,
        ec: DWORD,
        flags: DWORD,
        text: *const u16,
        cch: LONG,
    ) -> HRESULT {
        ((*(*this).vtbl).SetText)(this as *mut c_void, ec, flags, text, cch)
    }

    pub unsafe fn shift_start(
        this: *mut Self,
        ec: DWORD,
        cch_req: LONG,
        cch: *mut LONG,
        halt: *const c_void,
    ) -> HRESULT {
        ((*(*this).vtbl).ShiftStart)(this as *mut c_void, ec, cch_req, cch, halt)
    }

    pub unsafe fn shift_end(
        this: *mut Self,
        ec: DWORD,
        cch_req: LONG,
        cch: *mut LONG,
        halt: *const c_void,
    ) -> HRESULT {
        ((*(*this).vtbl).ShiftEnd)(this as *mut c_void, ec, cch_req, cch, halt)
    }

    pub unsafe fn is_empty(this: *mut Self, ec: DWORD, empty: *mut BOOL) -> HRESULT {
        ((*(*this).vtbl).IsEmpty)(this as *mut c_void, ec, empty)
    }

    pub unsafe fn collapse(this: *mut Self, ec: DWORD, pos: i32) -> HRESULT {
        ((*(*this).vtbl).Collapse)(this as *mut c_void, ec, pos)
    }

    pub unsafe fn clone_range(this: *mut Self, out: *mut *mut ITfRange) -> HRESULT {
        ((*(*this).vtbl).Clone)(this as *mut c_void, out)
    }
}

#[repr(C)]
pub struct ITfCompositionVtbl {
    pub base: IUnknownVtbl,
    pub GetRange: unsafe extern "system" fn(*mut c_void, *mut *mut ITfRange) -> HRESULT,
    pub ShiftStart: usize,
    pub ShiftEnd: usize,
    pub EndComposition: unsafe extern "system" fn(*mut c_void, DWORD) -> HRESULT,
}

#[repr(C)]
pub struct ITfComposition {
    pub vtbl: *const ITfCompositionVtbl,
}

impl ITfComposition {
    pub unsafe fn get_range(this: *mut Self, out: *mut *mut ITfRange) -> HRESULT {
        ((*(*this).vtbl).GetRange)(this as *mut c_void, out)
    }

    pub unsafe fn end_composition(this: *mut Self, ec: DWORD) -> HRESULT {
        ((*(*this).vtbl).EndComposition)(this as *mut c_void, ec)
    }
}

#[repr(C)]
pub struct ITfContextCompositionVtbl {
    pub base: IUnknownVtbl,
    pub StartComposition: unsafe extern "system" fn(
        *mut c_void,
        DWORD,
        *mut ITfRange,
        *mut c_void,
        *mut *mut ITfComposition,
    ) -> HRESULT,
}

#[repr(C)]
pub struct ITfContextComposition {
    pub vtbl: *const ITfContextCompositionVtbl,
}

impl ITfContextComposition {
    pub unsafe fn start_composition(
        this: *mut Self,
        ec: DWORD,
        range: *mut ITfRange,
        sink: *mut c_void,
        out: *mut *mut ITfComposition,
    ) -> HRESULT {
        ((*(*this).vtbl).StartComposition)(this as *mut c_void, ec, range, sink, out)
    }
}

#[repr(C)]
pub struct ITfInsertAtSelectionVtbl {
    pub base: IUnknownVtbl,
    pub InsertTextAtSelection: unsafe extern "system" fn(
        *mut c_void,
        DWORD,
        DWORD,
        *const u16,
        LONG,
        *mut *mut ITfRange,
    ) -> HRESULT,
}

#[repr(C)]
pub struct ITfInsertAtSelection {
    pub vtbl: *const ITfInsertAtSelectionVtbl,
}

impl ITfInsertAtSelection {
    pub unsafe fn insert_text_at_selection(
        this: *mut Self,
        ec: DWORD,
        flags: DWORD,
        text: *const u16,
        cch: LONG,
        out: *mut *mut ITfRange,
    ) -> HRESULT {
        ((*(*this).vtbl).InsertTextAtSelection)(this as *mut c_void, ec, flags, text, cch, out)
    }
}

#[repr(C)]
pub struct ITfReadOnlyPropertyVtbl {
    pub base: IUnknownVtbl,
    pub GetType: usize,
    pub EnumRanges: usize,
    pub GetValue:
        unsafe extern "system" fn(*mut c_void, DWORD, *mut ITfRange, *mut Variant) -> HRESULT,
    pub GetContext: usize,
}

#[repr(C)]
pub struct ITfReadOnlyProperty {
    pub vtbl: *const ITfReadOnlyPropertyVtbl,
}

impl ITfReadOnlyProperty {
    pub unsafe fn get_value(
        this: *mut Self,
        ec: DWORD,
        range: *mut ITfRange,
        var: *mut Variant,
    ) -> HRESULT {
        ((*(*this).vtbl).GetValue)(this as *mut c_void, ec, range, var)
    }
}

#[repr(C)]
pub struct ITfPropertyVtbl {
    pub base: ITfReadOnlyPropertyVtbl,
    pub FindRange: usize,
    pub SetValueStore: usize,
    pub SetValue:
        unsafe extern "system" fn(*mut c_void, DWORD, *mut ITfRange, *const Variant) -> HRESULT,
    pub Clear: unsafe extern "system" fn(*mut c_void, DWORD, *mut ITfRange) -> HRESULT,
}

#[repr(C)]
pub struct ITfProperty {
    pub vtbl: *const ITfPropertyVtbl,
}

impl ITfProperty {
    pub unsafe fn set_value(
        this: *mut Self,
        ec: DWORD,
        range: *mut ITfRange,
        var: &Variant,
    ) -> HRESULT {
        ((*(*this).vtbl).SetValue)(this as *mut c_void, ec, range, var)
    }

    pub unsafe fn clear(this: *mut Self, ec: DWORD, range: *mut ITfRange) -> HRESULT {
        ((*(*this).vtbl).Clear)(this as *mut c_void, ec, range)
    }
}

#[repr(C)]
pub struct ITfInputScopeVtbl {
    pub base: IUnknownVtbl,
    pub GetInputScopes: unsafe extern "system" fn(*mut c_void, *mut *mut i32, *mut UINT) -> HRESULT,
}

#[repr(C)]
pub struct ITfInputScope {
    pub vtbl: *const ITfInputScopeVtbl,
}

impl ITfInputScope {
    pub unsafe fn get_input_scopes(
        this: *mut Self,
        scopes: *mut *mut i32,
        count: *mut UINT,
    ) -> HRESULT {
        ((*(*this).vtbl).GetInputScopes)(this as *mut c_void, scopes, count)
    }
}

// --- Direct2D / DirectWrite / WIC (sebtype.dll only) ---

#[cfg(feature = "full")]
pub mod d2d {
    use super::*;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct D2D1ColorF {
        pub r: f32,
        pub g: f32,
        pub b: f32,
        pub a: f32,
    }

    impl D2D1ColorF {
        pub const fn from_rgb(rgb: u32, alpha: f32) -> Self {
            Self {
                r: ((rgb >> 16) & 0xff) as f32 / 255.0,
                g: ((rgb >> 8) & 0xff) as f32 / 255.0,
                b: (rgb & 0xff) as f32 / 255.0,
                a: alpha,
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct D2D1Point2F {
        pub x: f32,
        pub y: f32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct D2D1RectF {
        pub left: f32,
        pub top: f32,
        pub right: f32,
        pub bottom: f32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct D2D1RoundedRect {
        pub rect: D2D1RectF,
        pub radius_x: f32,
        pub radius_y: f32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct D2D1PixelFormat {
        pub format: i32,
        pub alpha_mode: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct D2D1RenderTargetProperties {
        pub r#type: i32,
        pub pixel_format: D2D1PixelFormat,
        pub dpi_x: f32,
        pub dpi_y: f32,
        pub usage: u32,
        pub min_level: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct D2D1StrokeStyleProperties {
        pub start_cap: i32,
        pub end_cap: i32,
        pub dash_cap: i32,
        pub line_join: i32,
        pub miter_limit: f32,
        pub dash_style: i32,
        pub dash_offset: f32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct DWriteTextMetrics {
        pub left: f32,
        pub top: f32,
        pub width: f32,
        pub width_including_trailing_whitespace: f32,
        pub height: f32,
        pub layout_width: f32,
        pub layout_height: f32,
        pub max_bidi_reordering_depth: u32,
        pub line_count: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct DWriteClusterMetrics {
        pub width: f32,
        pub length: u16,
        pub bitfield: u16,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct DWriteTrimming {
        pub granularity: i32,
        pub delimiter: u32,
        pub delimiter_count: u32,
    }

    // ID2D1Factory vtable (verified against windows-0.62.2):
    // 0..3 IUnknown, 3 ReloadSystemMetrics, 4 GetDesktopDpi, 5..10 Create*Geometry,
    // 11 CreateStrokeStyle, 12 CreateDrawingStateBlock, 13 CreateWicBitmapRT,
    // 14 CreateHwndRT, 15 CreateDxgiSurfaceRT, 16 CreateDCRenderTarget
    #[repr(C)]
    pub struct ID2D1FactoryVtbl {
        pub base: IUnknownVtbl,
        pub ReloadSystemMetrics: usize,
        pub GetDesktopDpi: usize,
        pub CreateRectangleGeometry: usize,
        pub CreateRoundedRectangleGeometry: usize,
        pub CreateEllipseGeometry: usize,
        pub CreateGeometryGroup: usize,
        pub CreateTransformedGeometry: usize,
        pub CreatePathGeometry: usize,
        pub CreateStrokeStyle: unsafe extern "system" fn(
            *mut c_void,
            *const D2D1StrokeStyleProperties,
            *const f32,
            u32,
            *mut *mut ID2D1StrokeStyle,
        ) -> HRESULT,
        pub CreateDrawingStateBlock: usize,
        pub CreateWicBitmapRenderTarget: usize,
        pub CreateHwndRenderTarget: usize,
        pub CreateDxgiSurfaceRenderTarget: usize,
        pub CreateDCRenderTarget: unsafe extern "system" fn(
            *mut c_void,
            *const D2D1RenderTargetProperties,
            *mut *mut ID2D1DCRenderTarget,
        ) -> HRESULT,
    }

    #[repr(C)]
    pub struct ID2D1Factory {
        pub vtbl: *const ID2D1FactoryVtbl,
    }

    impl ID2D1Factory {
        pub unsafe fn create_stroke_style(
            this: *mut Self,
            props: &D2D1StrokeStyleProperties,
            out: *mut *mut ID2D1StrokeStyle,
        ) -> HRESULT {
            ((*(*this).vtbl).CreateStrokeStyle)(this as *mut c_void, props, std::ptr::null(), 0, out)
        }

        pub unsafe fn create_dc_render_target(
            this: *mut Self,
            props: &D2D1RenderTargetProperties,
            out: *mut *mut ID2D1DCRenderTarget,
        ) -> HRESULT {
            ((*(*this).vtbl).CreateDCRenderTarget)(this as *mut c_void, props, out)
        }
    }

    #[repr(C)]
    pub struct ID2D1ResourceVtbl {
        pub base: IUnknownVtbl,
        pub GetFactory: usize,
    }

    #[repr(C)]
    pub struct ID2D1RenderTargetVtbl {
        pub base: ID2D1ResourceVtbl,
        // 4..14 Create*
        pub CreateBitmap: usize, // 4
        pub CreateBitmapFromWicBitmap: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const c_void,
            *mut *mut ID2D1Bitmap,
        ) -> HRESULT, // 5
        pub CreateSharedBitmap: usize,           // 6
        pub CreateBitmapBrush: usize,            // 7
        pub CreateSolidColorBrush: unsafe extern "system" fn(
            *mut c_void,
            *const D2D1ColorF,
            *const c_void,
            *mut *mut ID2D1SolidColorBrush,
        ) -> HRESULT, // 8
        pub CreateGradientStopCollection: usize, // 9
        pub CreateLinearGradientBrush: usize,    // 10
        pub CreateRadialGradientBrush: usize,    // 11
        pub CreateCompatibleRenderTarget: usize, // 12
        pub CreateLayer: usize,                  // 13
        pub CreateMesh: usize,                   // 14
        // 15..29 Draw/Fill
        pub DrawLine: unsafe extern "system" fn(
            *mut c_void,
            D2D1Point2F,
            D2D1Point2F,
            *mut c_void,
            f32,
            *mut ID2D1StrokeStyle,
        ), // 15
        pub DrawRectangle: usize,                // 16
        pub FillRectangle: unsafe extern "system" fn(*mut c_void, *const D2D1RectF, *mut c_void), // 17
        pub DrawRoundedRectangle: unsafe extern "system" fn(
            *mut c_void,
            *const D2D1RoundedRect,
            *mut c_void,
            f32,
            *mut ID2D1StrokeStyle,
        ), // 18
        pub FillRoundedRectangle:
            unsafe extern "system" fn(*mut c_void, *const D2D1RoundedRect, *mut c_void), // 19
        pub DrawEllipse: usize,                  // 20
        pub FillEllipse: usize,                  // 21
        pub DrawGeometry: usize,                 // 22
        pub FillGeometry: usize,                 // 23
        pub FillMesh: usize,                     // 24
        pub FillOpacityMask: usize,              // 25
        pub DrawBitmap: unsafe extern "system" fn(
            *mut c_void,
            *mut ID2D1Bitmap,
            *const D2D1RectF,
            f32,
            i32,
            *const D2D1RectF,
        ), // 26
        pub DrawText: usize,                     // 27
        pub DrawTextLayout: unsafe extern "system" fn(
            *mut c_void,
            D2D1Point2F,
            *mut IDWriteTextLayout,
            *mut c_void,
            u32,
        ), // 28
        pub DrawGlyphRun: usize,                 // 29
        // 30..48 State/BeginDraw/EndDraw
        pub SetTransform: usize,                 // 30
        pub GetTransform: usize,                 // 31
        pub SetAntialiasMode: usize,             // 32
        pub GetAntialiasMode: usize,             // 33
        pub SetTextAntialiasMode: usize,         // 34
        pub GetTextAntialiasMode: usize,         // 35
        pub SetTextRenderingParams: usize,       // 36
        pub GetTextRenderingParams: usize,       // 37
        pub SetTags: usize,                      // 38
        pub GetTags: usize,                      // 39
        pub PushLayer: usize,                    // 40
        pub PopLayer: usize,                     // 41
        pub Flush: usize,                        // 42
        pub SaveDrawingState: usize,             // 43
        pub RestoreDrawingState: usize,          // 44
        pub PushAxisAlignedClip: usize,          // 45
        pub PopAxisAlignedClip: usize,           // 46
        pub Clear: unsafe extern "system" fn(*mut c_void, *const D2D1ColorF), // 47
        pub BeginDraw: unsafe extern "system" fn(*mut c_void), // 48
        pub EndDraw: unsafe extern "system" fn(*mut c_void, *mut u64, *mut u64) -> HRESULT, // 49
        pub GetPixelFormat: usize,               // 50
        pub SetDpi: usize,                       // 51
        pub GetDpi: usize,                       // 52
        pub GetSize: usize,                      // 53
        pub GetPixelSize: usize,                 // 54
        pub GetMaximumBitmapSize: usize,         // 55
        pub IsSupported: usize,                  // 56
    }

    #[repr(C)]
    pub struct ID2D1DCRenderTargetVtbl {
        pub base: ID2D1RenderTargetVtbl,
        pub BindDC: unsafe extern "system" fn(*mut c_void, HDC, *const Rect) -> HRESULT, // 57
    }

    // Compile-time vtable slot verification for ID2D1DCRenderTarget::BindDC (slot 57).
    const _: () = assert!(
        std::mem::offset_of!(ID2D1DCRenderTargetVtbl, BindDC) == 57 * std::mem::size_of::<usize>()
    );

    #[repr(C)]
    pub struct ID2D1DCRenderTarget {
        pub vtbl: *const ID2D1DCRenderTargetVtbl,
    }

    impl ID2D1DCRenderTarget {
        pub unsafe fn bind_dc(this: *mut Self, hdc: HDC, rect: &Rect) -> HRESULT {
            ((*(*this).vtbl).BindDC)(this as *mut c_void, hdc, rect)
        }

        pub unsafe fn create_bitmap_from_wic_bitmap(
            this: *mut Self,
            wic_source: *mut c_void,
            out: *mut *mut ID2D1Bitmap,
        ) -> HRESULT {
            ((*(*this).vtbl).base.CreateBitmapFromWicBitmap)(
                this as *mut c_void,
                wic_source,
                std::ptr::null(),
                out,
            )
        }

        pub unsafe fn create_solid_color_brush(
            this: *mut Self,
            color: &D2D1ColorF,
            out: *mut *mut ID2D1SolidColorBrush,
        ) -> HRESULT {
            ((*(*this).vtbl).base.CreateSolidColorBrush)(
                this as *mut c_void,
                color,
                std::ptr::null(),
                out,
            )
        }

        pub unsafe fn begin_draw(this: *mut Self) {
            ((*(*this).vtbl).base.BeginDraw)(this as *mut c_void);
        }

        pub unsafe fn end_draw(this: *mut Self) -> HRESULT {
            ((*(*this).vtbl).base.EndDraw)(
                this as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        }

        pub unsafe fn clear(this: *mut Self, color: &D2D1ColorF) {
            ((*(*this).vtbl).base.Clear)(this as *mut c_void, color);
        }

        pub unsafe fn fill_rectangle(
            this: *mut Self,
            rect: &D2D1RectF,
            brush: *mut ID2D1SolidColorBrush,
        ) {
            ((*(*this).vtbl).base.FillRectangle)(this as *mut c_void, rect, brush as *mut c_void);
        }

        pub unsafe fn fill_rounded_rectangle(
            this: *mut Self,
            rect: &D2D1RoundedRect,
            brush: *mut ID2D1SolidColorBrush,
        ) {
            ((*(*this).vtbl).base.FillRoundedRectangle)(
                this as *mut c_void,
                rect,
                brush as *mut c_void,
            );
        }

        pub unsafe fn draw_rounded_rectangle(
            this: *mut Self,
            rect: &D2D1RoundedRect,
            brush: *mut ID2D1SolidColorBrush,
            stroke_width: f32,
            stroke_style: *mut ID2D1StrokeStyle,
        ) {
            ((*(*this).vtbl).base.DrawRoundedRectangle)(
                this as *mut c_void,
                rect,
                brush as *mut c_void,
                stroke_width,
                stroke_style,
            );
        }

        pub unsafe fn draw_line(
            this: *mut Self,
            p0: D2D1Point2F,
            p1: D2D1Point2F,
            brush: *mut ID2D1SolidColorBrush,
            stroke_width: f32,
            stroke_style: *mut ID2D1StrokeStyle,
        ) {
            ((*(*this).vtbl).base.DrawLine)(
                this as *mut c_void,
                p0,
                p1,
                brush as *mut c_void,
                stroke_width,
                stroke_style,
            );
        }

        pub unsafe fn draw_bitmap(
            this: *mut Self,
            bitmap: *mut ID2D1Bitmap,
            dest: &D2D1RectF,
            opacity: f32,
            interpolation: i32,
        ) {
            ((*(*this).vtbl).base.DrawBitmap)(
                this as *mut c_void,
                bitmap,
                dest,
                opacity,
                interpolation,
                std::ptr::null(),
            );
        }

        pub unsafe fn draw_text_layout(
            this: *mut Self,
            origin: D2D1Point2F,
            layout: *mut IDWriteTextLayout,
            brush: *mut ID2D1SolidColorBrush,
            options: u32,
        ) {
            ((*(*this).vtbl).base.DrawTextLayout)(
                this as *mut c_void,
                origin,
                layout,
                brush as *mut c_void,
                options,
            );
        }
    }

    #[repr(C)]
    pub struct ID2D1BrushVtbl {
        pub base: ID2D1ResourceVtbl,
        pub SetOpacity: usize,
        pub SetTransform: usize,
        pub GetOpacity: usize,
        pub GetTransform: usize,
    }

    #[repr(C)]
    pub struct ID2D1SolidColorBrushVtbl {
        pub base: ID2D1BrushVtbl,
        pub SetColor: unsafe extern "system" fn(*mut c_void, *const D2D1ColorF),
        pub GetColor: usize,
    }

    #[repr(C)]
    pub struct ID2D1SolidColorBrush {
        pub vtbl: *const ID2D1SolidColorBrushVtbl,
    }

    impl ID2D1SolidColorBrush {
        pub unsafe fn set_color(this: *mut Self, color: &D2D1ColorF) {
            ((*(*this).vtbl).SetColor)(this as *mut c_void, color);
        }
    }

    #[repr(C)]
    pub struct ID2D1StrokeStyle {
        pub vtbl: *const IUnknownVtbl,
    }

    #[repr(C)]
    pub struct ID2D1Bitmap {
        pub vtbl: *const IUnknownVtbl,
    }

    // --- DirectWrite ---

    #[repr(C)]
    pub struct IDWriteFactoryVtbl {
        pub base: IUnknownVtbl,
        pub GetSystemFontCollection: usize,          // 3
        pub CreateCustomFontCollection: usize,       // 4
        pub RegisterFontCollectionLoader: usize,     // 5
        pub UnregisterFontCollectionLoader: usize,   // 6
        pub CreateFontFileReference: usize,          // 7
        pub CreateCustomFontFileReference: usize,    // 8
        pub CreateFontFace: usize,                   // 9
        pub CreateRenderingParams: usize,            // 10
        pub CreateMonitorRenderingParams: usize,     // 11
        pub CreateCustomRenderingParams: usize,      // 12
        pub RegisterFontFileLoader: usize,           // 13
        pub UnregisterFontFileLoader: usize,         // 14
        pub CreateTextFormat: unsafe extern "system" fn(
            *mut c_void,
            *const u16,
            *mut c_void,
            i32,
            i32,
            i32,
            f32,
            *const u16,
            *mut *mut IDWriteTextFormat,
        ) -> HRESULT, // 15
        pub CreateTypography: usize,                 // 16
        pub GetGdiInterop: usize,                    // 17
        pub CreateTextLayout: unsafe extern "system" fn(
            *mut c_void,
            *const u16,
            u32,
            *mut IDWriteTextFormat,
            f32,
            f32,
            *mut *mut IDWriteTextLayout,
        ) -> HRESULT, // 18
        pub CreateGdiCompatibleTextLayout: usize,    // 19
        pub CreateEllipsisTrimmingSign: unsafe extern "system" fn(
            *mut c_void,
            *mut IDWriteTextFormat,
            *mut *mut c_void,
        ) -> HRESULT, // 20
    }

    #[repr(C)]
    pub struct IDWriteFactory {
        pub vtbl: *const IDWriteFactoryVtbl,
    }

    impl IDWriteFactory {
        #[allow(clippy::too_many_arguments)]
        pub unsafe fn create_text_format(
            this: *mut Self,
            font_family: *const u16,
            font_collection: *mut c_void,
            weight: i32,
            style: i32,
            stretch: i32,
            font_size: f32,
            locale: *const u16,
            out: *mut *mut IDWriteTextFormat,
        ) -> HRESULT {
            ((*(*this).vtbl).CreateTextFormat)(
                this as *mut c_void,
                font_family,
                font_collection,
                weight,
                style,
                stretch,
                font_size,
                locale,
                out,
            )
        }

        pub unsafe fn create_text_layout(
            this: *mut Self,
            text: *const u16,
            len: u32,
            format: *mut IDWriteTextFormat,
            max_width: f32,
            max_height: f32,
            out: *mut *mut IDWriteTextLayout,
        ) -> HRESULT {
            ((*(*this).vtbl).CreateTextLayout)(
                this as *mut c_void,
                text,
                len,
                format,
                max_width,
                max_height,
                out,
            )
        }

        pub unsafe fn create_ellipsis_trimming_sign(
            this: *mut Self,
            format: *mut IDWriteTextFormat,
            out: *mut *mut c_void,
        ) -> HRESULT {
            ((*(*this).vtbl).CreateEllipsisTrimmingSign)(this as *mut c_void, format, out)
        }
    }

    #[repr(C)]
    pub struct IDWriteTextFormatVtbl {
        pub base: IUnknownVtbl,
        pub SetTextAlignment: usize,            // 3
        pub SetParagraphAlignment: usize,       // 4
        pub SetWordWrapping: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT, // 5
        pub SetReadingDirection: usize,         // 6
        pub SetFlowDirection: usize,            // 7
        pub SetIncrementalTabStop: usize,       // 8
        pub SetTrimming:
            unsafe extern "system" fn(*mut c_void, *const DWriteTrimming, *mut c_void) -> HRESULT, // 9
        pub SetLineSpacing: usize,              // 10
        pub GetTextAlignment: usize,            // 11
        pub GetParagraphAlignment: usize,       // 12
        pub GetWordWrapping: usize,             // 13
        pub GetReadingDirection: usize,         // 14
        pub GetFlowDirection: usize,            // 15
        pub GetIncrementalTabStop: usize,       // 16
        pub GetTrimming: usize,                 // 17
        pub GetLineSpacing: usize,              // 18
        pub GetFontCollection: usize,           // 19
        pub GetFontFamilyNameLength: usize,     // 20
        pub GetFontFamilyName: usize,           // 21
        pub GetFontWeight: usize,               // 22
        pub GetFontStyle: usize,                // 23
        pub GetFontStretch: usize,              // 24
        pub GetFontSize: usize,                 // 25
        pub GetLocaleNameLength: usize,         // 26
        pub GetLocaleName: usize,               // 27
    }

    #[repr(C)]
    pub struct IDWriteTextFormat {
        pub vtbl: *const IDWriteTextFormatVtbl,
    }

    impl IDWriteTextFormat {
        pub unsafe fn set_word_wrapping(this: *mut Self, wrapping: i32) -> HRESULT {
            ((*(*this).vtbl).SetWordWrapping)(this as *mut c_void, wrapping)
        }
    }

    #[repr(C)]
    pub struct IDWriteTextLayoutVtbl {
        pub base: IDWriteTextFormatVtbl,
        // 28..58 (31 methods before GetMetrics!)
        pub SetMaxWidth: usize,            // 28
        pub SetMaxHeight: usize,           // 29
        pub SetFontCollection: usize,      // 30
        pub SetFontFamilyName: usize,      // 31
        pub SetFontWeight: usize,          // 32
        pub SetFontStyle: usize,           // 33
        pub SetFontStretch: usize,         // 34
        pub SetFontSize: usize,            // 35
        pub SetUnderline: usize,           // 36
        pub SetStrikethrough: usize,       // 37
        pub SetDrawingEffect: usize,       // 38
        pub SetInlineObject: usize,        // 39
        pub SetTypography: usize,          // 40
        pub SetLocaleName: usize,          // 41
        pub GetMaxWidth: usize,            // 42
        pub GetMaxHeight: usize,           // 43
        pub GetFontCollection: usize,      // 44
        pub GetFontFamilyNameLength: usize,// 45
        pub GetFontFamilyName: usize,      // 46
        pub GetFontWeight: usize,          // 47
        pub GetFontStyle: usize,           // 48
        pub GetFontStretch: usize,         // 49
        pub GetFontSize: usize,            // 50
        pub GetUnderline: usize,           // 51
        pub GetStrikethrough: usize,       // 52
        pub GetDrawingEffect: usize,       // 53
        pub GetInlineObject: usize,        // 54
        pub GetTypography: usize,          // 55
        pub GetLocaleNameLength: usize,    // 56
        pub GetLocaleName: usize,          // 57
        pub Draw: usize,                   // 58
        pub GetLineMetrics: usize,         // 59
        pub GetMetrics:
            unsafe extern "system" fn(*mut c_void, *mut DWriteTextMetrics) -> HRESULT, // 60
        pub GetOverhangMetrics: usize,     // 61
        pub GetClusterMetrics: unsafe extern "system" fn(
            *mut c_void,
            *mut DWriteClusterMetrics,
            u32,
            *mut u32,
        ) -> HRESULT, // 62
    }

    const _: () = assert!(
        std::mem::offset_of!(IDWriteTextLayoutVtbl, GetMetrics) == 60 * std::mem::size_of::<usize>()
    );
    const _: () = assert!(
        std::mem::offset_of!(IDWriteTextLayoutVtbl, GetClusterMetrics)
            == 62 * std::mem::size_of::<usize>()
    );

    #[repr(C)]
    pub struct IDWriteTextLayout {
        pub vtbl: *const IDWriteTextLayoutVtbl,
    }

    impl IDWriteTextLayout {
        pub unsafe fn set_word_wrapping(this: *mut Self, wrapping: i32) -> HRESULT {
            ((*(*this).vtbl).base.SetWordWrapping)(this as *mut c_void, wrapping)
        }

        pub unsafe fn set_trimming(
            this: *mut Self,
            trimming: &DWriteTrimming,
            sign: *mut c_void,
        ) -> HRESULT {
            ((*(*this).vtbl).base.SetTrimming)(this as *mut c_void, trimming, sign)
        }

        pub unsafe fn get_metrics(this: *mut Self, out: *mut DWriteTextMetrics) -> HRESULT {
            ((*(*this).vtbl).GetMetrics)(this as *mut c_void, out)
        }

        pub unsafe fn get_cluster_metrics(
            this: *mut Self,
            clusters: *mut DWriteClusterMetrics,
            max_count: u32,
            actual_count: *mut u32,
        ) -> HRESULT {
            ((*(*this).vtbl).GetClusterMetrics)(this as *mut c_void, clusters, max_count, actual_count)
        }
    }

    // --- WIC ---

    #[repr(C)]
    pub struct IWICImagingFactoryVtbl {
        pub base: IUnknownVtbl,
        pub CreateDecoderFromFilename: usize, // 3
        pub CreateDecoderFromStream: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const Guid,
            i32,
            *mut *mut IWICBitmapDecoder,
        ) -> HRESULT, // 4
        pub CreateDecoderFromFileHandle: usize, // 5
        pub CreateComponentInfo: usize,         // 6
        pub CreateDecoder: usize,               // 7
        pub CreateEncoder: usize,               // 8
        pub CreatePalette: usize,               // 9
        pub CreateFormatConverter:
            unsafe extern "system" fn(*mut c_void, *mut *mut IWICFormatConverter) -> HRESULT, // 10
    }

    #[repr(C)]
    pub struct IWICImagingFactory {
        pub vtbl: *const IWICImagingFactoryVtbl,
    }

    impl IWICImagingFactory {
        pub unsafe fn create_decoder_from_stream(
            this: *mut Self,
            stream: *mut c_void,
            options: i32,
            out: *mut *mut IWICBitmapDecoder,
        ) -> HRESULT {
            ((*(*this).vtbl).CreateDecoderFromStream)(
                this as *mut c_void,
                stream,
                std::ptr::null(),
                options,
                out,
            )
        }

        pub unsafe fn create_format_converter(
            this: *mut Self,
            out: *mut *mut IWICFormatConverter,
        ) -> HRESULT {
            ((*(*this).vtbl).CreateFormatConverter)(this as *mut c_void, out)
        }
    }

    #[repr(C)]
    pub struct IWICBitmapDecoderVtbl {
        pub base: IUnknownVtbl,
        pub QueryCapability: usize,        // 3
        pub Initialize: usize,             // 4
        pub GetContainerFormat: usize,     // 5
        pub GetDecoderInfo: usize,         // 6
        pub CopyPalette: usize,            // 7
        pub GetMetadataQueryReader: usize, // 8
        pub GetPreview: usize,             // 9
        pub GetColorContexts: usize,       // 10
        pub GetThumbnail: usize,           // 11
        pub GetFrameCount: usize,          // 12
        pub GetFrame:
            unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT, // 13
    }

    #[repr(C)]
    pub struct IWICBitmapDecoder {
        pub vtbl: *const IWICBitmapDecoderVtbl,
    }

    impl IWICBitmapDecoder {
        pub unsafe fn get_frame(this: *mut Self, index: u32, out: *mut *mut c_void) -> HRESULT {
            ((*(*this).vtbl).GetFrame)(this as *mut c_void, index, out)
        }
    }

    #[repr(C)]
    pub struct IWICBitmapSourceVtbl {
        pub base: IUnknownVtbl,
        pub GetSize: usize,        // 3
        pub GetPixelFormat: usize, // 4
        pub GetResolution: usize,  // 5
        pub CopyPalette: usize,    // 6
        pub CopyPixels: usize,     // 7
    }

    #[repr(C)]
    pub struct IWICFormatConverterVtbl {
        pub base: IWICBitmapSourceVtbl,
        pub Initialize: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const Guid,
            i32,
            *mut c_void,
            f64,
            i32,
        ) -> HRESULT, // 8
    }

    #[repr(C)]
    pub struct IWICFormatConverter {
        pub vtbl: *const IWICFormatConverterVtbl,
    }

    impl IWICFormatConverter {
        pub unsafe fn initialize(
            this: *mut Self,
            source: *mut c_void,
            dst_format: &Guid,
            dither: i32,
            palette: *mut c_void,
            alpha_threshold: f64,
            palette_translate: i32,
        ) -> HRESULT {
            ((*(*this).vtbl).Initialize)(
                this as *mut c_void,
                source,
                dst_format,
                dither,
                palette,
                alpha_threshold,
                palette_translate,
            )
        }
    }
}
