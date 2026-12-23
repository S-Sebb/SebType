//! Windows 中文 / 日本語 TSF text service DLL exports (`sebtype.dll`).
//!
//! Exports only the four COM entrypoints (`DllGetClassObject`, `DllCanUnloadNow`,
//! `DllRegisterServer`, `DllUnregisterServer`) plus the allocation-free `DllMain`.

#[cfg(windows)]
mod exports {
    use std::ffi::c_void;

    use sebtype_win_tip::dll::{
        dll_can_unload_now, dll_get_class_object, dll_main, dll_register_server,
        dll_unregister_server,
    };
    use sebtype_win_tip::guids::Guid;
    use sebtype_win_tip::win32::{BOOL, DWORD, HINSTANCE, HRESULT};

    #[no_mangle]
    unsafe extern "system" fn DllMain(
        instance: HINSTANCE,
        reason: DWORD,
        _reserved: *mut c_void,
    ) -> BOOL {
        dll_main(instance, reason)
    }

    /// COM class-factory export invoked by Windows TSF.
    ///
    /// # Safety
    /// Follows standard COM `DllGetClassObject` pointer validity requirements.
    #[no_mangle]
    pub unsafe extern "system" fn DllGetClassObject(
        clsid: *const Guid,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        dll_get_class_object(clsid, riid, out)
    }

    #[no_mangle]
    pub extern "system" fn DllCanUnloadNow() -> HRESULT {
        dll_can_unload_now()
    }

    #[no_mangle]
    pub extern "system" fn DllRegisterServer() -> HRESULT {
        dll_register_server()
    }

    #[no_mangle]
    pub extern "system" fn DllUnregisterServer() -> HRESULT {
        dll_unregister_server()
    }
}
