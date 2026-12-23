// Shared helpers for SebType's pure-Rust Linux daemon end-to-end integration tests.
// Apache-2.0, SebType.
#![allow(dead_code)]

use std::env;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fs::{self, DirBuilder};
use std::io::{self, Read};
use std::os::unix::fs::{symlink, DirBuilderExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sebtype_linux_im::ffi::libc_sys;
use sebtype_linux_im::ffi::systemd::{
    sd_bus, sd_bus_error, sd_bus_flush_close_unref, sd_bus_message, sd_bus_message_append_basic,
    sd_bus_message_read_basic, sd_bus_message_unref, sd_bus_open_user,
};

extern "C" {
    pub fn sd_bus_process(bus: *mut sd_bus, ret: *mut *mut sd_bus_message) -> c_int;
    pub fn sd_bus_message_new_method_call(
        bus: *mut sd_bus,
        ret: *mut *mut sd_bus_message,
        destination: *const c_char,
        path: *const c_char,
        interface: *const c_char,
        member: *const c_char,
    ) -> c_int;
    pub fn sd_bus_call(
        bus: *mut sd_bus,
        m: *mut sd_bus_message,
        usec: u64,
        ret_error: *mut sd_bus_error,
        ret_reply: *mut *mut sd_bus_message,
    ) -> c_int;
    pub fn sd_bus_error_free(e: *mut sd_bus_error);
    pub fn sd_bus_message_read_array(
        m: *mut sd_bus_message,
        ty: c_char,
        ret_ptr: *mut *const c_void,
        ret_size: *mut usize,
    ) -> c_int;
    pub fn sd_bus_message_get_path(m: *mut sd_bus_message) -> *const c_char;
    pub fn sd_bus_message_get_interface(m: *mut sd_bus_message) -> *const c_char;
    pub fn sd_bus_message_get_member(m: *mut sd_bus_message) -> *const c_char;
}

pub const DBUS_TIMEOUT_USEC: u64 = 10_000_000;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Guard against hijacking a live desktop session bus: if not already running under a private
/// `dbus-run-session`, re-invoke just `test_name` inside `dbus-run-session` and return `true`
/// so the outer test returns immediately after verifying the inner run succeeded.
pub fn run_under_private_dbus_if_needed(test_name: &str) -> bool {
    if env::var("SEBTYPE_TEST_PRIVATE_BUS").as_deref() == Ok("1") {
        return false;
    }
    let exe = env::current_exe().expect("resolve current test executable");
    let status = Command::new("dbus-run-session")
        .arg("--")
        .arg(&exe)
        .arg("--exact")
        .arg(test_name)
        .arg("--ignored")
        .arg("--nocapture")
        .env("SEBTYPE_TEST_PRIVATE_BUS", "1")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .status()
        .expect("failed to launch dbus-run-session (is dbus-daemon installed?)");
    assert!(
        status.success(),
        "private dbus-run-session run of {test_name} failed with {status}"
    );
    true
}

pub fn repo_root() -> PathBuf {
    if let Ok(p) = env::var("SEBTYPE_REPO_ROOT") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|_| manifest_dir.join("../.."))
}

pub fn expected_version(root: &Path) -> String {
    fs::read_to_string(root.join("VERSION"))
        .expect("read repo VERSION")
        .trim()
        .to_string()
}

pub fn find_sebtype_im_bin() -> PathBuf {
    for var in ["SEBTYPE_IM_BIN", "SEBTYPE_IM"] {
        if let Ok(val) = env::var(var) {
            if !val.is_empty() {
                let p = PathBuf::from(val);
                assert!(
                    p.is_file(),
                    "{var} points to non-existent binary: {}",
                    p.display()
                );
                return p;
            }
        }
    }
    if let Some(cargo_bin) = option_env!("CARGO_BIN_EXE_sebtype-im") {
        let p = PathBuf::from(cargo_bin);
        if p.is_file() {
            return p;
        }
    }
    let installed = PathBuf::from("/usr/bin/sebtype-im");
    if installed.is_file() {
        return installed;
    }
    panic!("could not locate sebtype-im binary; set SEBTYPE_IM_BIN or build the sebtype-im target");
}

