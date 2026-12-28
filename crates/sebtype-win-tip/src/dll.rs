//! COM class factory, profile registration, and DLL entrypoints for `sebtype.dll`.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};

use crate::candidate_window::K_WINDOW_CLASS_W;
use crate::com::*;
use crate::guids::*;
use crate::reg_util::*;
use crate::textservice::{TextService, K_REPLAY_WINDOW_CLASS_W};
use crate::win32::*;

static DLL_INSTANCE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
pub(crate) static DLL_REFS: AtomicI32 = AtomicI32::new(0);

pub fn dll_instance() -> HINSTANCE {
    DLL_INSTANCE.load(Ordering::Relaxed)
}

#[repr(C)]
struct Factory {
    vtbl: *const IClassFactoryVtbl,
    refs: AtomicI32,
}

// SAFETY: `Factory` only stores an immutable static vtable pointer and an atomic refcount.
unsafe impl Sync for Factory {}

static FACTORY_VTBL: IClassFactoryVtbl = IClassFactoryVtbl {
    base: IUnknownVtbl {
        QueryInterface: fac_qi,
        AddRef: fac_addref,
        Release: fac_release,
    },
    CreateInstance: fac_create,
    LockServer: fac_lock,
};

static FACTORY: Factory = Factory {
    vtbl: &FACTORY_VTBL,
    refs: AtomicI32::new(0),
};

unsafe extern "system" fn fac_qi(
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
        fac_addref(this);
        S_OK
    } else {
        *out = ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn fac_addref(_this: *mut c_void) -> ULONG {
    DLL_REFS.fetch_add(1, Ordering::SeqCst);
    (FACTORY.refs.fetch_add(1, Ordering::SeqCst) + 1) as ULONG
}

unsafe extern "system" fn fac_release(_this: *mut c_void) -> ULONG {
    DLL_REFS.fetch_sub(1, Ordering::SeqCst);
    (FACTORY.refs.fetch_sub(1, Ordering::SeqCst) - 1) as ULONG
}

unsafe extern "system" fn fac_create(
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
    let svc = TextService::new_com();
    let hr = (*svc).query_interface(riid, out);
    (*svc).release();
    hr
}

unsafe extern "system" fn fac_lock(_this: *mut c_void, lock: BOOL) -> HRESULT {
    if lock != 0 {
        DLL_REFS.fetch_add(1, Ordering::SeqCst);
    } else {
        DLL_REFS.fetch_sub(1, Ordering::SeqCst);
    }
    S_OK
}

const K_CATEGORIES: &[&Guid] = &[
    &GUID_TFCAT_TIP_KEYBOARD,
    &GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    &GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
    &GUID_TFCAT_TIPCAP_SECUREMODE,
    &GUID_TFCAT_TIPCAP_UIELEMENTENABLED,
    &GUID_TFCAT_TIPCAP_INPUTMODECOMPARTMENT,
    &GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
    &GUID_TFCAT_TIPCAP_COMLESS,
];

struct Profile {
    lang: LANGID,
    guid: &'static Guid,
    name: &'static str,
    enabled_by_default: BOOL,
}

const K_PROFILES: &[Profile] = &[
    Profile {
        lang: K_LANG_ZH,
        guid: &K_PROFILE_ZH,
        name: "中文 (拼音)",
        enabled_by_default: 1,
    },
    Profile {
        lang: K_LANG_ZH,
        guid: &K_PROFILE_WB,
        name: "中文 (五笔)",
        enabled_by_default: 0,
    },
    Profile {
        lang: K_LANG_JA,
        guid: &K_PROFILE_JA,
        name: "日本語",
        enabled_by_default: 1,
    },
];

fn register_server() -> HRESULT {
    let mut buf = [0u16; MAX_PATH];
    // SAFETY: `buf` is a writable UTF-16 buffer of length `MAX_PATH` and `dll_instance()`
    // is the module handle captured in `DllMain`.
    let len = unsafe { GetModuleFileNameW(dll_instance(), buf.as_mut_ptr(), MAX_PATH as DWORD) };
    if len == 0 || len as usize >= MAX_PATH {
        return E_FAIL;
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    let mut hr = register_clsid(&K_CLSID, &path);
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
    let empty_w = [0u16; 1];
    for p in K_PROFILES {
        let name_w = to_wide_str(p.name);
        // SAFETY: `profiles` is a valid COM interface pointer and `name_w`/`empty_w`
        // are NUL-terminated UTF-16 buffers valid for the duration of the call.
        hr = unsafe {
            ITfInputProcessorProfileMgr::register_profile(
                profiles,
                &K_CLSID,
                p.lang,
                p.guid,
                name_w.as_ptr(),
                (name_w.len() - 1) as ULONG,
                empty_w.as_ptr(),
                0,
                0,
                ptr::null_mut(),
                0,
                p.enabled_by_default,
                0,
            )
        };
        if failed(hr) {
            break;
        }
        clear_profile_icon(&K_CLSID, p.lang, p.guid);
    }
    // SAFETY: Releases the COM interface returned by `CoCreateInstance`.
    unsafe { com_release(profiles) };
    if failed(hr) {
        return hr;
    }

    register_categories(&K_CLSID, K_CATEGORIES)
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
        for p in K_PROFILES {
            // SAFETY: `profiles` is a valid `ITfInputProcessorProfileMgr` pointer.
            unsafe {
                ITfInputProcessorProfileMgr::unregister_profile(
                    profiles, &K_CLSID, p.lang, p.guid, 0,
                );
            }
        }
        // SAFETY: Releases the COM interface returned by `CoCreateInstance`.
        unsafe { com_release(profiles) };
    }
    unregister_categories(&K_CLSID, K_CATEGORIES);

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
            ITfInputProcessorProfiles::unregister(tip, &K_CLSID);
            com_release(tip);
        }
    }
    if let Some(key) = clsid_key(&K_CLSID) {
        let key_w = to_wide_str(&key);
        // SAFETY: `key_w` is a NUL-terminated UTF-16 subkey path under `HKEY_CLASSES_ROOT`.
        unsafe {
            RegDeleteTreeW(HKEY_CLASSES_ROOT, key_w.as_ptr());
        }
    }
    S_OK
}

