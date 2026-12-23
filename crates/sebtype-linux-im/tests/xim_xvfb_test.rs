// Headless Xvfb + real libX11.so.6 end-to-end XIM integration test for /usr/bin/sebtype-im.
// Ported from linux/test/xim_xvfb_test.py into pure Rust with zero third-party deps and zero C code.
// Apache-2.0, SebType.
//
// Run inside an environment with libsystemd + libX11.so.6 + Xvfb + dbus-run-session (e.g. Fedora container):
//   cargo test -p sebtype-linux-im --test xim_xvfb_test -- --ignored --nocapture
#![cfg(has_system_libs)]

mod common;

use std::env;
use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CStr, CString};
use std::io::{self, BufRead, BufReader, Write};
use std::mem::{self, size_of};
use std::path::Path;
use std::process::{Command, Stdio};
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use sebtype_linux_im::ffi::libc_sys;

use common::{
    ctrl_debug_info, ctrl_quit, ctrl_set_language, ctrl_state, find_sebtype_im_bin, repo_root,
    run_under_private_dbus_if_needed, setup_test_assets, spawn_daemon, wait_until, BusConn,
    ChildGuard, ScopedTempDir,
};

// --- Dynamic loader + minimal libX11.so.6 ABI bindings ---

const RTLD_NOW: c_int = 2;
const RTLD_LOCAL: c_int = 0;
const LC_ALL: c_int = 6;

extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn dlerror() -> *const c_char;
    fn setlocale(category: c_int, locale: *const c_char) -> *const c_char;
}

type XID = c_ulong;
type Window = XID;
type Atom = c_ulong;
type Time = c_ulong;
type KeySym = XID;
type KeyCode = u8;
type Bool = c_int;
type Status = c_int;
type XIMStyle = c_ulong;

#[repr(C)]
struct Display {
    _private: [u8; 0],
}
#[repr(C)]
struct _XIM {
    _private: [u8; 0],
}
#[repr(C)]
struct _XIC {
    _private: [u8; 0],
}
#[repr(C)]
struct _XOC {
    _private: [u8; 0],
}

type XIM = *mut _XIM;
type XIC = *mut _XIC;
type XFontSet = *mut _XOC;
type XVaNestedList = *mut c_void;

#[repr(C)]
#[derive(Copy, Clone)]
struct XKeyEvent {
    r#type: c_int,
    serial: c_ulong,
    send_event: Bool,
    display: *mut Display,
    window: Window,
    root: Window,
    subwindow: Window,
    time: Time,
    x: c_int,
    y: c_int,
    x_root: c_int,
    y_root: c_int,
    state: c_uint,
    keycode: c_uint,
    same_screen: Bool,
}

#[repr(C)]
#[derive(Copy, Clone)]
union XEvent {
    r#type: c_int,
    xkey: XKeyEvent,
    pad: [c_long; 24],
}

#[repr(C)]
struct XClassHint {
    res_name: *mut c_char,
    res_class: *mut c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct XPoint {
    x: i16,
    y: i16,
}

#[repr(C)]
struct XIMStyles {
    count_styles: u16,
    supported_styles: *mut XIMStyle,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<XEvent>() == 192);
    assert!(size_of::<XKeyEvent>() == 96);
    assert!(size_of::<XClassHint>() == 16);
    assert!(size_of::<XPoint>() == 4);
    assert!(size_of::<XIMStyles>() == 16);
};

const KEY_PRESS: c_int = 2;
const KEY_RELEASE: c_int = 3;
const KEY_PRESS_MASK: c_ulong = 1 << 0;
const KEY_RELEASE_MASK: c_ulong = 1 << 1;

const SHIFT_MASK: c_uint = 0x1;
const MOD4_MASK: c_uint = 0x40;
const BUTTON1_MASK: c_uint = 0x100;

const X_LOOKUP_CHARS: Status = 2;
const X_LOOKUP_BOTH: Status = 4;
const XA_ATOM: Atom = 4;
const X_NONE: c_ulong = 0;
const CURRENT_TIME: Time = 0;
const X_SUCCESS: c_int = 0;

const XIM_PREEDIT_POSITION: XIMStyle = 0x4;
const XIM_PREEDIT_NOTHING: XIMStyle = 0x8;
const XIM_STATUS_NOTHING: XIMStyle = 0x400;

const XK_SPACE: KeySym = 0x0020;
const XK_RETURN: KeySym = 0xff0d;
const XK_SHIFT_L: KeySym = 0xffe1;
const NO_SYMBOL: KeySym = 0;

const XN_QUERY_INPUT_STYLE: &[u8] = b"queryInputStyle\0";
const XN_INPUT_STYLE: &[u8] = b"inputStyle\0";
const XN_CLIENT_WINDOW: &[u8] = b"clientWindow\0";
const XN_FOCUS_WINDOW: &[u8] = b"focusWindow\0";
const XN_PREEDIT_ATTRIBUTES: &[u8] = b"preeditAttributes\0";
const XN_SPOT_LOCATION: &[u8] = b"spotLocation\0";
const XN_FONT_SET: &[u8] = b"fontSet\0";
const XN_FILTER_EVENTS: &[u8] = b"filterEvents\0";