pub struct ScopedTempDir {
    path: PathBuf,
}

impl ScopedTempDir {
    pub fn new(prefix: &str) -> Self {
        let base = env::temp_dir();
        let pid = std::process::id();
        for _ in 0..64 {
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = base.join(format!("sebtype-{prefix}-{pid}-{nanos:x}-{seq}"));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self { path },
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create scoped temp dir {} failed: {e}", path.display()),
            }
        }
        panic!("failed to allocate unique temp dir for prefix {prefix:?} after 64 attempts");
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScopedTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn setup_test_assets(
    tmp: &Path,
    root: &Path,
    include_logo: bool,
) -> (PathBuf, PathBuf, PathBuf) {
    let cfg_dir = tmp.join("config");
    let data_dir = tmp.join("data");
    let share_dir = tmp.join("share");
    let assets_dir = share_dir.join("sebtype");
    fs::create_dir_all(&cfg_dir).expect("create config dir");
    fs::create_dir_all(&data_dir).expect("create data dir");
    fs::create_dir_all(&assets_dir).expect("create assets dir");

    let mut links: Vec<(&str, &str)> = vec![
        ("data/chinese/zh.dict", "zh.dict"),
        ("data/wubi/wb86.dict", "wb86.dict"),
        ("data/japanese/ja.dict", "ja.dict"),
        ("engines/sebtype-lm/chinese.sblm", "chinese.sblm"),
        ("engines/sebtype-lm/japanese.sblm", "japanese.sblm"),
        ("pc/icons", "tray"),
    ];
    if include_logo {
        links.push(("windows/data/sebtype-logo.png", "picnic-pig.png"));
    }

    for (rel, name) in links {
        let src = root.join(rel);
        let dst = assets_dir.join(name);
        symlink(&src, &dst).unwrap_or_else(|e| {
            panic!("symlink {} -> {} failed: {e}", src.display(), dst.display())
        });
    }
    (cfg_dir, data_dir, share_dir)
}

/// RAII child process guard that sends SIGTERM (and SIGKILL after 5 s) if still running on Drop,
/// and prints captured stderr when requested or on panic.
pub struct ChildGuard {
    name: &'static str,
    child: Option<Child>,
    quiet_stderr_on_stop: bool,
}

impl ChildGuard {
    pub fn new(name: &'static str, child: Child) -> Self {
        Self {
            name,
            child: Some(child),
            quiet_stderr_on_stop: false,
        }
    }

    pub fn new_quiet(name: &'static str, child: Child) -> Self {
        Self {
            name,
            child: Some(child),
            quiet_stderr_on_stop: true,
        }
    }

    pub fn child_mut(&mut self) -> Option<&mut Child> {
        self.child.as_mut()
    }

