// SebType on Windows: an edit session that runs a closure, the only way a text service may
// change or read the app's text. Port of windows/src/tip/edit_session.h. Apache-2.0, SebType.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicI32, Ordering};

use crate::com::{ITfContext, ITfEditSessionVtbl, IUnknownVtbl};
use crate::dll::DLL_REFS;
use crate::guids::{Guid, IID_ITF_EDIT_SESSION, IID_IUNKNOWN};
use crate::win32::*;

type EditFn<'a> = Box<dyn FnOnce(DWORD) -> HRESULT + 'a>;

#[repr(C)]
struct EditSession<'a> {
    vtbl: *const ITfEditSessionVtbl,
    refs: AtomicI32,
    func: RefCell<Option<EditFn<'a>>>,
}

static EDIT_SESSION_VTBL: ITfEditSessionVtbl = ITfEditSessionVtbl {
    base: IUnknownVtbl {
        QueryInterface: es_qi,
        AddRef: es_addref,
        Release: es_release,
    },
    DoEditSession: es_do_edit_session,
};

unsafe extern "system" fn es_qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let id = *riid;
    if id == IID_IUNKNOWN || id == IID_ITF_EDIT_SESSION {
        *out = this;
        es_addref(this);
        S_OK
    } else {
        *out = ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn es_addref(this: *mut c_void) -> ULONG {
    let s = &*(this as *const EditSession<'static>);
    (s.refs.fetch_add(1, Ordering::SeqCst) + 1) as ULONG
}

unsafe extern "system" fn es_release(this: *mut c_void) -> ULONG {
    let s = &*(this as *const EditSession<'static>);
    let prev = s.refs.fetch_sub(1, Ordering::SeqCst);
    let n = prev - 1;
    if n == 0 {
        drop(Box::from_raw(this as *mut EditSession<'static>));
        DLL_REFS.fetch_sub(1, Ordering::SeqCst);
    }
    n as ULONG
}

unsafe extern "system" fn es_do_edit_session(this: *mut c_void, ec: DWORD) -> HRESULT {
    let s = &*(this as *const EditSession<'static>);
    let func = s.func.borrow_mut().take();
    match func {
        Some(f) => f(ec),
        None => S_OK,
    }
}

/// Runs `f` in a **synchronous** `RequestEditSession` (closure may borrow stack locals).
pub unsafe fn edit_session_sync<F>(
    context: *mut ITfContext,
    client_id: DWORD,
    lock: DWORD,
    f: F,
) -> HRESULT
where
    F: FnOnce(DWORD) -> HRESULT,
{
    let boxed: EditFn<'_> = Box::new(f);
    // SAFETY: TF_ES_SYNC guarantees DoEditSession either executes before RequestEditSession
    // returns or never executes at all (the closure is taken/dropped before we return).
    let erased: EditFn<'static> = std::mem::transmute(boxed);
    DLL_REFS.fetch_add(1, Ordering::SeqCst);
    let session = Box::into_raw(Box::new(EditSession {
        vtbl: &EDIT_SESSION_VTBL,
        refs: AtomicI32::new(1),
        func: RefCell::new(Some(erased)),
    }));
    let mut result: HRESULT = E_FAIL;
    let hr = ITfContext::request_edit_session(
        context,
        client_id,
        session as *mut c_void,
        TF_ES_SYNC | lock,
        &mut result,
    );
    // Clear any uninvoked closure before releasing so no dangling borrows could ever survive
    // even if a buggy host held an extra reference to the sync session.
    (*session).func.borrow_mut().take();
    es_release(session as *mut c_void);
    if failed(hr) {
        hr
    } else {
        result
    }
}

/// Runs `f` in a `'static` `RequestEditSession` (either `TF_ES_SYNC` or `TF_ES_ASYNCDONTCARE`).
pub unsafe fn edit_session<F>(
    context: *mut ITfContext,
    client_id: DWORD,
    sync: bool,
    lock: DWORD,
    f: F,
) -> HRESULT
where
    F: FnOnce(DWORD) -> HRESULT + 'static,
{
    DLL_REFS.fetch_add(1, Ordering::SeqCst);
    let session = Box::into_raw(Box::new(EditSession {
        vtbl: &EDIT_SESSION_VTBL,
        refs: AtomicI32::new(1),
        func: RefCell::new(Some(Box::new(f))),
    }));
    let mut result: HRESULT = E_FAIL;
    let flags = if sync { TF_ES_SYNC } else { TF_ES_ASYNCDONTCARE } | lock;
    let hr = ITfContext::request_edit_session(
        context,
        client_id,
        session as *mut c_void,
        flags,
        &mut result,
    );
    es_release(session as *mut c_void);
    if failed(hr) {
        hr
    } else {
        result
    }
}