#[allow(non_snake_case)]
struct LibX11 {
    handle: *mut c_void,
    XOpenDisplay: unsafe extern "C" fn(*const c_char) -> *mut Display,
    XCloseDisplay: unsafe extern "C" fn(*mut Display) -> c_int,
    XDefaultRootWindow: unsafe extern "C" fn(*mut Display) -> Window,
    XConnectionNumber: unsafe extern "C" fn(*mut Display) -> c_int,
    XNextRequest: unsafe extern "C" fn(*mut Display) -> c_ulong,
    XSupportsLocale: unsafe extern "C" fn() -> Bool,
    XSetLocaleModifiers: unsafe extern "C" fn(*const c_char) -> *mut c_char,
    XOpenIM: unsafe extern "C" fn(*mut Display, *mut c_void, *mut c_char, *mut c_char) -> XIM,
    XCloseIM: unsafe extern "C" fn(XIM) -> Status,
    XGetIMValues: unsafe extern "C" fn(XIM, ...) -> *mut c_char,
    XCreateSimpleWindow: unsafe extern "C" fn(
        *mut Display,
        Window,
        c_int,
        c_int,
        c_uint,
        c_uint,
        c_uint,
        c_ulong,
        c_ulong,
    ) -> Window,
    XDestroyWindow: unsafe extern "C" fn(*mut Display, Window) -> c_int,
    XMapWindow: unsafe extern "C" fn(*mut Display, Window) -> c_int,
    XSetClassHint: unsafe extern "C" fn(*mut Display, Window, *mut XClassHint) -> c_int,
    XSync: unsafe extern "C" fn(*mut Display, Bool) -> c_int,
    XFlush: unsafe extern "C" fn(*mut Display) -> c_int,
    XCreateFontSet: unsafe extern "C" fn(
        *mut Display,
        *const c_char,
        *mut *mut *mut c_char,
        *mut c_int,
        *mut *mut c_char,
    ) -> XFontSet,
    XFreeFontSet: unsafe extern "C" fn(*mut Display, XFontSet),
    XFreeStringList: unsafe extern "C" fn(*mut *mut c_char),
    XFree: unsafe extern "C" fn(*mut c_void) -> c_int,
    XVaCreateNestedList: unsafe extern "C" fn(c_int, ...) -> XVaNestedList,
    XCreateIC: unsafe extern "C" fn(XIM, ...) -> XIC,
    XDestroyIC: unsafe extern "C" fn(XIC),
    XGetICValues: unsafe extern "C" fn(XIC, ...) -> *mut c_char,
    XSetICValues: unsafe extern "C" fn(XIC, ...) -> *mut c_char,
    XSetICFocus: unsafe extern "C" fn(XIC),
    XUnsetICFocus: unsafe extern "C" fn(XIC),
    XFilterEvent: unsafe extern "C" fn(*mut XEvent, Window) -> Bool,
    Xutf8LookupString: unsafe extern "C" fn(
        XIC,
        *mut XKeyEvent,
        *mut c_char,
        c_int,
        *mut KeySym,
        *mut Status,
    ) -> c_int,
    Xutf8ResetIC: unsafe extern "C" fn(XIC) -> *mut c_char,
    XPending: unsafe extern "C" fn(*mut Display) -> c_int,
    XNextEvent: unsafe extern "C" fn(*mut Display, *mut XEvent) -> c_int,
    XNoOp: unsafe extern "C" fn(*mut Display) -> c_int,
    XKeysymToKeycode: unsafe extern "C" fn(*mut Display, KeySym) -> KeyCode,
    XInternAtom: unsafe extern "C" fn(*mut Display, *const c_char, Bool) -> Atom,
    XGetWindowProperty: unsafe extern "C" fn(
        *mut Display,
        Window,
        Atom,
        c_long,
        c_long,
        Bool,
        Atom,
        *mut Atom,
        *mut c_int,
        *mut c_ulong,
        *mut c_ulong,
        *mut *mut u8,
    ) -> c_int,
}

impl LibX11 {
    unsafe fn load() -> Self {
        let handle = dlopen(b"libX11.so.6\0".as_ptr() as *const c_char, RTLD_NOW | RTLD_LOCAL);
        if handle.is_null() {
            let err = dlerror();
            let msg = if err.is_null() {
                "unknown dlopen error".to_string()
            } else {
                CStr::from_ptr(err).to_string_lossy().into_owned()
            };
            panic!("dlopen(libX11.so.6) failed: {msg}");
        }

        macro_rules! sym {
            ($name:literal) => {{
                let p = dlsym(handle, concat!($name, "\0").as_ptr() as *const c_char);
                assert!(!p.is_null(), "dlsym({}) failed in libX11.so.6", $name);
                mem::transmute(p)
            }};
        }

        Self {
            handle,
            XOpenDisplay: sym!("XOpenDisplay"),
            XCloseDisplay: sym!("XCloseDisplay"),
            XDefaultRootWindow: sym!("XDefaultRootWindow"),
            XConnectionNumber: sym!("XConnectionNumber"),
            XNextRequest: sym!("XNextRequest"),
            XSupportsLocale: sym!("XSupportsLocale"),
            XSetLocaleModifiers: sym!("XSetLocaleModifiers"),
            XOpenIM: sym!("XOpenIM"),
            XCloseIM: sym!("XCloseIM"),
            XGetIMValues: sym!("XGetIMValues"),
            XCreateSimpleWindow: sym!("XCreateSimpleWindow"),
            XDestroyWindow: sym!("XDestroyWindow"),
            XMapWindow: sym!("XMapWindow"),
            XSetClassHint: sym!("XSetClassHint"),
            XSync: sym!("XSync"),
            XFlush: sym!("XFlush"),
            XCreateFontSet: sym!("XCreateFontSet"),
            XFreeFontSet: sym!("XFreeFontSet"),
            XFreeStringList: sym!("XFreeStringList"),
            XFree: sym!("XFree"),
            XVaCreateNestedList: sym!("XVaCreateNestedList"),
            XCreateIC: sym!("XCreateIC"),
            XDestroyIC: sym!("XDestroyIC"),
            XGetICValues: sym!("XGetICValues"),
            XSetICValues: sym!("XSetICValues"),
            XSetICFocus: sym!("XSetICFocus"),
            XUnsetICFocus: sym!("XUnsetICFocus"),
            XFilterEvent: sym!("XFilterEvent"),
            Xutf8LookupString: sym!("Xutf8LookupString"),
            Xutf8ResetIC: sym!("Xutf8ResetIC"),
            XPending: sym!("XPending"),
            XNextEvent: sym!("XNextEvent"),
            XNoOp: sym!("XNoOp"),
            XKeysymToKeycode: sym!("XKeysymToKeycode"),
            XInternAtom: sym!("XInternAtom"),
            XGetWindowProperty: sym!("XGetWindowProperty"),
        }
    }
}

