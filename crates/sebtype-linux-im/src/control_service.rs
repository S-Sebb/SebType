//! SebType D-Bus control service (`dev.sebb.SebType` / `dev.sebb.SebType.Control1`).
#![cfg(has_system_libs)]

use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;
use std::rc::Rc;

use sebtype_core::lang_id;

use crate::app::SebTypeApp;
use crate::ffi::libc_sys;
use crate::ffi::systemd::{
    self, sd_bus, sd_bus_add_object_vtable, sd_bus_error, sd_bus_match_signal, sd_bus_message,
    sd_bus_message_read, sd_bus_release_name, sd_bus_reply_method_return, sd_bus_request_name,
    sd_bus_slot, sd_bus_vtable, vtable_end, vtable_method, vtable_start,
    SD_BUS_NAME_ALLOW_REPLACEMENT, SD_BUS_NAME_REPLACE_EXISTING, SD_BUS_VTABLE_UNPRIVILEGED,
};

pub const BUS_NAME: &[u8] = b"dev.sebb.SebType\0";
pub const OBJECT_PATH: &[u8] = b"/dev/sebb/SebType\0";
pub const INTERFACE: &[u8] = b"dev.sebb.SebType.Control1\0";

static CONTROL_VTABLE: [sd_bus_vtable; 12] = [
    vtable_start(0),
    vtable_method(
        b"State\0",
        b"\0",
        b"sbbs\0",
        ControlService::on_state,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"SetLanguage\0",
        b"s\0",
        b"\0",
        ControlService::on_set_language,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"Forget\0",
        b"s\0",
        b"s\0",
        ControlService::on_forget,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"ReloadConfig\0",
        b"\0",
        b"\0",
        ControlService::on_reload_config,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"Deploy\0",
        b"b\0",
        b"\0",
        ControlService::on_deploy,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"ReloadJapanese\0",
        b"b\0",
        b"\0",
        ControlService::on_reload_japanese,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"Save\0",
        b"\0",
        b"\0",
        ControlService::on_save,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"Version\0",
        b"\0",
        b"s\0",
        ControlService::on_version,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"DebugInfo\0",
        b"\0",
        b"s\0",
        ControlService::on_debug_info,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"Quit\0",
        b"\0",
        b"\0",
        ControlService::on_quit,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_end(),
];

struct ControlState {
    vtable_slot: *mut sd_bus_slot,
    name_lost_slot: *mut sd_bus_slot,
    name_acquired: bool,
}

pub struct ControlService {
    app: Rc<SebTypeApp>,
    bus: *mut sd_bus,
    state: RefCell<ControlState>,
}

impl ControlService {
    pub fn new(app: Rc<SebTypeApp>, bus: *mut sd_bus) -> Rc<Self> {
        Rc::new(Self {
            app,
            bus,
            state: RefCell::new(ControlState {
                vtable_slot: ptr::null_mut(),
                name_lost_slot: ptr::null_mut(),
                name_acquired: false,
            }),
        })
    }

    pub fn start(self: &Rc<Self>) -> bool {
        if self.bus.is_null() {
            return false;
        }
        let userdata = Rc::as_ptr(self) as *mut c_void;
        let mut vtable_slot = ptr::null_mut();
        // SAFETY: `self.bus` is live, `CONTROL_VTABLE` is `'static`, and `stop()` unrefs `vtable_slot`.
        let r = unsafe {
            sd_bus_add_object_vtable(
                self.bus,
                &mut vtable_slot,
                OBJECT_PATH.as_ptr() as *const c_char,
                INTERFACE.as_ptr() as *const c_char,
                CONTROL_VTABLE.as_ptr(),
                userdata,
            )
        };
        if r < 0 {
            eprintln!(
                "sebtype-im: failed to add Control1 vtable: {}",
                libc_sys::strerror_string(-r)
            );
            return false;
        }
        self.state.borrow_mut().vtable_slot = vtable_slot;

        let mut name_lost_slot = ptr::null_mut();
        // SAFETY: `self.bus` is live and `stop()` unrefs `name_lost_slot` before drop.
        let r = unsafe {
            sd_bus_match_signal(
                self.bus,
                &mut name_lost_slot,
                c"org.freedesktop.DBus".as_ptr(),
                c"/org/freedesktop/DBus".as_ptr(),
                c"org.freedesktop.DBus".as_ptr(),
                c"NameLost".as_ptr(),
                Some(Self::on_name_lost),
                userdata,
            )
        };
        if r < 0 {
            eprintln!(
                "sebtype-im: warning: NameLost match failed: {}",
                libc_sys::strerror_string(-r)
            );
        } else {
            self.state.borrow_mut().name_lost_slot = name_lost_slot;
        }

        // SAFETY: `self.bus` is live and `BUS_NAME` is NUL-terminated.
        let r = unsafe {
            sd_bus_request_name(
                self.bus,
                BUS_NAME.as_ptr() as *const c_char,
                SD_BUS_NAME_REPLACE_EXISTING | SD_BUS_NAME_ALLOW_REPLACEMENT,
            )
        };
        if r < 0 {
            eprintln!(
                "sebtype-im: failed to request bus name dev.sebb.SebType: {}",
                libc_sys::strerror_string(-r)
            );
            self.stop();
            return false;
        }
        self.state.borrow_mut().name_acquired = true;
        true
    }

    pub fn stop(&self) {
        let mut st = self.state.borrow_mut();
        if st.name_acquired && !self.bus.is_null() {
            // SAFETY: `self.bus` is non-null and we acquired `BUS_NAME` in `start()`.
            unsafe {
                sd_bus_release_name(self.bus, BUS_NAME.as_ptr() as *const c_char);
            }
            st.name_acquired = false;
        }
        // SAFETY: Both slots are owned `sd_bus_slot*` handles or null.
        unsafe {
            systemd::unref_bus_slot(&mut st.name_lost_slot);
            systemd::unref_bus_slot(&mut st.vtable_slot);
        }
    }

    unsafe extern "C" fn on_state(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        _err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let (lang, latin, alternate, icon) = this.app.with_core_mut(|c| {
            (
                lang_id(c.language()),
                if c.latin() { 1i32 } else { 0i32 },
                if c.alternate() { 1i32 } else { 0i32 },
                SebTypeApp::icon_name(&c.icon()),
            )
        });
        let lang_c = CString::new(lang).unwrap_or_default();
        let icon_c = CString::new(icon).unwrap_or_default();
        sd_bus_reply_method_return(
            m,
            c"sbbs".as_ptr(),
            lang_c.as_ptr(),
            latin,
            alternate,
            icon_c.as_ptr(),
        )
    }

    unsafe extern "C" fn on_set_language(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        _err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let mut id: *const c_char = ptr::null();
        let r = sd_bus_message_read(m, c"s".as_ptr(), &mut id);
        if r < 0 {
            return r;
        }
        let s = if id.is_null() {
            String::new()
        } else {
            CStr::from_ptr(id).to_string_lossy().into_owned()
        };
        this.app.select_language_id(&s);
        sd_bus_reply_method_return(m, c"".as_ptr())
    }

    unsafe extern "C" fn on_forget(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        _err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let mut id: *const c_char = ptr::null();
        let r = sd_bus_message_read(m, c"s".as_ptr(), &mut id);
        if r < 0 {
            return r;
        }
        let s = if id.is_null() {
            String::new()
        } else {
            CStr::from_ptr(id).to_string_lossy().into_owned()
        };
        let err = this.app.forget_id(&s);
        let err_c = CString::new(err).unwrap_or_default();
        sd_bus_reply_method_return(m, c"s".as_ptr(), err_c.as_ptr())
    }

    unsafe extern "C" fn on_reload_config(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        _err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        this.app.reload_config();
        sd_bus_reply_method_return(m, c"".as_ptr())
    }

    unsafe extern "C" fn on_deploy(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        _err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let mut when_idle: c_int = 0;
        let r = sd_bus_message_read(m, c"b".as_ptr(), &mut when_idle);
        if r < 0 {
            return r;
        }
        this.app.deploy(when_idle != 0);
        sd_bus_reply_method_return(m, c"".as_ptr())
    }

    unsafe extern "C" fn on_reload_japanese(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        _err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let mut when_idle: c_int = 0;
        let r = sd_bus_message_read(m, c"b".as_ptr(), &mut when_idle);
        if r < 0 {
            return r;
        }
        this.app.reload_japanese(when_idle != 0);
        sd_bus_reply_method_return(m, c"".as_ptr())
    }

    unsafe extern "C" fn on_save(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        _err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        this.app.save(false);
        sd_bus_reply_method_return(m, c"".as_ptr())
    }

    unsafe extern "C" fn on_version(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        _err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let ver_c = CString::new(this.app.options().version.as_str()).unwrap_or_default();
        sd_bus_reply_method_return(m, c"s".as_ptr(), ver_c.as_ptr())
    }

    unsafe extern "C" fn on_debug_info(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        _err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let info = this.app.debug_info();
        let info_c = CString::new(info).unwrap_or_default();
        sd_bus_reply_method_return(m, c"s".as_ptr(), info_c.as_ptr())
    }

    unsafe extern "C" fn on_quit(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        _err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let r = sd_bus_reply_method_return(m, c"".as_ptr());
        this.app.request_quit();
        r
    }

    unsafe extern "C" fn on_name_lost(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        _err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let mut name: *const c_char = ptr::null();
        if sd_bus_message_read(m, c"s".as_ptr(), &mut name) >= 0
            && !name.is_null()
            && CStr::from_ptr(name).to_bytes_with_nul() == BUS_NAME
        {
            let was_acquired = {
                let mut st = this.state.borrow_mut();
                let w = st.name_acquired;
                st.name_acquired = false;
                w
            };
            if was_acquired {
                this.app.request_quit();
            }
        }
        0
    }
}

impl Drop for ControlService {
    fn drop(&mut self) {
        self.stop();
    }
}