    pub fn wait_timeout(&mut self, timeout: Duration) -> Result<std::process::ExitStatus, String> {
        let child = self
            .child
            .as_mut()
            .ok_or_else(|| format!("{} already waited", self.name))?;
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    // Child was just reaped by `try_wait()` above; Drop cleans up any other path.
                    #[allow(clippy::zombie_processes)]
                    let mut c = self.child.take().unwrap();
                    if !self.quiet_stderr_on_stop || !status.success() {
                        Self::dump_stderr(self.name, &mut c);
                    }
                    return Ok(status);
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        return Err(format!("timed out waiting for {}", self.name));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(format!("try_wait({}) failed: {e}", self.name)),
            }
        }
    }

    pub fn terminate(&mut self) {
        self.terminate_impl(self.quiet_stderr_on_stop);
    }

    pub fn terminate_and_dump_stderr(&mut self) {
        self.terminate_impl(false);
    }

    fn terminate_impl(&mut self, quiet: bool) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if child.try_wait().ok().flatten().is_none() {
            let pid = child.id() as libc_sys::pid_t;
            // SAFETY: pid belongs to our live child process not yet reaped.
            unsafe {
                libc_sys::kill(pid, libc_sys::SIGTERM);
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if child.try_wait().ok().flatten().is_some() {
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if !quiet {
            Self::dump_stderr(self.name, &mut child);
        }
    }

    fn dump_stderr(name: &str, child: &mut Child) {
        if let Some(mut err) = child.stderr.take() {
            let mut buf = String::new();
            let _ = err.read_to_string(&mut buf);
            if !buf.trim().is_empty() {
                eprintln!("--- {name} stderr ---\n{buf}");
            }
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.terminate();
    }
}

pub fn spawn_daemon(
    bin: &Path,
    cfg_dir: &Path,
    data_dir: &Path,
    share_dir: &Path,
    headless: bool,
    extra_env: &[(&str, &str)],
    remove_env: &[&str],
) -> ChildGuard {
    let mut cmd = Command::new(bin);
    if headless {
        cmd.arg("--headless");
    }
    cmd.arg("--config-dir")
        .arg(cfg_dir)
        .arg("--data-dir")
        .arg(data_dir)
        .env(
            "XDG_DATA_DIRS",
            format!("{}:/usr/share", share_dir.display()),
        )
        .stderr(Stdio::piped());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    for k in remove_env {
        cmd.env_remove(k);
    }
    let child = cmd
        .spawn()
        .unwrap_or_else(|e| panic!("failed to spawn {}: {e}", bin.display()));
    ChildGuard::new("sebtype-im", child)
}

/// Owned `sd_bus` user-session connection with automatic `sd_bus_flush_close_unref` on drop.
pub struct BusConn {
    raw: *mut sd_bus,
}

impl BusConn {
    pub fn open_user() -> Result<Self, String> {
        let mut raw: *mut sd_bus = ptr::null_mut();
        // SAFETY: `sd_bus_open_user` initializes `raw` on success.
        let r = unsafe { sd_bus_open_user(&mut raw) };
        if r < 0 || raw.is_null() {
            return Err(format!(
                "sd_bus_open_user failed: {}",
                libc_sys::strerror_string(-r)
            ));
        }
        Ok(Self { raw })
    }

    pub fn raw(&self) -> *mut sd_bus {
        self.raw
    }

    pub fn process_all(&self) {
        if self.raw.is_null() {
            return;
        }
        loop {
            // SAFETY: `self.raw` is a live `sd_bus` connection.
            let r = unsafe { sd_bus_process(self.raw, ptr::null_mut()) };
            if r <= 0 {
                break;
            }
        }
    }

    pub fn close(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: closing and unreffing our uniquely owned connection once.
            unsafe {
                sd_bus_flush_close_unref(self.raw);
            }
            self.raw = ptr::null_mut();
        }
    }

    pub fn new_method_call(
        &self,
        dest: &str,
        path: &str,
        iface: &str,
        member: &str,
    ) -> Result<BusMessage, String> {
        let c_dest = CString::new(dest).map_err(|e| e.to_string())?;
        let c_path = CString::new(path).map_err(|e| e.to_string())?;
        let c_iface = CString::new(iface).map_err(|e| e.to_string())?;
        let c_member = CString::new(member).map_err(|e| e.to_string())?;
        let mut m: *mut sd_bus_message = ptr::null_mut();
        // SAFETY: valid `self.raw` and NUL-terminated C strings.
        let r = unsafe {
            sd_bus_message_new_method_call(
                self.raw,
                &mut m,
                c_dest.as_ptr(),
                c_path.as_ptr(),
                c_iface.as_ptr(),
                c_member.as_ptr(),
            )
        };
        if r < 0 || m.is_null() {
            return Err(format!(
                "sd_bus_message_new_method_call({dest}, {path}, {iface}.{member}) failed: {}",
                libc_sys::strerror_string(-r)
            ));
        }
        Ok(BusMessage { raw: m })
    }

    pub fn call(&self, req: &BusMessage) -> Result<BusMessage, BusError> {
        let mut err = sd_bus_error {
            name: ptr::null(),
            message: ptr::null(),
            _need_free: 0,
        };
        let mut reply: *mut sd_bus_message = ptr::null_mut();
        // SAFETY: valid bus, request message, zeroed `sd_bus_error`, and reply out-pointer.
        let r = unsafe { sd_bus_call(self.raw, req.raw, DBUS_TIMEOUT_USEC, &mut err, &mut reply) };
        if r < 0 {
            let name = unsafe { cstr_opt(err.name) };
            let message = unsafe { cstr_opt(err.message) };
            // SAFETY: frees any heap-allocated error strings owned by `err`.
            unsafe {
                sd_bus_error_free(&mut err);
            }
            return Err(BusError {
                code: -r,
                name,
                message,
            });
        }
        // SAFETY: safe even if `err` was untouched.
        unsafe {
            sd_bus_error_free(&mut err);
        }
        Ok(BusMessage { raw: reply })
    }

    pub fn call_no_args(
        &self,
        dest: &str,
        path: &str,
        iface: &str,
        member: &str,
    ) -> Result<BusMessage, BusError> {
        let req = self
            .new_method_call(dest, path, iface, member)
            .map_err(BusError::local)?;
        self.call(&req)
    }

    pub fn name_has_owner(&self, name: &str) -> bool {
        let Ok(req) = self.new_method_call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
        ) else {
            return false;
        };
        if req.append_str(name).is_err() {
            return false;
        }
        let Ok(reply) = self.call(&req) else {
            return false;
        };
        reply.read_bool().unwrap_or(false)
    }
}

