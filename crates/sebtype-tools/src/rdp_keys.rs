//! Types keys into the Remote Desktop client on this X display, as a keyboard would (#65).
//!
//! Port of `pc/windows/setup/rdp-keys.py` to Rust (dynamically loads `libX11.so.6` and `libXtst.so.6`).

#[cfg(unix)]
mod imp {
    use std::ffi::{CStr, CString};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::os::raw::{c_char, c_int, c_uint, c_ulong, c_void};
    use std::sync::Mutex;
    use std::thread;
    use std::time::Duration;

    const HOLD: Duration = Duration::from_millis(80);
    const GAP: Duration = Duration::from_millis(50);

    static LAST_X_ERROR: Mutex<Option<String>> = Mutex::new(None);

    #[repr(C)]
    struct XErrorEvent {
        type_: c_int,
        display: *mut c_void,
        resourceid: c_ulong,
        serial: c_ulong,
        error_code: u8,
        request_code: u8,
        minor_code: u8,
    }

    unsafe extern "C" fn x_error_handler(_dpy: *mut c_void, ev: *mut XErrorEvent) -> c_int {
        if !ev.is_null() {
            let e = &*ev;
            if let Ok(mut guard) = LAST_X_ERROR.lock() {
                *guard = Some(format!(
                    "XError(code={}, req={}, minor={})",
                    e.error_code, e.request_code, e.minor_code
                ));
            }
        }
        0
    }

    struct X11Test {
        x11_handle: *mut c_void,
        xtst_handle: *mut c_void,
        dpy: *mut c_void,
        close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
        string_to_keysym: unsafe extern "C" fn(*const c_char) -> c_ulong,
        keysym_to_keycode: unsafe extern "C" fn(*mut c_void, c_ulong) -> u8,
        sync: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
        fake_key_event: unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int,
    }

    impl Drop for X11Test {
        fn drop(&mut self) {
            unsafe {
                if !self.dpy.is_null() {
                    (self.close_display)(self.dpy);
                }
                if !self.xtst_handle.is_null() {
                    libc::dlclose(self.xtst_handle);
                }
                if !self.x11_handle.is_null() {
                    libc::dlclose(self.x11_handle);
                }
            }
        }
    }

