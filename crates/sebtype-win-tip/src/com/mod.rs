//! COM, TSF, Direct2D, DirectWrite, and WIC vtable definitions and call helpers.
//!
//! Every vtable slot index, signature, and struct layout matches the Windows SDK
//! ABI for both x64 (`x86_64-pc-windows-msvc`) and x86 (`i686-pc-windows-msvc`).

#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::ffi::c_void;

use crate::guids::Guid;
use crate::win32::*;

mod tsf_client;
mod tsf_vtables;

#[cfg(feature = "full")]
pub mod d2d;

pub use tsf_client::*;
pub use tsf_vtables::*;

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
