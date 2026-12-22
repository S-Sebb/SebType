// SebType on Windows: shared COM/TSF registration helpers for sebtype.dll and sebtype-en.dll.
// Port of windows/src/tip/reg_util.h. Apache-2.0, SebType.

use std::ffi::c_void;
use std::ptr;

use crate::com::{com_release, ITfCategoryMgr};
use crate::guids::{Guid, CLSID_TF_CATEGORY_MGR, IID_ITF_CATEGORY_MGR};
use crate::win32::*;

pub fn guid_to_wide_string(guid: &Guid) -> Option<String> {
    let mut buf = [0u16; 39];
    let len = unsafe { StringFromGUID2(guid, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 1 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..(len as usize - 1)]))
}

pub fn clsid_key(clsid: &Guid) -> Option<String> {
    guid_to_wide_string(clsid).map(|s| format!("CLSID\\{s}"))
}

pub fn register_clsid(clsid: &Guid, path: &str) -> HRESULT {
    let Some(base) = clsid_key(clsid) else {
        return E_FAIL;
    };
    let subkey = to_wide_str(&format!("{base}\\InprocServer32"));
    let mut key: HKEY = ptr::null_mut();
    let mut err = unsafe {
        RegCreateKeyExW(
            HKEY_CLASSES_ROOT,
            subkey.as_ptr(),
            0,
            ptr::null_mut(),
            0,
            KEY_WRITE,
            ptr::null(),
            &mut key,
            ptr::null_mut(),
        )
    };
    if err != ERROR_SUCCESS {
        return hresult_from_win32(err as u32);
    }
    let path_w = to_wide_str(path);
    err = unsafe {
        RegSetValueExW(
            key,
            ptr::null(),
            0,
            REG_SZ,
            path_w.as_ptr() as *const u8,
            (path_w.len() * std::mem::size_of::<u16>()) as DWORD,
        )
    };
    if err == ERROR_SUCCESS {
        let val_name = to_wide_str("ThreadingModel");
        let apartment = to_wide_str("Apartment");
        err = unsafe {
            RegSetValueExW(
                key,
                val_name.as_ptr(),
                0,
                REG_SZ,
                apartment.as_ptr() as *const u8,
                (apartment.len() * std::mem::size_of::<u16>()) as DWORD,
            )
        };
    }
    unsafe { RegCloseKey(key) };
    if err == ERROR_SUCCESS {
        S_OK
    } else {
        hresult_from_win32(err as u32)
    }
}

/// Removes any `IconFile`/`IconIndex` left by an older SebType install so Windows 11 renders our
/// crisp 1:1 `GUID_LBI_INPUTMODE` icon instead of duplicating or downscaling a static 32x32
/// profile icon (#845, #855).
pub fn clear_profile_icon(clsid: &Guid, lang: LANGID, profile: &Guid) {
    let (Some(clsid_str), Some(profile_str)) =
        (guid_to_wide_string(clsid), guid_to_wide_string(profile))
    else {
        return;
    };
    let subkey = to_wide_str(&format!(
        "SOFTWARE\\Microsoft\\CTF\\TIP\\{clsid_str}\\LanguageProfile\\0x{:08X}\\{profile_str}",
        lang as u32
    ));
    let mut key: HKEY = ptr::null_mut();
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE | KEY_WOW64_64KEY,
            &mut key,
        )
    } == ERROR_SUCCESS
    {
        let icon_file = to_wide_str("IconFile");
        let icon_index = to_wide_str("IconIndex");
        unsafe {
            RegDeleteValueW(key, icon_file.as_ptr());
            RegDeleteValueW(key, icon_index.as_ptr());
            RegCloseKey(key);
        }
    }
}

pub fn register_categories(clsid: &Guid, cats: &[&Guid]) -> HRESULT {
    let mut raw: *mut c_void = ptr::null_mut();
    let mut hr = unsafe {
        CoCreateInstance(
            &CLSID_TF_CATEGORY_MGR,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_CATEGORY_MGR,
            &mut raw,
        )
    };
    if failed(hr) || raw.is_null() {
        return hr;
    }
    let mgr = raw as *mut ITfCategoryMgr;
    for cat in cats {
        hr = unsafe { ITfCategoryMgr::register_category(mgr, clsid, cat, clsid) };
        if failed(hr) {
            break;
        }
    }
    unsafe { com_release(mgr) };
    hr
}

pub fn unregister_categories(clsid: &Guid, cats: &[&Guid]) {
    let mut raw: *mut c_void = ptr::null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_TF_CATEGORY_MGR,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_CATEGORY_MGR,
            &mut raw,
        )
    };
    if succeeded(hr) && !raw.is_null() {
        let mgr = raw as *mut ITfCategoryMgr;
        for cat in cats {
            unsafe {
                ITfCategoryMgr::unregister_category(mgr, clsid, cat, clsid);
            }
        }
        unsafe { com_release(mgr) };
    }
}