impl Drop for BusConn {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Debug, Clone)]
pub struct BusError {
    pub code: c_int,
    pub name: String,
    pub message: String,
}

impl BusError {
    pub fn local(msg: String) -> Self {
        Self {
            code: 0,
            name: String::new(),
            message: msg,
        }
    }
}

impl std::fmt::Display for BusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "D-Bus error (code={}, name={:?}, message={:?})",
            self.code, self.name, self.message
        )
    }
}

/// Owned `sd_bus_message` with automatic `sd_bus_message_unref` on drop.
pub struct BusMessage {
    raw: *mut sd_bus_message,
}

impl BusMessage {
    pub fn raw(&self) -> *mut sd_bus_message {
        self.raw
    }

    pub fn append_str(&self, s: &str) -> Result<(), String> {
        let cs = CString::new(s).map_err(|e| e.to_string())?;
        // SAFETY: `self.raw` is valid and `cs` is a NUL-terminated UTF-8 C string.
        let r = unsafe {
            sd_bus_message_append_basic(self.raw, b's' as c_char, cs.as_ptr() as *const c_void)
        };
        if r < 0 {
            return Err(format!(
                "append_str failed: {}",
                libc_sys::strerror_string(-r)
            ));
        }
        Ok(())
    }

    pub fn append_bool(&self, v: bool) -> Result<(), String> {
        let b: c_int = if v { 1 } else { 0 };
        // SAFETY: `sd-bus` reads D-Bus booleans as `c_int`.
        let r = unsafe {
            sd_bus_message_append_basic(
                self.raw,
                b'b' as c_char,
                (&b as *const c_int) as *const c_void,
            )
        };
        if r < 0 {
            return Err(format!(
                "append_bool failed: {}",
                libc_sys::strerror_string(-r)
            ));
        }
        Ok(())
    }

    pub fn append_i32(&self, v: i32) -> Result<(), String> {
        // SAFETY: `self.raw` is valid and `v` is an `i32` for D-Bus `'i'`.
        let r = unsafe {
            sd_bus_message_append_basic(
                self.raw,
                b'i' as c_char,
                (&v as *const i32) as *const c_void,
            )
        };
        if r < 0 {
            return Err(format!(
                "append_i32 failed: {}",
                libc_sys::strerror_string(-r)
            ));
        }
        Ok(())
    }