/// `DllMain` entrypoint implementation for `sebtype.dll`.
///
/// # Safety
/// Must be called by the Windows loader (or a test harness honoring `DllMain` contracts) with a
/// valid `HINSTANCE` for this DLL.
pub unsafe fn dll_main(instance: HINSTANCE, reason: DWORD) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        DLL_INSTANCE.store(instance, Ordering::Relaxed);
        DisableThreadLibraryCalls(instance);
    } else if reason == DLL_PROCESS_DETACH {
        UnregisterClassW(K_WINDOW_CLASS_W.as_ptr(), instance);
        UnregisterClassW(K_REPLAY_WINDOW_CLASS_W.as_ptr(), instance);
    }
    1
}

/// `DllGetClassObject` COM factory entrypoint for `sebtype.dll`.
///
/// # Safety
/// `clsid` and `riid`, when non-null, must point to valid [`Guid`] values, and `out`, when
/// non-null, must be a valid writable pointer to receive the COM interface pointer.
pub unsafe fn dll_get_class_object(
    clsid: *const Guid,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !clsid.is_null() && *clsid == K_CLSID {
        return fac_qi(&FACTORY as *const _ as *mut c_void, riid, out);
    }
    if !out.is_null() {
        *out = ptr::null_mut();
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub fn dll_can_unload_now() -> HRESULT {
    if DLL_REFS.load(Ordering::SeqCst) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub fn dll_register_server() -> HRESULT {
    let hr = register_server();
    if failed(hr) {
        unregister_server();
    }
    hr
}

pub fn dll_unregister_server() -> HRESULT {
    unregister_server()
}