    unsafe fn dlopen_lib(name: &str) -> Result<*mut c_void, String> {
        let cname = CString::new(name).unwrap();
        let h = libc::dlopen(cname.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        if h.is_null() {
            let p = libc::dlerror();
            let msg = if p.is_null() {
                "unknown error".to_string()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            };
            return Err(format!("failed to load {name}: {msg}"));
        }
        Ok(h)
    }

    unsafe fn dlsym_fn<T>(handle: *mut c_void, name: &str) -> Result<T, String> {
        let cname = CString::new(name).unwrap();
        let ptr = libc::dlsym(handle, cname.as_ptr());
        if ptr.is_null() {
            return Err(format!("missing symbol '{name}'"));
        }
        Ok(std::mem::transmute_copy(&ptr))
    }

    impl X11Test {
        fn open() -> Result<Self, String> {
            unsafe {
                let x11_handle = dlopen_lib("libX11.so.6")?;
                let xtst_handle = match dlopen_lib("libXtst.so.6") {
                    Ok(h) => h,
                    Err(e) => {
                        libc::dlclose(x11_handle);
                        return Err(e);
                    }
                };
                let open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void =
                    dlsym_fn(x11_handle, "XOpenDisplay")?;
                let close_display: unsafe extern "C" fn(*mut c_void) -> c_int =
                    dlsym_fn(x11_handle, "XCloseDisplay")?;
                let set_err: unsafe extern "C" fn(
                    unsafe extern "C" fn(*mut c_void, *mut XErrorEvent) -> c_int,
                ) -> *mut c_void = dlsym_fn(x11_handle, "XSetErrorHandler")?;
                let string_to_keysym = dlsym_fn(x11_handle, "XStringToKeysym")?;
                let keysym_to_keycode = dlsym_fn(x11_handle, "XKeysymToKeycode")?;
                let sync = dlsym_fn(x11_handle, "XSync")?;
                let fake_key_event = dlsym_fn(xtst_handle, "XTestFakeKeyEvent")?;

                set_err(x_error_handler);
                let dpy = open_display(std::ptr::null());
                if dpy.is_null() {
                    libc::dlclose(xtst_handle);
                    libc::dlclose(x11_handle);
                    return Err("XOpenDisplay failed (is DISPLAY set?)".to_string());
                }
                Ok(Self {
                    x11_handle,
                    xtst_handle,
                    dpy,
                    close_display,
                    string_to_keysym,
                    keysym_to_keycode,
                    sync,
                    fake_key_event,
                })
            }
        }

        fn take_error() -> Result<(), String> {
            if let Ok(mut g) = LAST_X_ERROR.lock() {
                if let Some(err) = g.take() {
                    return Err(err);
                }
            }
            Ok(())
        }

        fn keycode(&self, name: &str) -> Result<u8, String> {
            let cname = CString::new(name).map_err(|_| format!("no key '{name}'"))?;
            unsafe {
                let sym = (self.string_to_keysym)(cname.as_ptr());
                if sym == 0 {
                    return Err(format!("no key '{name}'"));
                }
                let code = (self.keysym_to_keycode)(self.dpy, sym);
                if code == 0 {
                    return Err(format!("no key '{name}'"));
                }
                Ok(code)
            }
        }

        fn fake_key(&self, code: u8, press: bool) {
            unsafe {
                (self.fake_key_event)(self.dpy, code as c_uint, if press { 1 } else { 0 }, 0);
            }
        }

        fn flush_sync(&self) -> Result<(), String> {
            unsafe {
                (self.sync)(self.dpy, 0);
            }
            Self::take_error()
        }

        fn chord(&self, names: &[&str]) -> Result<(), String> {
            let _ = Self::take_error();
            let mut codes = Vec::with_capacity(names.len());
            for &n in names {
                codes.push(self.keycode(n)?);
            }
            // Shift tap press+release in one flush (#222).
            if names == ["Shift_L"] || names == ["Shift_R"] {
                self.fake_key(codes[0], true);
                self.fake_key(codes[0], false);
                self.flush_sync()?;
                thread::sleep(GAP);
                return Ok(());
            }
            for &c in &codes {
                self.fake_key(c, true);
                self.flush_sync()?;
                thread::sleep(GAP);
            }
            thread::sleep(HOLD);
            for &c in codes.iter().rev() {
                self.fake_key(c, false);
                self.flush_sync()?;
                thread::sleep(GAP);
            }
            Ok(())
        }
    }

    pub fn run(args: &[String]) -> i32 {
        if args.len() != 1 {
            eprintln!("Usage: sebtype-tools rdp-keys <port>");
            return 2;
        }
        let Ok(port) = args[0].parse::<u16>() else {
            eprintln!("rdp-keys: invalid port '{}'", args[0]);
            return 2;
        };
        let x11 = match X11Test::open() {
            Ok(x) => x,
            Err(e) => {
                eprintln!("rdp-keys: {e}");
                return 1;
            }
        };
        let server = match TcpListener::bind(("127.0.0.1", port)) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("rdp-keys: bind 127.0.0.1:{port}: {e}");
                return 1;
            }
        };
        for stream in server.incoming() {
            let Ok(stream) = stream else { continue };
            let Ok(mut writer) = stream.try_clone() else {
                continue;
            };
            let reader = BufReader::new(stream);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let mut err: Option<String> = None;
                for key in line.split_whitespace() {
                    let parts: Vec<&str> = key.split('+').collect();
                    if let Err(e) = x11.chord(&parts) {
                        err = Some(e);
                        break;
                    }
                }
                let resp = match err {
                    None => "ok\n".to_string(),
                    Some(e) => format!("error {e}\n"),
                };
                if writer.write_all(resp.as_bytes()).is_err() || writer.flush().is_err() {
                    break;
                }
            }
        }
        0
    }
}

#[cfg(not(unix))]
mod imp {
    pub fn run(_args: &[String]) -> i32 {
        eprintln!("rdp-keys: requires Linux/X11");
        1
    }
}

pub fn run(args: &[String]) -> i32 {
    imp::run(args)
}