    pub fn append_u32(&self, v: u32) -> Result<(), String> {
        // SAFETY: `self.raw` is valid and `v` is a `u32` for D-Bus `'u'`.
        let r = unsafe {
            sd_bus_message_append_basic(
                self.raw,
                b'u' as c_char,
                (&v as *const u32) as *const c_void,
            )
        };
        if r < 0 {
            return Err(format!(
                "append_u32 failed: {}",
                libc_sys::strerror_string(-r)
            ));
        }
        Ok(())
    }

    pub fn read_str(&self) -> Result<String, String> {
        // SAFETY: `self.raw` is a live owned `sd_bus_message` pointer.
        unsafe { read_basic_string(self.raw, b's') }
    }

    pub fn read_object_path(&self) -> Result<String, String> {
        // SAFETY: `self.raw` is a live owned `sd_bus_message` pointer.
        unsafe { read_basic_string(self.raw, b'o') }
    }

    pub fn read_bool(&self) -> Result<bool, String> {
        // SAFETY: `self.raw` is a live owned `sd_bus_message` pointer.
        unsafe { read_basic_bool(self.raw) }
    }

    pub fn read_u32(&self) -> Result<u32, String> {
        // SAFETY: `self.raw` is a live owned `sd_bus_message` pointer.
        unsafe { read_basic_u32(self.raw) }
    }

    pub fn read_i32(&self) -> Result<i32, String> {
        // SAFETY: `self.raw` is a live owned `sd_bus_message` pointer.
        unsafe { read_basic_i32(self.raw) }
    }
}

impl Drop for BusMessage {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: unreffing our owned message pointer once.
            unsafe {
                sd_bus_message_unref(self.raw);
            }
            self.raw = ptr::null_mut();
        }
    }
}

pub unsafe fn cstr_opt(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

pub unsafe fn read_basic_string(m: *mut sd_bus_message, ty: u8) -> Result<String, String> {
    let mut p: *const c_char = ptr::null();
    let r = sd_bus_message_read_basic(
        m,
        ty as c_char,
        (&mut p as *mut *const c_char) as *mut c_void,
    );
    if r <= 0 {
        return Err(format!("read_basic({}) failed: r={r}", ty as char));
    }
    Ok(cstr_opt(p))
}

pub unsafe fn read_basic_bool(m: *mut sd_bus_message) -> Result<bool, String> {
    let mut b: c_int = 0;
    let r = sd_bus_message_read_basic(m, b'b' as c_char, (&mut b as *mut c_int) as *mut c_void);
    if r <= 0 {
        return Err(format!("read_basic(b) failed: r={r}"));
    }
    Ok(b != 0)
}

pub unsafe fn read_basic_u32(m: *mut sd_bus_message) -> Result<u32, String> {
    let mut v: u32 = 0;
    let r = sd_bus_message_read_basic(m, b'u' as c_char, (&mut v as *mut u32) as *mut c_void);
    if r <= 0 {
        return Err(format!("read_basic(u) failed: r={r}"));
    }
    Ok(v)
}

pub unsafe fn read_basic_i32(m: *mut sd_bus_message) -> Result<i32, String> {
    let mut v: i32 = 0;
    let r = sd_bus_message_read_basic(m, b'i' as c_char, (&mut v as *mut i32) as *mut c_void);
    if r <= 0 {
        return Err(format!("read_basic(i) failed: r={r}"));
    }
    Ok(v)
}

/// Pumps all provided `BusConn`s for `duration`.
pub fn pump_buses(buses: &[&BusConn], duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        for b in buses {
            b.process_all();
        }
        thread::sleep(Duration::from_millis(5));
    }
    for b in buses {
        b.process_all();
    }
}

