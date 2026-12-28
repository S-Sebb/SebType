//! TSF COM client interfaces invoked by SebType.

use std::ffi::c_void;

use super::{ITfSourceVtbl, IUnknownVtbl, TfInputProcessorProfile, TfSelection};
use crate::guids::Guid;
use crate::win32::*;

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
    pub EnumProfiles: unsafe extern "system" fn(
        *mut c_void,
        LANGID,
        *mut *mut IEnumTfInputProcessorProfiles,
    ) -> HRESULT,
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
    pub GetActiveProfile: unsafe extern "system" fn(
        *mut c_void,
        *const Guid,
        *mut TfInputProcessorProfile,
    ) -> HRESULT,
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
    pub GetSelection: unsafe extern "system" fn(
        *mut c_void,
        DWORD,
        ULONG,
        ULONG,
        *mut TfSelection,
        *mut ULONG,
    ) -> HRESULT,
    pub SetSelection:
        unsafe extern "system" fn(*mut c_void, DWORD, ULONG, *const TfSelection) -> HRESULT,
    pub GetStart: usize,
    pub GetEnd: usize,
    pub GetActiveView: unsafe extern "system" fn(*mut c_void, *mut *mut ITfContextView) -> HRESULT,
    pub EnumViews: usize,
    pub GetStatus: usize,
    pub GetProperty:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut ITfProperty) -> HRESULT,
    pub GetAppProperty: unsafe extern "system" fn(
        *mut c_void,
        *const Guid,
        *mut *mut ITfReadOnlyProperty,
    ) -> HRESULT,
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
    pub GetTextExt: unsafe extern "system" fn(
        *mut c_void,
        DWORD,
        *mut ITfRange,
        *mut Rect,
        *mut BOOL,
    ) -> HRESULT,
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
    pub GetText: unsafe extern "system" fn(
        *mut c_void,
        DWORD,
        DWORD,
        *mut u16,
        ULONG,
        *mut ULONG,
    ) -> HRESULT,
    pub SetText: unsafe extern "system" fn(*mut c_void, DWORD, DWORD, *const u16, LONG) -> HRESULT,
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

#[repr(C)]
pub struct ITfUIElementMgrVtbl {
    pub base: IUnknownVtbl,
    pub BeginUIElement:
        unsafe extern "system" fn(*mut c_void, *mut c_void, *mut BOOL, *mut DWORD) -> HRESULT,
    pub UpdateUIElement: unsafe extern "system" fn(*mut c_void, DWORD) -> HRESULT,
    pub EndUIElement: unsafe extern "system" fn(*mut c_void, DWORD) -> HRESULT,
    pub GetUIElement: unsafe extern "system" fn(*mut c_void, DWORD, *mut *mut c_void) -> HRESULT,
    pub EnumUIElements: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
pub struct ITfUIElementMgr {
    pub vtbl: *const ITfUIElementMgrVtbl,
}

impl ITfUIElementMgr {
    pub unsafe fn begin_ui_element(
        this: *mut Self,
        element: *mut c_void,
        show: *mut BOOL,
        id: *mut DWORD,
    ) -> HRESULT {
        ((*(*this).vtbl).BeginUIElement)(this as *mut c_void, element, show, id)
    }

    pub unsafe fn update_ui_element(this: *mut Self, id: DWORD) -> HRESULT {
        ((*(*this).vtbl).UpdateUIElement)(this as *mut c_void, id)
    }

    pub unsafe fn end_ui_element(this: *mut Self, id: DWORD) -> HRESULT {
        ((*(*this).vtbl).EndUIElement)(this as *mut c_void, id)
    }
}