impl Drop for LibX11 {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: closing the `dlopen` handle once on drop.
            unsafe {
                dlclose(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

// --- Pure-Rust libX11 XIM client logic (runs in subprocess via xim_x11_client_helper) ---

unsafe fn check_root_has_sebtype(x11: &LibX11, dpy: *mut Display) -> bool {
    let xim_servers = (x11.XInternAtom)(dpy, b"XIM_SERVERS\0".as_ptr() as *const c_char, 1);
    let sebtype = (x11.XInternAtom)(dpy, b"@server=sebtype\0".as_ptr() as *const c_char, 1);
    if xim_servers == X_NONE || sebtype == X_NONE {
        return false;
    }

    let mut actual_type: Atom = X_NONE;
    let mut actual_format: c_int = 0;
    let mut nitems: c_ulong = 0;
    let mut bytes_after: c_ulong = 0;
    let mut prop: *mut u8 = ptr::null_mut();
    let root = (x11.XDefaultRootWindow)(dpy);
    let r = (x11.XGetWindowProperty)(
        dpy,
        root,
        xim_servers,
        0,
        1024,
        0,
        XA_ATOM,
        &mut actual_type,
        &mut actual_format,
        &mut nitems,
        &mut bytes_after,
        &mut prop,
    );
    if r != X_SUCCESS || prop.is_null() {
        return false;
    }
    let mut found = false;
    if actual_type == XA_ATOM && actual_format == 32 {
        let atoms = std::slice::from_raw_parts(prop as *const Atom, nitems as usize);
        found = atoms.contains(&sebtype);
    }
    (x11.XFree)(prop as *mut c_void);
    found
}

struct XimClientState {
    commit_buf: String,
    fwd_presses: i32,
    fwd_releases: i32,
}

impl XimClientState {
    fn new() -> Self {
        Self {
            commit_buf: String::new(),
            fwd_presses: 0,
            fwd_releases: 0,
        }
    }

    fn reset_counts(&mut self) {
        self.fwd_presses = 0;
        self.fwd_releases = 0;
    }
}

unsafe fn pump_x11_events(
    x11: &LibX11,
    dpy: *mut Display,
    ic: XIC,
    st: &mut XimClientState,
    mut wait_ms: c_int,
) {
    let fd = (x11.XConnectionNumber)(dpy);
    loop {
        (x11.XFlush)(dpy);
        if (x11.XPending)(dpy) == 0 {
            if wait_ms <= 0 {
                break;
            }
            let mut pfd = libc_sys::pollfd {
                fd,
                events: libc_sys::POLLIN,
                revents: 0,
            };
            let r = libc_sys::poll(&mut pfd, 1, wait_ms);
            wait_ms = 0;
            if r <= 0 || (x11.XPending)(dpy) == 0 {
                break;
            }
        }
        let mut ev: XEvent = mem::zeroed();
        (x11.XNextEvent)(dpy, &mut ev);
        if (x11.XFilterEvent)(&mut ev, X_NONE) != 0 {
            continue;
        }
        if ev.r#type == KEY_PRESS {
            if ev.xkey.keycode == 0 {
                let mut buf = [0u8; 256];
                let mut ks: KeySym = NO_SYMBOL;
                let mut status: Status = 0;
                let n = (x11.Xutf8LookupString)(
                    ic,
                    &mut ev.xkey,
                    buf.as_mut_ptr() as *mut c_char,
                    (buf.len() - 1) as c_int,
                    &mut ks,
                    &mut status,
                );
                if n > 0 && (status == X_LOOKUP_CHARS || status == X_LOOKUP_BOTH) {
                    st.commit_buf
                        .push_str(&String::from_utf8_lossy(&buf[..n as usize]));
                }
            } else {
                st.fwd_presses += 1;
                let mut buf = [0u8; 64];
                let mut ks: KeySym = NO_SYMBOL;
                let mut status: Status = 0;
                (x11.Xutf8LookupString)(
                    ic,
                    &mut ev.xkey,
                    buf.as_mut_ptr() as *mut c_char,
                    (buf.len() - 1) as c_int,
                    &mut ks,
                    &mut status,
                );
            }
        } else if ev.r#type == KEY_RELEASE {
            st.fwd_releases += 1;
        }
    }
}

unsafe fn send_x11_key(
    x11: &LibX11,
    dpy: *mut Display,
    root: Window,
    win: Window,
    ic: XIC,
    sym: KeySym,
    state: c_uint,
    release: bool,
    st: &mut XimClientState,
) {
    let kc = (x11.XKeysymToKeycode)(dpy, sym);
    assert!(kc != 0, "XKeysymToKeycode returned 0 for keysym 0x{sym:x}");

    (x11.XNoOp)(dpy);
    (x11.XSync)(dpy, 0);

    let mut ev: XEvent = mem::zeroed();
    ev.r#type = if release { KEY_RELEASE } else { KEY_PRESS };
    ev.xkey.display = dpy;
    ev.xkey.window = win;
    ev.xkey.root = root;
    ev.xkey.subwindow = X_NONE;
    ev.xkey.time = CURRENT_TIME;
    ev.xkey.state = state;
    ev.xkey.keycode = kc as c_uint;
    ev.xkey.same_screen = 1;
    ev.xkey.serial = (x11.XNextRequest)(dpy);

    if (x11.XFilterEvent)(&mut ev, win) == 0 {
        if !release {
            st.fwd_presses += 1;
        } else {
            st.fwd_releases += 1;
        }
    }
    pump_x11_events(x11, dpy, ic, st, 20);
}

unsafe fn type_ascii(
    x11: &LibX11,
    dpy: *mut Display,
    root: Window,
    win: Window,
    ic: XIC,
    s: &str,
    st: &mut XimClientState,
) {
    for b in s.bytes() {
        let ks: KeySym = match b {
            b' ' => XK_SPACE,
            b'\n' => XK_RETURN,
            c => c as KeySym,
        };
        send_x11_key(x11, dpy, root, win, ic, ks, 0, false, st);
        send_x11_key(x11, dpy, root, win, ic, ks, 0, true, st);
    }
}

unsafe fn run_x11_client(mode: &str) {
    assert!(
        !setlocale(LC_ALL, b"\0".as_ptr() as *const c_char).is_null(),
        "setlocale(LC_ALL, \"\") failed"
    );

    let x11 = LibX11::load();
    let dpy = (x11.XOpenDisplay)(ptr::null());
    assert!(!dpy.is_null(), "XOpenDisplay failed");

    if mode == "check-servers" {
        let has = check_root_has_sebtype(&x11, dpy);
        (x11.XCloseDisplay)(dpy);
        // Leading newline isolates our marker from single-threaded libtest's
        // `test xim_x11_client_helper ... ` prefix (which has no trailing newline).
        println!("\nXIM_SERVERS_RESULT={}", if has { 1 } else { 0 });
        let _ = io::stdout().flush();
        return;
    }

    assert!((x11.XSupportsLocale)() != 0, "XSupportsLocale false");
    assert!(
        !(x11.XSetLocaleModifiers)(b"@im=sebtype\0".as_ptr() as *const c_char).is_null(),
        "XSetLocaleModifiers(@im=sebtype) failed"
    );

    let im = (x11.XOpenIM)(dpy, ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    assert!(!im.is_null(), "XOpenIM failed");

    let mut styles: *mut XIMStyles = ptr::null_mut();
    let bad = (x11.XGetIMValues)(
        im,
        XN_QUERY_INPUT_STYLE.as_ptr() as *const c_char,
        &mut styles as *mut *mut XIMStyles,
        ptr::null::<c_void>(),
    );
    assert!(
        bad.is_null() && !styles.is_null() && (*styles).count_styles > 0,
        "XGetIMValues(XNQueryInputStyle) failed"
    );
    let supported =
        std::slice::from_raw_parts((*styles).supported_styles, (*styles).count_styles as usize);
    let has_pos = supported.contains(&(XIM_PREEDIT_POSITION | XIM_STATUS_NOTHING));
    (x11.XFree)(styles as *mut c_void);
    assert!(
        has_pos,
        "XIMPreeditPosition|XIMStatusNothing not advertised"
    );

    let root = (x11.XDefaultRootWindow)(dpy);
    let chat_win = (x11.XCreateSimpleWindow)(dpy, root, 40, 40, 400, 300, 0, 0, 0);
    let chat_name = CString::new("xim-chat").unwrap();
    let chat_class = CString::new("XimChatApp").unwrap();
    let mut ch = XClassHint {
        res_name: chat_name.as_ptr() as *mut c_char,
        res_class: chat_class.as_ptr() as *mut c_char,
    };
    (x11.XSetClassHint)(dpy, chat_win, &mut ch);
    (x11.XMapWindow)(dpy, chat_win);
    (x11.XSync)(dpy, 0);

    let mut missing: *mut *mut c_char = ptr::null_mut();
    let mut nmissing: c_int = 0;
    let mut defstr: *mut c_char = ptr::null_mut();
    let fontset = (x11.XCreateFontSet)(
        dpy,
        b"fixed\0".as_ptr() as *const c_char,
        &mut missing,
        &mut nmissing,
        &mut defstr,
    );
    if !missing.is_null() {
        (x11.XFreeStringList)(missing);
    }
    assert!(!fontset.is_null(), "XCreateFontSet(fixed) failed");

    let mut spot = XPoint { x: 50, y: 80 };
    let preedit = (x11.XVaCreateNestedList)(
        0 as c_int,
        XN_SPOT_LOCATION.as_ptr() as *const c_char,
        &mut spot as *mut XPoint,
        XN_FONT_SET.as_ptr() as *const c_char,
        fontset,
        ptr::null::<c_void>(),
    );
    let chat_ic = (x11.XCreateIC)(
        im,
        XN_INPUT_STYLE.as_ptr() as *const c_char,
        XIM_PREEDIT_POSITION | XIM_STATUS_NOTHING,
        XN_CLIENT_WINDOW.as_ptr() as *const c_char,
        chat_win,
        XN_FOCUS_WINDOW.as_ptr() as *const c_char,
        chat_win,
        XN_PREEDIT_ATTRIBUTES.as_ptr() as *const c_char,
        preedit,
        ptr::null::<c_void>(),
    );
    (x11.XFree)(preedit);
    assert!(!chat_ic.is_null(), "XCreateIC(chatIc) failed");

    if mode == "abrupt-exit" {
        let mut fe: c_ulong = 0;
        let _ = (x11.XGetICValues)(
            chat_ic,
            XN_FILTER_EVENTS.as_ptr() as *const c_char,
            &mut fe as *mut c_ulong,
            ptr::null::<c_void>(),
        );
        (x11.XSetICFocus)(chat_ic);
        (x11.XSync)(dpy, 0);
        println!("\nREADY");
        let _ = io::stdout().flush();
        thread::sleep(Duration::from_millis(300));
        // Deliberately exit without XDestroyIC / XCloseIM to trigger DestroyNotify cleanup.
        libc_sys::_exit(0);
    }

    assert_eq!(mode, "full", "unexpected client mode: {mode}");

    let mut filter_mask: c_ulong = 0;
    let bad = (x11.XGetICValues)(
        chat_ic,
        XN_FILTER_EVENTS.as_ptr() as *const c_char,
        &mut filter_mask as *mut c_ulong,
        ptr::null::<c_void>(),
    );
    assert!(bad.is_null(), "XGetICValues(XNFilterEvents) failed");
    assert_eq!(
        filter_mask & (KEY_PRESS_MASK | KEY_RELEASE_MASK),
        KEY_PRESS_MASK | KEY_RELEASE_MASK,
        "XNFilterEvents missing KeyPressMask|KeyReleaseMask (got 0x{filter_mask:x})"
    );

    // Pump XIM_SET_EVENT_MASK queued right after XIM_CREATE_IC_REPLY.
    let mut st = XimClientState::new();
    pump_x11_events(&x11, dpy, chat_ic, &mut st, 30);

    (x11.XSetICFocus)(chat_ic);
    (x11.XSync)(dpy, 0);

    // 1. Update XNSpotLocation via XSetICValues.
    spot.x = 120;
    spot.y = 140;
    let preedit = (x11.XVaCreateNestedList)(
        0 as c_int,
        XN_SPOT_LOCATION.as_ptr() as *const c_char,
        &mut spot as *mut XPoint,
        ptr::null::<c_void>(),
    );
    let bad = (x11.XSetICValues)(
        chat_ic,
        XN_PREEDIT_ATTRIBUTES.as_ptr() as *const c_char,
        preedit,
        ptr::null::<c_void>(),
    );
    (x11.XFree)(preedit);
    assert!(bad.is_null(), "XSetICValues(XNSpotLocation) failed");

    // 2. Super+Space switches language from en -> zh.
    st.reset_counts();
    send_x11_key(&x11, dpy, root, chat_win, chat_ic, XK_SPACE, MOD4_MASK, false, &mut st);
    send_x11_key(&x11, dpy, root, chat_win, chat_ic, XK_SPACE, MOD4_MASK, true, &mut st);
    assert!(
        st.fwd_presses == 0 && st.fwd_releases == 0,
        "Super+Space should be swallowed completely (fwd_p={}, fwd_r={})",
        st.fwd_presses,
        st.fwd_releases
    );

    // 3. Chinese Pinyin: "nihao " -> "你好"
    st.commit_buf.clear();
    type_ascii(&x11, dpy, root, chat_win, chat_ic, "nihao ", &mut st);
    pump_x11_events(&x11, dpy, chat_ic, &mut st, 80);
    assert!(
        st.commit_buf.contains("你好"),
        "Chinese Pinyin commit mismatch: expected 你好, got {:?}",
        st.commit_buf
    );
    println!("\nPASS_PINYIN");
    let _ = io::stdout().flush();

    // 4. Button1Mask + Shift_L must NOT toggle Latin mode (mod::NoTap).
    st.reset_counts();
    send_x11_key(
        &x11,
        dpy,
        root,
        chat_win,
        chat_ic,
        XK_SHIFT_L,
        BUTTON1_MASK,
        false,
        &mut st,
    );
    send_x11_key(
        &x11,
        dpy,
        root,
        chat_win,
        chat_ic,
        XK_SHIFT_L,
        BUTTON1_MASK | SHIFT_MASK,
        true,
        &mut st,
    );
    // Still in Chinese: typing "ni " must commit a Chinese character, not raw "ni ".
    st.commit_buf.clear();
    st.reset_counts();
    type_ascii(&x11, dpy, root, chat_win, chat_ic, "ni ", &mut st);
    pump_x11_events(&x11, dpy, chat_ic, &mut st, 80);
    assert!(
        st.fwd_presses == 0 && !st.commit_buf.is_empty(),
        "Button1Mask+Shift_L unexpectedly toggled Latin mode (fwd_p={}, commit={:?})",
        st.fwd_presses,
        st.commit_buf
    );
    println!("PASS_BUTTON_NOTAP");
    let _ = io::stdout().flush();

    // 5. Bare Shift_L tap toggles Latin mode AND balances press/release (no stuck Shift).
    st.reset_counts();
    send_x11_key(&x11, dpy, root, chat_win, chat_ic, XK_SHIFT_L, 0, false, &mut st);
    send_x11_key(
        &x11,
        dpy,
        root,
        chat_win,
        chat_ic,
        XK_SHIFT_L,
        SHIFT_MASK,
        true,
        &mut st,
    );
    assert!(
        st.fwd_presses == 1 && st.fwd_releases == 1,
        "bare Shift_L release was not balanced (fwd_p={}, fwd_r={})",
        st.fwd_presses,
        st.fwd_releases
    );
    // Now in Shift-English: 'a' passes through to client!
    st.reset_counts();
    type_ascii(&x11, dpy, root, chat_win, chat_ic, "a", &mut st);
    assert!(
        st.fwd_presses == 1 && st.fwd_releases == 1,
        "Shift-English did not pass 'a' through (fwd_p={}, fwd_r={})",
        st.fwd_presses,
        st.fwd_releases
    );
    // Tap Shift_L again to return to Chinese.
    send_x11_key(&x11, dpy, root, chat_win, chat_ic, XK_SHIFT_L, 0, false, &mut st);
    send_x11_key(
        &x11,
        dpy,
        root,
        chat_win,
        chat_ic,
        XK_SHIFT_L,
        SHIFT_MASK,
        true,
        &mut st,
    );
    println!("PASS_SHIFT_TAP");
    let _ = io::stdout().flush();

    // 6. Xutf8ResetIC commits unfinished Chinese composition cleanly.
    st.reset_counts();
    type_ascii(&x11, dpy, root, chat_win, chat_ic, "ni", &mut st);
    let reset_ptr = (x11.Xutf8ResetIC)(chat_ic);
    assert!(!reset_ptr.is_null(), "Xutf8ResetIC returned NULL");
    let reset_str = CStr::from_ptr(reset_ptr).to_string_lossy().into_owned();
    (x11.XFree)(reset_ptr as *mut c_void);
    assert_eq!(reset_str, "ni", "Xutf8ResetIC mismatch");
    println!("PASS_RESET_IC");
    let _ = io::stdout().flush();

    // 7. Per-app language memory: Game window (WM_CLASS=XimGameApp) starts in English, passes WASD untouched.
    let game_win = (x11.XCreateSimpleWindow)(dpy, root, 100, 100, 400, 300, 0, 0, 0);
    let game_name = CString::new("xim-game").unwrap();
    let game_class = CString::new("XimGameApp").unwrap();
    let mut gh = XClassHint {
        res_name: game_name.as_ptr() as *mut c_char,
        res_class: game_class.as_ptr() as *mut c_char,
    };
    (x11.XSetClassHint)(dpy, game_win, &mut gh);
    (x11.XMapWindow)(dpy, game_win);
    (x11.XSync)(dpy, 0);

    let game_ic = (x11.XCreateIC)(
        im,
        XN_INPUT_STYLE.as_ptr() as *const c_char,
        XIM_PREEDIT_NOTHING | XIM_STATUS_NOTHING,
        XN_CLIENT_WINDOW.as_ptr() as *const c_char,
        game_win,
        XN_FOCUS_WINDOW.as_ptr() as *const c_char,
        game_win,
        ptr::null::<c_void>(),
    );
    assert!(!game_ic.is_null(), "XCreateIC(gameIc) failed");
    let _ = (x11.XGetICValues)(
        game_ic,
        XN_FILTER_EVENTS.as_ptr() as *const c_char,
        &mut filter_mask as *mut c_ulong,
        ptr::null::<c_void>(),
    );
    pump_x11_events(&x11, dpy, game_ic, &mut st, 30);

    (x11.XUnsetICFocus)(chat_ic);
    (x11.XSetICFocus)(game_ic);
    (x11.XSync)(dpy, 0);

    st.reset_counts();
    type_ascii(&x11, dpy, root, game_win, game_ic, "wasd", &mut st);
    assert!(
        st.fwd_presses == 4 && st.fwd_releases == 4,
        "Game keys WASD were not forwarded untouched (fwd_p={}, fwd_r={})",
        st.fwd_presses,
        st.fwd_releases
    );
    println!("PASS_GAME_KEYS_AND_PER_APP");
    let _ = io::stdout().flush();

    // 8. Switch focus back to chatIc -> restored Chinese; signal parent to switch to Japanese, then type "nihongo \n".
    (x11.XUnsetICFocus)(game_ic);
    (x11.XSetICFocus)(chat_ic);
    (x11.XSync)(dpy, 0);
    println!("READY_FOR_JA");
    let _ = io::stdout().flush();

    let mut line = String::new();
    let nread = io::stdin().read_line(&mut line).expect("read stdin for JA step");
    assert!(nread > 0, "parent closed stdin before JA step");

    st.commit_buf.clear();
    st.reset_counts();
    type_ascii(&x11, dpy, root, chat_win, chat_ic, "nihongo \n", &mut st);
    pump_x11_events(&x11, dpy, chat_ic, &mut st, 80);
    assert!(
        st.commit_buf.contains("日本語"),
        "Japanese commit mismatch: expected 日本語, got {:?}",
        st.commit_buf
    );
    println!("PASS_JAPANESE");
    let _ = io::stdout().flush();

    (x11.XDestroyIC)(game_ic);
    (x11.XDestroyIC)(chat_ic);
    (x11.XFreeFontSet)(dpy, fontset);
    (x11.XCloseIM)(im);
    (x11.XDestroyWindow)(dpy, game_win);
    (x11.XDestroyWindow)(dpy, chat_win);
    (x11.XCloseDisplay)(dpy);
}

#[test]
#[ignore = "internal libX11 subprocess entry point invoked by xim_xvfb_end_to_end"]
fn xim_x11_client_helper() {
    let Ok(mode) = env::var("SEBTYPE_XIM_CLIENT_MODE") else {
        // When invoked via `cargo test --test xim_xvfb_test -- --ignored`, this helper is a no-op
        // unless spawned explicitly by `xim_xvfb_end_to_end` with `SEBTYPE_XIM_CLIENT_MODE`.
        return;
    };
    // SAFETY: runs the isolated libX11 XIM client sequence in a fresh subprocess.
    unsafe {
        run_x11_client(&mode);
    }
}

// --- Orchestrator helpers ---

fn pick_free_display() -> (String, String) {
    for num in 91..199 {
        let sock = format!("/tmp/.X11-unix/X{num}");
        let lock = format!("/tmp/.X{num}-lock");
        if !Path::new(&sock).exists() && !Path::new(&lock).exists() {
            return (format!(":{num}"), sock);
        }
    }
    panic!("No free X11 display number found in :91..:198");
}

fn start_xvfb(display: &str, x11_sock: &str) -> ChildGuard {
    let child = Command::new("Xvfb")
        .args([display, "-screen", "0", "1280x720x24", "-nolisten", "tcp"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to launch Xvfb (is xorg-x11-server-Xvfb installed?)");
    let mut guard = ChildGuard::new_quiet("Xvfb", child);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if Path::new(x11_sock).exists() {
            return guard;
        }
        if let Some(c) = guard.child_mut() {
            if let Ok(Some(status)) = c.try_wait() {
                guard.terminate_and_dump_stderr();
                panic!("Xvfb exited early with {status}");
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    guard.terminate_and_dump_stderr();
    panic!("Timed out waiting for Xvfb socket {x11_sock}");
}

fn spawn_client_cmd(mode: &str, display: &str) -> Command {
    let exe = env::current_exe().expect("resolve current test executable");
    let mut cmd = Command::new(exe);
    cmd.args([
        "--exact",
        "xim_x11_client_helper",
        "--ignored",
        "--nocapture",
    ])
    .env("SEBTYPE_XIM_CLIENT_MODE", mode)
    .env("DISPLAY", display)
    .env("XMODIFIERS", "@im=sebtype")
    .env("LC_ALL", "C.UTF-8")
    .env("LANG", "C.UTF-8")
    .env_remove("WAYLAND_DISPLAY")
    .env_remove("WAYLAND_SOCKET");
    cmd
}

fn run_check_servers(display: &str) -> bool {
    let out = spawn_client_cmd("check-servers", display)
        .output()
        .expect("run libX11 check-servers subprocess");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "check-servers failed with {}\nstdout={stdout}\nstderr={stderr}",
        out.status
    );
    for line in stdout.lines() {
        if let Some(v) = line.trim().strip_prefix("XIM_SERVERS_RESULT=") {
            return v == "1";
        }
    }
    panic!("check-servers did not print XIM_SERVERS_RESULT\nstdout={stdout}\nstderr={stderr}");
}

#[test]
#[ignore = "requires live dbus-run-session, Xvfb, libX11.so.6, and built sebtype-im binary"]
fn xim_xvfb_end_to_end() {
    if run_under_private_dbus_if_needed("xim_xvfb_end_to_end") {
        return;
    }

    let daemon_bin = find_sebtype_im_bin();
    let root = repo_root();

    let tmp = ScopedTempDir::new("xim-xvfb");
    let (cfg_dir, data_dir, share_dir) = setup_test_assets(tmp.path(), &root, true);

    let (display, x11_sock) = pick_free_display();
    let mut xvfb = start_xvfb(&display, &x11_sock);

    let mut daemon = spawn_daemon(
        &daemon_bin,
        &cfg_dir,
        &data_dir,
        &share_dir,
        false,
        &[
            ("DISPLAY", &display),
            ("XMODIFIERS", "@im=sebtype"),
            ("LC_ALL", "C.UTF-8"),
            ("LANG", "C.UTF-8"),
        ],
        &["WAYLAND_DISPLAY", "WAYLAND_SOCKET"],
    );

    let bus = BusConn::open_user().expect("open session bus");

    wait_until(&[&bus], Duration::from_secs(5), "dev.sebb.SebType", || {
        bus.name_has_owner("dev.sebb.SebType")
    });
    wait_until(
        &[&bus],
        Duration::from_secs(5),
        "xim_server=active in DebugInfo",
        || ctrl_debug_info(&bus).contains("xim_server=active"),
    );

    assert!(
        run_check_servers(&display),
        "expected @server=sebtype in XIM_SERVERS"
    );
    println!("PASS XIM_SERVERS registration + DebugInfo");

    // Run full interactive pure-Rust libX11 test client.
    {
        let mut cli = spawn_client_cmd("full", &display)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn full libX11 client");
        let stdout = cli.stdout.take().expect("client stdout");
        let mut stdin = cli.stdin.take().expect("client stdin");
        let mut seen = Vec::new();
        let reader = BufReader::new(stdout);
        for line_res in reader.lines() {
            let line = line_res.expect("read client stdout line");
            let trimmed = line.trim().to_string();
            seen.push(trimmed.clone());
            if trimmed == "READY_FOR_JA" {
                let st = ctrl_state(&bus);
                assert_eq!(
                    st.lang, "zh",
                    "expected restored zh on chatIc, got {st:?}"
                );
                ctrl_set_language(&bus, "ja");
                stdin.write_all(b"go\n").expect("write go to client stdin");
                stdin.flush().expect("flush client stdin");
            }
        }
        let mut cli_guard = ChildGuard::new("xim_x11_client(full)", cli);
        let status = cli_guard
            .wait_timeout(Duration::from_secs(15))
            .expect("wait for full libX11 client");
        assert!(
            status.success(),
            "xim_x11_client(full) exited {status}\nstdout={seen:?}"
        );
        for marker in [
            "PASS_PINYIN",
            "PASS_BUTTON_NOTAP",
            "PASS_SHIFT_TAP",
            "PASS_RESET_IC",
            "PASS_GAME_KEYS_AND_PER_APP",
            "PASS_JAPANESE",
        ] {
            assert!(
                seen.iter().any(|l| l == marker),
                "missing {marker} in {seen:?}"
            );
        }
    }
    println!(
        "PASS real libX11 XIM typing (Pinyin, ButtonMask NoTap, Shift tap, ResetIC, Game WASD, Per-App, Japanese)"
    );

    wait_until(
        &[&bus],
        Duration::from_secs(5),
        "clean disconnect zero clients/ics",
        || {
            let dbg = ctrl_debug_info(&bus);
            dbg.contains("xim_clients=0") && dbg.contains("xim_ics=0")
        },
    );

    // Abrupt client exit without XDestroyIC / XCloseIM -> DestroyNotify cleanup.
    {
        let mut abrupt = spawn_client_cmd("abrupt-exit", &display)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn abrupt-exit libX11 client");
        let stdout = abrupt.stdout.take().expect("abrupt stdout");
        let mut abrupt_guard = ChildGuard::new("xim_x11_client(abrupt-exit)", abrupt);
        let mut reader = BufReader::new(stdout);
        let mut saw_ready = false;
        let mut seen_lines = Vec::new();
        let mut buf = String::new();
        while reader.read_line(&mut buf).expect("read abrupt stdout") > 0 {
            let trimmed = buf.trim().to_string();
            seen_lines.push(trimmed.clone());
            if trimmed == "READY" {
                saw_ready = true;
                break;
            }
            buf.clear();
        }
        if !saw_ready {
            abrupt_guard.terminate_and_dump_stderr();
            panic!("abrupt client did not print READY; stdout={seen_lines:?}");
        }
        let dbg_mid = ctrl_debug_info(&bus);
        assert!(
            dbg_mid.contains("xim_clients=1") && dbg_mid.contains("xim_ics=1"),
            "expected xim_clients=1 and xim_ics=1 while abrupt client is alive, got {dbg_mid}"
        );
        let status = abrupt_guard
            .wait_timeout(Duration::from_secs(5))
            .expect("wait for abrupt client exit");
        assert!(status.success(), "abrupt client exited with {status}");
    }
    wait_until(
        &[&bus],
        Duration::from_secs(5),
        "abrupt client DestroyNotify cleanup",
        || {
            let dbg = ctrl_debug_info(&bus);
            dbg.contains("xim_clients=0") && dbg.contains("xim_ics=0")
        },
    );
    println!("PASS abrupt client disconnect DestroyNotify cleanup");

    // XWayland/Xvfb crash & restart resilience: daemon stays alive, enters reconnecting, and reconnects cleanly.
    xvfb.terminate();
    wait_until(
        &[&bus],
        Duration::from_secs(5),
        "xim_server=reconnecting after Xvfb crash",
        || ctrl_debug_info(&bus).contains("xim_server=reconnecting"),
    );
    xvfb = start_xvfb(&display, &x11_sock);
    wait_until(
        &[&bus],
        Duration::from_secs(8),
        "xim_server + X11Popup reconnect after Xvfb restart",
        || {
            let dbg = ctrl_debug_info(&bus);
            dbg.contains("xim_server=active") && dbg.contains("popup_x11=true")
        },
    );
    assert!(
        run_check_servers(&display),
        "expected @server=sebtype re-registered after Xvfb restart"
    );
    println!("PASS XWayland/Xvfb disconnect & reconnect resilience (XimServer + X11Popup)");

    // Clean Quit removes @server=sebtype from root XIM_SERVERS.
    ctrl_quit(&bus);
    let status = daemon
        .wait_timeout(Duration::from_secs(10))
        .expect("wait for sebtype-im exit on Quit");
    assert!(status.success(), "sebtype-im exited with {status}");
    assert!(
        !run_check_servers(&display),
        "expected @server=sebtype removed from XIM_SERVERS on Quit"
    );
    println!("PASS Control1.Quit removes @server=sebtype from XIM_SERVERS");

    drop(xvfb);
    println!("ALL XIM XVFB LIBX11 TESTS PASSED");
}