/// Polls `pred` while pumping `buses` until `pred()` returns `true` or `timeout` elapses.
pub fn wait_until<F>(buses: &[&BusConn], timeout: Duration, desc: &str, mut pred: F)
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        for b in buses {
            b.process_all();
        }
        if pred() {
            return;
        }
        if Instant::now() >= deadline {
            panic!("Timed out waiting for {desc}");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

// --- dev.sebb.SebType.Control1 client helpers ---

const CTRL_DEST: &str = "dev.sebb.SebType";
const CTRL_PATH: &str = "/dev/sebb/SebType";
const CTRL_IFACE: &str = "dev.sebb.SebType.Control1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlState {
    pub lang: String,
    pub latin: bool,
    pub alt: bool,
    pub icon: String,
}

pub fn ctrl_version(bus: &BusConn) -> String {
    let reply = bus
        .call_no_args(CTRL_DEST, CTRL_PATH, CTRL_IFACE, "Version")
        .expect("Control1.Version");
    reply.read_str().expect("parse Version")
}

pub fn ctrl_state(bus: &BusConn) -> ControlState {
    let reply = bus
        .call_no_args(CTRL_DEST, CTRL_PATH, CTRL_IFACE, "State")
        .expect("Control1.State");
    let lang = reply.read_str().expect("parse State.lang");
    let latin = reply.read_bool().expect("parse State.latin");
    let alt = reply.read_bool().expect("parse State.alt");
    let icon = reply.read_str().expect("parse State.icon");
    ControlState {
        lang,
        latin,
        alt,
        icon,
    }
}

pub fn ctrl_set_language(bus: &BusConn, lang: &str) {
    let req = bus
        .new_method_call(CTRL_DEST, CTRL_PATH, CTRL_IFACE, "SetLanguage")
        .expect("new SetLanguage");
    req.append_str(lang).expect("append lang");
    bus.call(&req).expect("Control1.SetLanguage");
}

pub fn ctrl_forget(bus: &BusConn, lang: &str) -> String {
    let req = bus
        .new_method_call(CTRL_DEST, CTRL_PATH, CTRL_IFACE, "Forget")
        .expect("new Forget");
    req.append_str(lang).expect("append lang");
    let reply = bus.call(&req).expect("Control1.Forget");
    reply.read_str().expect("parse Forget reply")
}

pub fn ctrl_reload_config(bus: &BusConn) {
    bus.call_no_args(CTRL_DEST, CTRL_PATH, CTRL_IFACE, "ReloadConfig")
        .expect("Control1.ReloadConfig");
}

pub fn ctrl_deploy(bus: &BusConn, rebuild: bool) {
    let req = bus
        .new_method_call(CTRL_DEST, CTRL_PATH, CTRL_IFACE, "Deploy")
        .expect("new Deploy");
    req.append_bool(rebuild).expect("append rebuild");
    bus.call(&req).expect("Control1.Deploy");
}

pub fn ctrl_reload_japanese(bus: &BusConn, rebuild: bool) {
    let req = bus
        .new_method_call(CTRL_DEST, CTRL_PATH, CTRL_IFACE, "ReloadJapanese")
        .expect("new ReloadJapanese");
    req.append_bool(rebuild).expect("append rebuild");
    bus.call(&req).expect("Control1.ReloadJapanese");
}

pub fn ctrl_save(bus: &BusConn) {
    bus.call_no_args(CTRL_DEST, CTRL_PATH, CTRL_IFACE, "Save")
        .expect("Control1.Save");
}

pub fn ctrl_debug_info(bus: &BusConn) -> String {
    let reply = bus
        .call_no_args(CTRL_DEST, CTRL_PATH, CTRL_IFACE, "DebugInfo")
        .expect("Control1.DebugInfo");
    reply.read_str().expect("parse DebugInfo")
}

pub fn ctrl_quit(bus: &BusConn) {
    bus.call_no_args(CTRL_DEST, CTRL_PATH, CTRL_IFACE, "Quit")
        .expect("Control1.Quit");
}
