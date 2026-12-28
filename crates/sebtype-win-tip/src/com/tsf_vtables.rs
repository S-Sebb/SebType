//! TSF ABI structs and COM interface vtables implemented by SebType.

use std::ffi::c_void;

use super::{
    ITfComposition, ITfContext, ITfDocumentMgr, ITfMenu, ITfRange, ITfThreadMgr, IUnknownVtbl,
};
use crate::guids::Guid;
use crate::win32::*;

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
        // SAFETY: `TfInputProcessorProfile` is a plain `#[repr(C)]` FFI struct of integers,
        // `Guid`s, and nullable raw pointers, so all-zeroes is a valid initialized value.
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
    // Slot order matches msctf.h:
    // OnSetFocus, OnTestKeyDown, OnTestKeyUp, OnKeyDown, OnKeyUp, OnPreservedKey.
    pub OnSetFocus: unsafe extern "system" fn(*mut c_void, BOOL) -> HRESULT,
    pub OnTestKeyDown: unsafe extern "system" fn(
        *mut c_void,
        *mut ITfContext,
        WPARAM,
        LPARAM,
        *mut BOOL,
    ) -> HRESULT,
    pub OnTestKeyUp: unsafe extern "system" fn(
        *mut c_void,
        *mut ITfContext,
        WPARAM,
        LPARAM,
        *mut BOOL,
    ) -> HRESULT,
    pub OnKeyDown: unsafe extern "system" fn(
        *mut c_void,
        *mut ITfContext,
        WPARAM,
        LPARAM,
        *mut BOOL,
    ) -> HRESULT,
    pub OnKeyUp: unsafe extern "system" fn(
        *mut c_void,
        *mut ITfContext,
        WPARAM,
        LPARAM,
        *mut BOOL,
    ) -> HRESULT,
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
    pub GetAttributeInfo:
        unsafe extern "system" fn(*mut c_void, *mut TfDisplayAttribute) -> HRESULT,
    pub SetAttributeInfo:
        unsafe extern "system" fn(*mut c_void, *const TfDisplayAttribute) -> HRESULT,
    pub Reset: unsafe extern "system" fn(*mut c_void) -> HRESULT,
}

#[repr(C)]
pub struct IEnumTfDisplayAttributeInfoVtbl {
    pub base: IUnknownVtbl,
    pub Clone: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    pub Next:
        unsafe extern "system" fn(*mut c_void, ULONG, *mut *mut c_void, *mut ULONG) -> HRESULT,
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

#[repr(C)]
pub struct ITfUIElementVtbl {
    pub base: IUnknownVtbl,
    pub GetDescription: unsafe extern "system" fn(*mut c_void, *mut BSTR) -> HRESULT,
    pub GetGUID: unsafe extern "system" fn(*mut c_void, *mut Guid) -> HRESULT,
    pub Show: unsafe extern "system" fn(*mut c_void, BOOL) -> HRESULT,
    pub IsShown: unsafe extern "system" fn(*mut c_void, *mut BOOL) -> HRESULT,
}

#[repr(C)]
pub struct ITfCandidateListUIElementVtbl {
    pub base: ITfUIElementVtbl,
    pub GetUpdatedFlags: unsafe extern "system" fn(*mut c_void, *mut DWORD) -> HRESULT,
    pub GetDocumentMgr: unsafe extern "system" fn(*mut c_void, *mut *mut ITfDocumentMgr) -> HRESULT,
    pub GetCount: unsafe extern "system" fn(*mut c_void, *mut UINT) -> HRESULT,
    pub GetSelection: unsafe extern "system" fn(*mut c_void, *mut UINT) -> HRESULT,
    pub GetString: unsafe extern "system" fn(*mut c_void, UINT, *mut BSTR) -> HRESULT,
    pub GetPageIndex: unsafe extern "system" fn(*mut c_void, *mut UINT, UINT, *mut UINT) -> HRESULT,
    pub SetPageIndex: unsafe extern "system" fn(*mut c_void, *mut UINT, UINT) -> HRESULT,
    pub GetCurrentPage: unsafe extern "system" fn(*mut c_void, *mut UINT) -> HRESULT,
}
