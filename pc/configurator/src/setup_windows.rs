//! Windows machine & user setup, migration, backup, and undo subcommands (`--setup-windows`),
//! invoked by the thin `pc/windows/setup/setup.ps1` wrapper (#870 Phase 2).
//!
//! PowerShell 5.1 only handles the `International` module language-list cmdlets
//! (`Get-WinUserLanguageList`, `Set-WinUserLanguageList`, `Get/Set-WinDefaultInputMethodOverride`,
//! `Get/Set-WinLanguageBarOption`); all state tracking (`setup.json`), backups, registry updates,
//! Task Scheduler registration, Credential Manager cleanup, unsynced word preservation, migration,
//! and uninstall rollback live here in Rust.

use crate::setup_common::{
    compute_default_im_action, compute_removed_languages, compute_win_target_languages,
    filter_sebtype_tips, format_win_languages, parse_inno_selected_tasks, parse_win_languages,
    parse_win_snapshot, plan_chinese_removal, remove_dir_if_empty, remove_ja_words,
    remove_zh_words, resolve_win_user_want, restore_unsynced_words, sync_before_removal_with,
    timestamp_now, update_check_task_xml, win_chosen_from_langs, PendingWinWant, WinSetupState,
    WinSnapshot, WinUserPlan, WIN_CLSID, WIN_EN_CLSID, WIN_EN_PROFILE, WIN_JA_PROFILE,
    WIN_MOZC_CLSID, WIN_TOGGLE_NAMES, WIN_WB_PROFILE, WIN_WEASEL_CLSID, WIN_ZH_PROFILE,
};
use std::{
    collections::BTreeMap,
    env, fs, io,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr, thread,
    time::{Duration, Instant},
};

const NO_WINDOW: u32 = 0x0800_0000;

// ============================================================================
// Minimal Win32 FFI helpers (advapi32, user32, kernel32; zero extra crates)
// ============================================================================

#[allow(non_snake_case)]
mod win32 {
    use super::*;
    use std::ffi::c_void;

    #[allow(clippy::upper_case_acronyms)]
    pub type HKEY = isize;
    // Win32 predefined HKEY handles are sign-extended 32-bit values on 64-bit Windows (`(HKEY)(ULONG_PTR)(LONG)0x8000000x`).
    pub const HKEY_CURRENT_USER: HKEY = (0x8000_0001_u32 as i32) as isize;
    pub const HKEY_LOCAL_MACHINE: HKEY = (0x8000_0002_u32 as i32) as isize;

    const KEY_READ: u32 = 0x20019;
    const KEY_WRITE: u32 = 0x20006;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    const REG_DWORD: u32 = 4;
    const ERROR_SUCCESS: u32 = 0;
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_NO_MORE_ITEMS: u32 = 259;

    const SPI_SETLANGTOGGLE: u32 = 0x005B;
    const CRED_TYPE_GENERIC: u32 = 1;

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const SYNCHRONIZE: u32 = 0x0010_0000;

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: HKEY,
            subkey: *const u16,
            options: u32,
            sam: u32,
            result: *mut HKEY,
        ) -> u32;
        fn RegCreateKeyExW(
            hkey: HKEY,
            subkey: *const u16,
            reserved: u32,
            class: *const u16,
            options: u32,
            sam: u32,
            sec: *const c_void,
            result: *mut HKEY,
            disposition: *mut u32,
        ) -> u32;
        fn RegQueryValueExW(
            hkey: HKEY,
            name: *const u16,
            reserved: *const u32,
            val_type: *mut u32,
            data: *mut u8,
            data_len: *mut u32,
        ) -> u32;
        fn RegSetValueExW(
            hkey: HKEY,
            name: *const u16,
            reserved: u32,
            val_type: u32,
            data: *const u8,
            data_len: u32,
        ) -> u32;
        fn RegDeleteValueW(hkey: HKEY, name: *const u16) -> u32;
        fn RegDeleteTreeW(hkey: HKEY, subkey: *const u16) -> u32;
        fn RegEnumKeyExW(
            hkey: HKEY,
            index: u32,
            name: *mut u16,
            name_len: *mut u32,
            reserved: *const u32,
            class: *mut u16,
            class_len: *mut u32,
            last_write: *mut c_void,
        ) -> u32;
        fn RegCloseKey(hkey: HKEY) -> u32;
        fn CredDeleteW(target: *const u16, cred_type: u32, flags: u32) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn SystemParametersInfoW(
            action: u32,
            param: u32,
            pv_param: *mut c_void,
            win_ini: u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn ProcessIdToSessionId(pid: u32, session_id: *mut u32) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Process32FirstW(snapshot: *mut c_void, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: *mut c_void, entry: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn QueryFullProcessImageNameW(
            process: *mut c_void,
            flags: u32,
            exe_name: *mut u16,
            size: *mut u32,
        ) -> i32;
        fn TerminateProcess(process: *mut c_void, exit_code: u32) -> i32;
        fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct RegKey(HKEY);
    impl Drop for RegKey {
        fn drop(&mut self) {
            // SAFETY: `self.0` is an open Win32 registry key handle owned by `self`.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    struct WinHandle(*mut c_void);
    impl WinHandle {
        fn from_raw(handle: *mut c_void) -> Option<Self> {
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(Self(handle))
            }
        }
    }
    impl Drop for WinHandle {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid, non-null Win32 kernel handle owned by `self`.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn open_key(root: HKEY, subkey: &str, sam: u32) -> Option<RegKey> {
        let w = to_wide(subkey);
        let mut h: HKEY = 0;
        // SAFETY: `w` is a NUL-terminated UTF-16 subkey path and `h` is a valid out-pointer.
        let rc = unsafe { RegOpenKeyExW(root, w.as_ptr(), 0, sam, &mut h) };
        (rc == ERROR_SUCCESS).then_some(RegKey(h))
    }

    fn create_key(root: HKEY, subkey: &str) -> io::Result<RegKey> {
        let w = to_wide(subkey);
        let mut h: HKEY = 0;
        let mut disp: u32 = 0;
        // SAFETY: `w` is a NUL-terminated UTF-16 subkey path; `h` and `disp` are valid out-pointers.
        let rc = unsafe {
            RegCreateKeyExW(
                root,
                w.as_ptr(),
                0,
                ptr::null(),
                0,
                KEY_WRITE,
                ptr::null(),
                &mut h,
                &mut disp,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        Ok(RegKey(h))
    }

    pub fn reg_key_exists(root: HKEY, subkey: &str) -> bool {
        open_key(root, subkey, KEY_READ).is_some()
    }

    pub fn reg_ensure_key(root: HKEY, subkey: &str) -> io::Result<()> {
        let _key = create_key(root, subkey)?;
        Ok(())
    }

    pub fn reg_get_string(root: HKEY, subkey: &str, name: &str) -> Option<String> {
        let key = open_key(root, subkey, KEY_READ)?;
        let wn = to_wide(name);
        let mut ty: u32 = 0;
        let mut len: u32 = 0;
        // SAFETY: `key.0` is an open registry handle, `wn` is NUL-terminated UTF-16, and null
        // data pointer queries the required byte length into `len`.
        let rc = unsafe {
            RegQueryValueExW(
                key.0,
                wn.as_ptr(),
                ptr::null(),
                &mut ty,
                ptr::null_mut(),
                &mut len,
            )
        };
        if rc != ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        // SAFETY: `buf` has exact length `len` queried above for `RegQueryValueExW`.
        let rc = unsafe {
            RegQueryValueExW(
                key.0,
                wn.as_ptr(),
                ptr::null(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }
        let words: Vec<u16> = buf[..len as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let trimmed = words
            .iter()
            .position(|&c| c == 0)
            .map_or(&words[..], |i| &words[..i]);
        Some(String::from_utf16_lossy(trimmed))
    }

    pub fn reg_set_string(root: HKEY, subkey: &str, name: &str, value: &str) -> io::Result<()> {
        let key = create_key(root, subkey)?;
        let wn = to_wide(name);
        let wv = to_wide(value);
        let bytes: Vec<u8> = wv.iter().flat_map(|w| w.to_le_bytes()).collect();
        // SAFETY: `key.0` is open for `KEY_WRITE`, `wn` is NUL-terminated UTF-16, and `bytes`
        // holds the NUL-terminated UTF-16LE string payload.
        let rc = unsafe {
            RegSetValueExW(
                key.0,
                wn.as_ptr(),
                0,
                REG_SZ,
                bytes.as_ptr(),
                bytes.len() as u32,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        Ok(())
    }

    pub fn reg_set_dword(root: HKEY, subkey: &str, name: &str, value: u32) -> io::Result<()> {
        let key = create_key(root, subkey)?;
        let wn = to_wide(name);
        let bytes = value.to_le_bytes();
        // SAFETY: `key.0` is open for `KEY_WRITE`, `wn` is NUL-terminated UTF-16, and `bytes`
        // holds a 4-byte little-endian `REG_DWORD`.
        let rc = unsafe {
            RegSetValueExW(
                key.0,
                wn.as_ptr(),
                0,
                REG_DWORD,
                bytes.as_ptr(),
                bytes.len() as u32,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        Ok(())
    }

    pub fn reg_delete_value(root: HKEY, subkey: &str, name: &str) {
        if let Some(key) = open_key(root, subkey, KEY_WRITE) {
            let wn = to_wide(name);
            // SAFETY: `key.0` is open for `KEY_WRITE` and `wn` is NUL-terminated UTF-16.
            unsafe {
                RegDeleteValueW(key.0, wn.as_ptr());
            }
        }
    }

    pub fn reg_delete_tree(root: HKEY, subkey: &str) {
        let w = to_wide(subkey);
        // SAFETY: `root` is a valid predefined HKEY and `w` is NUL-terminated UTF-16.
        unsafe {
            RegDeleteTreeW(root, w.as_ptr());
        }
    }

    pub fn reg_enum_subkeys(root: HKEY, subkey: &str) -> io::Result<Vec<String>> {
        let w = to_wide(subkey);
        let mut h: HKEY = 0;
        // SAFETY: `w` is NUL-terminated UTF-16 and `h` is a valid out-pointer.
        let rc = unsafe { RegOpenKeyExW(root, w.as_ptr(), 0, KEY_READ, &mut h) };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(Vec::new());
        }
        if rc != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let key = RegKey(h);
        let mut out = Vec::new();
        let mut idx = 0u32;
        loop {
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            // SAFETY: `key.0` is open for `KEY_READ` and `buf` is writable for `len` UTF-16 units.
            let rc = unsafe {
                RegEnumKeyExW(
                    key.0,
                    idx,
                    buf.as_mut_ptr(),
                    &mut len,
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(rc as i32));
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
            idx += 1;
        }
        Ok(out)
    }

    pub fn update_toggle_keys() {
        // SAFETY: `SPI_SETLANGTOGGLE` reloads the user's keyboard toggle hotkeys with no buffer.
        unsafe {
            SystemParametersInfoW(SPI_SETLANGTOGGLE, 0, ptr::null_mut(), 0);
        }
    }

    pub fn cred_delete_generic(target: &str) {
        let w = to_wide(target);
        // SAFETY: `w` is NUL-terminated UTF-16 naming a generic Credential Manager entry.
        unsafe {
            CredDeleteW(w.as_ptr(), CRED_TYPE_GENERIC, 0);
        }
    }

    pub fn current_session_id() -> Option<u32> {
        // SAFETY: `GetCurrentProcessId` is a pure read-only Win32 query.
        let pid = unsafe { GetCurrentProcessId() };
        process_session_id(pid)
    }

    pub fn process_session_id(pid: u32) -> Option<u32> {
        let mut sid = 0u32;
        // SAFETY: `sid` is a valid out-pointer for `ProcessIdToSessionId`.
        let ok = unsafe { ProcessIdToSessionId(pid, &mut sid) };
        (ok != 0).then_some(sid)
    }

    pub fn list_processes() -> Vec<(u32, String)> {
        // SAFETY: `CreateToolhelp32Snapshot` returns a snapshot handle wrapped immediately in `WinHandle`.
        let Some(snap) =
            WinHandle::from_raw(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut entry = ProcessEntry32W {
            dw_size: std::mem::size_of::<ProcessEntry32W>() as u32,
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0; 260],
        };
        // SAFETY: `snap.0` is a valid process snapshot handle and `entry.dw_size` is initialized.
        if unsafe { Process32FirstW(snap.0, &mut entry) } != 0 {
            loop {
                let end = entry
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.sz_exe_file.len());
                let name = String::from_utf16_lossy(&entry.sz_exe_file[..end]);
                out.push((entry.th32_process_id, name));
                // SAFETY: Same live snapshot and `ProcessEntry32W` struct.
                if unsafe { Process32NextW(snap.0, &mut entry) } == 0 {
                    break;
                }
            }
        }
        out
    }

    pub fn process_image_path(pid: u32) -> Option<String> {
        // SAFETY: `OpenProcess` returns a handle wrapped immediately in `WinHandle`.
        let handle =
            WinHandle::from_raw(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })?;
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        // SAFETY: `handle.0` is an open process handle and `buf` has capacity `size` UTF-16 units.
        let ok = unsafe { QueryFullProcessImageNameW(handle.0, 0, buf.as_mut_ptr(), &mut size) };
        (ok != 0).then(|| String::from_utf16_lossy(&buf[..size as usize]))
    }

    pub fn wait_pid(pid: u32, timeout_ms: u32) {
        // SAFETY: `OpenProcess` returns a handle wrapped immediately in `WinHandle`.
        if let Some(handle) = WinHandle::from_raw(unsafe { OpenProcess(SYNCHRONIZE, 0, pid) }) {
            // SAFETY: `handle.0` has `SYNCHRONIZE` access.
            unsafe {
                WaitForSingleObject(handle.0, timeout_ms);
            }
        }
    }

    pub fn terminate_pid(pid: u32) {
        // SAFETY: `OpenProcess` returns a handle wrapped immediately in `WinHandle`.
        if let Some(handle) =
            WinHandle::from_raw(unsafe { OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, 0, pid) })
        {
            // SAFETY: `handle.0` has `PROCESS_TERMINATE | SYNCHRONIZE` access.
            unsafe {
                TerminateProcess(handle.0, 1);
                WaitForSingleObject(handle.0, 5000);
            }
        }
    }
}

use win32::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

fn env_path(var: &str) -> PathBuf {
    PathBuf::from(env::var_os(var).unwrap_or_default())
}

fn app_dir() -> io::Result<PathBuf> {
    env::current_exe()?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| io::Error::other("cannot locate SebType folder"))
}

fn server_pids_in_session() -> Vec<u32> {
    let Some(my_sid) = win32::current_session_id() else {
        return Vec::new();
    };
    win32::list_processes()
        .into_iter()
        .filter(|(pid, name)| {
            name.eq_ignore_ascii_case("sebtype-server.exe")
                && win32::process_session_id(*pid) == Some(my_sid)
        })
        .map(|(pid, _)| pid)
        .collect()
}

fn stop_server(app: &Path) {
    let pids = server_pids_in_session();
    if pids.is_empty() {
        return;
    }
    let server = app.join("sebtype-server.exe");
    if server.is_file() {
        let _ = Command::new(&server)
            .arg("/quit")
            .creation_flags(NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    for pid in server_pids_in_session() {
        win32::wait_pid(pid, 10_000);
    }
    for pid in server_pids_in_session() {
        win32::terminate_pid(pid);
    }
}

fn stop_mozc(app: &Path) {
    let app_prefix = format!("{}\\", app.display()).to_ascii_lowercase();
    for (pid, name) in win32::list_processes() {
        if !name.to_ascii_lowercase().starts_with("mozc_") {
            continue;
        }
        if let Some(path) = win32::process_image_path(pid) {
            let lower = path.to_ascii_lowercase();
            if lower.contains("\\mozc\\") || lower.starts_with(&app_prefix) {
                win32::terminate_pid(pid);
            }
        }
    }
}

fn stop_weasel_server() {
    for (pid, name) in win32::list_processes() {
        if name.eq_ignore_ascii_case("WeaselServer.exe") {
            win32::terminate_pid(pid);
        }
    }
}

fn export_reg_key(key: &str, file: &Path) -> Option<String> {
    let status = Command::new("reg.exe")
        .args(["export", key, &file.to_string_lossy(), "/y"])
        .creation_flags(NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    status.success().then(|| file.display().to_string())
}

fn import_reg_key(file: &str) {
    let _ = Command::new("reg.exe")
        .args(["import", file])
        .creation_flags(NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn find_mozc_product_code() -> io::Result<Option<String>> {
    const ROOT: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    for sub in win32::reg_enum_subkeys(HKEY_LOCAL_MACHINE, ROOT)? {
        let full = format!(r"{ROOT}\{sub}");
        if win32::reg_get_string(HKEY_LOCAL_MACHINE, &full, "DisplayName").as_deref()
            == Some("Mozc")
        {
            return Ok(Some(sub));
        }
    }
    Ok(None)
}

// ============================================================================
// Subcommand: machine
// ============================================================================

fn run_machine(undo: bool, want: &[String]) -> Result<(), String> {
    const MACHINE_KEY: &str = r"SOFTWARE\SebType";
    const WEASEL_UNINST: &str =
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Weasel";
    let app = app_dir().map_err(|e| e.to_string())?;
    win32::reg_ensure_key(HKEY_LOCAL_MACHINE, MACHINE_KEY).map_err(|e| e.to_string())?;

    // Remove legacy SebType-installed Weasel (before #190)
    if let (Some(root), true) = (
        win32::reg_get_string(
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Rime\Weasel",
            "WeaselRoot",
        ),
        win32::reg_key_exists(HKEY_LOCAL_MACHINE, WEASEL_UNINST),
    ) {
        if let Some(sebtype_mark) =
            win32::reg_get_string(HKEY_LOCAL_MACHINE, WEASEL_UNINST, "SebType")
        {
            if !sebtype_mark.is_empty() {
                println!("removing SebType's Weasel {sebtype_mark}");
                stop_weasel_server();
                if let Some(uninst) =
                    win32::reg_get_string(HKEY_LOCAL_MACHINE, WEASEL_UNINST, "UninstallString")
                {
                    let exe = uninst.replace('"', "");
                    let _ = Command::new(exe)
                        .arg("/S")
                        .creation_flags(NO_WINDOW)
                        .status();
                }
                let deadline = Instant::now() + Duration::from_secs(60);
                while Instant::now() < deadline {
                    let key_gone = !win32::reg_key_exists(HKEY_LOCAL_MACHINE, WEASEL_UNINST);
                    let root_gone = !Path::new(&root).exists();
                    if key_gone && root_gone {
                        break;
                    }
                    thread::sleep(Duration::from_secs(1));
                }
                if win32::reg_key_exists(HKEY_LOCAL_MACHINE, WEASEL_UNINST) {
                    return Err("Weasel's uninstaller didn't remove Weasel".into());
                }
                win32::reg_delete_tree(
                    HKEY_LOCAL_MACHINE,
                    &format!(r"SOFTWARE\Classes\CLSID\{WIN_WEASEL_CLSID}"),
                );
                win32::reg_delete_tree(
                    HKEY_LOCAL_MACHINE,
                    &format!(r"SOFTWARE\Microsoft\CTF\TIP\{WIN_WEASEL_CLSID}"),
                );
                win32::reg_delete_tree(HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Rime");
                if let Some(parent) = Path::new(&root).parent() {
                    let _ = remove_dir_if_empty(parent);
                }
            }
        }
    }

    // Remove legacy SebType-installed Mozc (before #190)
    if let (Some(product), Some(installed)) = (
        find_mozc_product_code().map_err(|e| e.to_string())?,
        win32::reg_get_string(HKEY_LOCAL_MACHINE, MACHINE_KEY, "Mozc"),
    ) {
        if !installed.is_empty() {
            println!("removing Mozc {installed}");
            stop_mozc(&app);
            let _ = Command::new("msiexec.exe")
                .args(["/x", &product, "/qn", "/norestart"])
                .creation_flags(NO_WINDOW)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if find_mozc_product_code()
                .map_err(|e| e.to_string())?
                .is_some()
            {
                return Err("Mozc is still installed".into());
            }
            win32::reg_delete_value(HKEY_LOCAL_MACHINE, MACHINE_KEY, "Mozc");
        }
    }

    if undo {
        win32::reg_delete_tree(HKEY_LOCAL_MACHINE, MACHINE_KEY);
    }
    let summary = if undo {
        "removed".to_string()
    } else {
        want.join(",")
    };
    println!("machine: done ({summary})");
    Ok(())
}

// ============================================================================
// User state helpers
// ============================================================================

struct UserPaths {
    app: PathBuf,
    rime_user: PathBuf,
    zh_user: PathBuf,
    ja_user: PathBuf,
    mozc_user: PathBuf,
    mozc_local: PathBuf,
    state_dir: PathBuf,
    state_file: PathBuf,
    sync_file: PathBuf,
    unsynced: PathBuf,
    conf_file: PathBuf,
}

impl UserPaths {
    fn resolve() -> io::Result<Self> {
        let app = app_dir()?;
        let appdata = env_path("APPDATA");
        let local = env_path("LOCALAPPDATA");
        let profile = env_path("USERPROFILE");
        let state_dir = local.join("SebType");
        Ok(Self {
            app,
            rime_user: appdata.join("Rime"),
            zh_user: appdata.join(r"SebType\chinese"),
            ja_user: appdata.join(r"SebType\japanese"),
            mozc_user: profile.join(r"AppData\LocalLow\Mozc"),
            mozc_local: local.join("Mozc"),
            state_file: state_dir.join("setup.json"),
            sync_file: state_dir.join("sync.json"),
            unsynced: state_dir.join("unsynced"),
            state_dir,
            conf_file: appdata.join(r"SebType\sebtype.conf"),
        })
    }
}

fn load_state(path: &Path) -> io::Result<Option<WinSetupState>> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(path)?;
    WinSetupState::parse_json(&text)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn save_state(path: &Path, state: &WinSetupState) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    fs::write(path, json)
}

fn create_initial_state(paths: &UserPaths, snap: &WinSnapshot) -> io::Result<WinSetupState> {
    let backup = paths.state_dir.join("backup").join(timestamp_now());
    fs::create_dir_all(&backup)?;
    let mut reg_backups = Vec::new();
    if let Some(f) = export_reg_key(
        r"HKCU\Control Panel\Input Method\Hot Keys",
        &backup.join("hotkeys.reg"),
    ) {
        reg_backups.push(f);
    }
    if let Some(f) = export_reg_key(r"HKCU\Software\Microsoft\CTF\TIP", &backup.join("tip.reg")) {
        reg_backups.push(f);
    }
    let skip_clsids = [WIN_CLSID, WIN_EN_CLSID, WIN_WEASEL_CLSID, WIN_MOZC_CLSID];
    let tip_keys: Vec<String> =
        win32::reg_enum_subkeys(HKEY_CURRENT_USER, r"Software\Microsoft\CTF\TIP")?
            .into_iter()
            .filter(|k| !skip_clsids.iter().any(|s| k.eq_ignore_ascii_case(s)))
            .collect();
    let mut toggle = BTreeMap::new();
    for name in WIN_TOGGLE_NAMES {
        let val = win32::reg_get_string(HKEY_CURRENT_USER, r"Keyboard Layout\Toggle", name);
        toggle.insert(name.to_string(), val);
    }
    Ok(WinSetupState {
        backup: backup.display().to_string(),
        chosen: Vec::new(),
        languages: filter_sebtype_tips(&snap.languages),
        default_input_method: snap.default_input_method.clone(),
        legacy_switching_mode: snap.legacy_switching_mode,
        toggle,
        reg_backups,
        tip_keys,
        extra: BTreeMap::new(),
    })
}

fn load_or_create_state(paths: &UserPaths, snap: &WinSnapshot) -> io::Result<WinSetupState> {
    fs::create_dir_all(&paths.state_dir)?;
    let state = match load_state(&paths.state_file)? {
        Some(s) => s,
        None => create_initial_state(paths, snap)?,
    };
    save_state(&paths.state_file, &state)?;
    Ok(state)
}

fn load_snapshot(file: &Path) -> io::Result<WinSnapshot> {
    let text = fs::read_to_string(file)?;
    parse_win_snapshot(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Enables SebType's per-user HKCU TSF LanguageProfile registry key for `id` (`en`, `zh`, `wb`, `ja`).
pub(crate) fn enable_tsf_profile(id: &str) -> io::Result<()> {
    let key = match id {
        "en" => format!(
            r"Software\Microsoft\CTF\TIP\{WIN_EN_CLSID}\LanguageProfile\0x00000409\{WIN_EN_PROFILE}"
        ),
        "zh" => format!(
            r"Software\Microsoft\CTF\TIP\{WIN_CLSID}\LanguageProfile\0x00000804\{WIN_ZH_PROFILE}"
        ),
        "wb" => format!(
            r"Software\Microsoft\CTF\TIP\{WIN_CLSID}\LanguageProfile\0x00000804\{WIN_WB_PROFILE}"
        ),
        "ja" => format!(
            r"Software\Microsoft\CTF\TIP\{WIN_CLSID}\LanguageProfile\0x00000411\{WIN_JA_PROFILE}"
        ),
        _ => return Ok(()),
    };
    win32::reg_set_dword(HKEY_CURRENT_USER, &key, "Enable", 1)
}

const INNO_UNINST_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{5C1E7A52-3D8B-4F7E-9E0B-7B3B5A1C7354}_is1";
const PENDING_WANT_FILE: &str = "pending-want.json";

/// Reads Inno Setup's previously saved language tasks as a last-resort fallback when
/// `--languages` was omitted and `setup.json` has no `Chosen` entries yet.
fn inno_selected_tasks() -> Vec<String> {
    win32::reg_get_string(
        HKEY_LOCAL_MACHINE,
        INNO_UNINST_KEY,
        "Inno Setup: Selected Tasks",
    )
    .map(|raw| parse_inno_selected_tasks(&raw))
    .unwrap_or_default()
}

/// Updates `%LOCALAPPDATA%\SebType\setup.json`'s `Chosen` array (`zh -> wb`) during legacy
/// `Scheme=wubi86` migration outside `setup.ps1` so Ready checks and future upgrades keep `wb`.
pub(crate) fn migrate_setup_json_zh_to_wb() -> io::Result<()> {
    let paths = UserPaths::resolve()?;
    let Some(mut state) = load_state(&paths.state_file)? else {
        return Ok(());
    };
    if state.chosen.iter().any(|c| c == "zh") && !state.chosen.iter().any(|c| c == "wb") {
        for c in &mut state.chosen {
            if c == "zh" {
                *c = "wb".to_string();
            }
        }
        save_state(&paths.state_file, &state)?;
    }
    Ok(())
}

/// Persists Configurator's enabled languages into `%LOCALAPPDATA%\SebType\setup.json`'s `Chosen`
/// array so future upgrades preserve Wubi and other keyboard selections.
pub(crate) fn update_setup_json_chosen(langs: &[(String, bool)]) -> io::Result<()> {
    let paths = UserPaths::resolve()?;
    let Some(mut state) = load_state(&paths.state_file)? else {
        return Ok(());
    };
    let next = win_chosen_from_langs(langs);
    if state.chosen != next {
        state.chosen = next;
        save_state(&paths.state_file, &state)?;
    }
    Ok(())
}

// ============================================================================
// Subcommand: user-save
// ============================================================================

fn run_user_save(snapshot_file: &Path) -> Result<(), String> {
    let paths = UserPaths::resolve().map_err(|e| e.to_string())?;
    let snap = load_snapshot(snapshot_file).map_err(|e| e.to_string())?;
    load_or_create_state(&paths, &snap).map_err(|e| e.to_string())?;
    println!("user: saved how the account is before SebType");
    Ok(())
}

// ============================================================================
// Subcommand: user-prepare
// ============================================================================

fn run_user_prepare(
    undo: bool,
    want: &[String],
    snapshot_file: &Path,
    plan_out: &Path,
) -> Result<(), String> {
    let paths = UserPaths::resolve().map_err(|e| e.to_string())?;
    let snap = load_snapshot(snapshot_file).map_err(|e| e.to_string())?;
    fs::create_dir_all(&paths.state_dir).map_err(|e| e.to_string())?;

    let state = match load_state(&paths.state_file).map_err(|e| e.to_string())? {
        Some(s) => {
            save_state(&paths.state_file, &s).map_err(|e| e.to_string())?;
            s
        }
        None if undo => {
            println!("user: nothing to undo");
            let plan = WinUserPlan {
                nothing_to_undo: true,
                ..WinUserPlan::default()
            };
            let json = serde_json::to_string_pretty(&plan).map_err(|e| e.to_string())?;
            fs::write(plan_out, json).map_err(|e| e.to_string())?;
            return Ok(());
        }
        None => {
            let s = create_initial_state(&paths, &snap).map_err(|e| e.to_string())?;
            save_state(&paths.state_file, &s).map_err(|e| e.to_string())?;
            s
        }
    };

    let conf_text = fs::read_to_string(&paths.conf_file).unwrap_or_default();
    let effective_want = if undo {
        Vec::new()
    } else {
        let eff = resolve_win_user_want(
            want,
            &state.chosen,
            &inno_selected_tasks(),
            &conf_text,
            &snap.languages,
        );
        let pending = PendingWinWant {
            raw: want.to_vec(),
            effective: eff.clone(),
        };
        let pending_json = serde_json::to_string(&pending).map_err(|e| e.to_string())?;
        fs::write(paths.state_dir.join(PENDING_WANT_FILE), pending_json)
            .map_err(|e| e.to_string())?;
        eff
    };

    let removed = compute_removed_languages(&state.chosen, &effective_want);
    let deletes_words = removed.iter().any(|r| r == "ja")
        || plan_chinese_removal(&removed, &effective_want).remove_chinese_dir;
    let mut unsent = false;
    if deletes_words && paths.sync_file.is_file() {
        let (is_unsent, code) = sync_before_removal_with(crate::migrate_learning, || {
            crate::sync::run(true).map(|_| ()).map_err(|_| ())
        });
        unsent = is_unsent;
        let verb = if unsent { "sync failed" } else { "synced" };
        println!("user: {verb} before learned words are deleted (exit {code})");
    }

    // Restore any previously kept unsynced learned words for languages now being set up.
    let restored = restore_unsynced_words(
        &paths.unsynced,
        &effective_want,
        &paths.zh_user,
        &paths.rime_user,
        &paths.ja_user,
        &paths.mozc_user,
        |lang| {
            stop_server(&paths.app);
            if lang == "ja" {
                stop_mozc(&paths.app);
            }
        },
    )
    .map_err(|e| e.to_string())?;
    for from in restored {
        println!("user: learned words back from {}", from.display());
    }

    // Validate installed text service & dictionaries/models and decide whether /deploy migration is needed.
    let server = paths.app.join("sebtype-server.exe");
    let mut redeploy = false;
    if effective_want.iter().any(|w| w == "zh" || w == "wb") {
        if !server.is_file() {
            return Err("SebType's text service isn't installed next to setup.ps1".into());
        }
        for dict in ["zh.dict", "wb86.dict"] {
            if !paths.app.join(dict).is_file() {
                return Err(format!("{dict} isn't installed next to setup.ps1"));
            }
        }
        fs::create_dir_all(&paths.zh_user).map_err(|e| e.to_string())?;
        if paths.rime_user.exists()
            && !paths.zh_user.join("zh_migrated.stamp").exists()
            && !paths.zh_user.join(".rime-migrated").exists()
        {
            redeploy = true;
        }
    }
    if effective_want.iter().any(|w| w == "ja") {
        if !server.is_file() {
            return Err("SebType's text service isn't installed next to setup.ps1".into());
        }
        for asset in ["ja.dict", "japanese.sblm"] {
            if !paths.app.join(asset).is_file() {
                return Err(format!("{asset} isn't installed next to setup.ps1"));
            }
        }
        fs::create_dir_all(&paths.ja_user).map_err(|e| e.to_string())?;
        if (paths.mozc_user.exists() || paths.mozc_local.exists())
            && !paths.ja_user.join("ja_migrated.stamp").exists()
            && !paths.ja_user.join(".mozc-migrated").exists()
        {
            redeploy = true;
        }
    }

    let target_languages =
        compute_win_target_languages(&snap.languages, &state.languages, &effective_want);
    let current_fmt = format_win_languages(&snap.languages);
    let target_fmt = format_win_languages(&target_languages);
    let languages_changed = current_fmt != target_fmt;

    let (default_im_action, default_im_log) = compute_default_im_action(
        undo,
        &effective_want,
        &removed,
        snap.default_input_method.as_deref(),
        state.default_input_method.as_deref(),
    );

    let target_legacy_switching_mode = if undo {
        (snap.legacy_switching_mode != state.legacy_switching_mode)
            .then_some(state.legacy_switching_mode)
    } else {
        (!snap.legacy_switching_mode).then_some(true)
    };

    let plan = WinUserPlan {
        nothing_to_undo: false,
        target_languages,
        target_languages_formatted: target_fmt,
        current_languages_formatted: current_fmt,
        languages_changed,
        default_im_action: Some(default_im_action),
        default_im_log,
        target_legacy_switching_mode,
        unsent,
        redeploy,
    };
    let json = serde_json::to_string_pretty(&plan).map_err(|e| e.to_string())?;
    fs::write(plan_out, json).map_err(|e| e.to_string())?;
    Ok(())
}

// ============================================================================
// Shared removed-languages cleanup (runs AFTER Set-WinUserLanguageList)
// ============================================================================

fn cleanup_removed_languages(
    paths: &UserPaths,
    state: &WinSetupState,
    removed: &[String],
    want: &[String],
    unsent: bool,
) -> Result<bool, String> {
    let mut kept = false;
    if removed.iter().any(|r| r == "en") {
        win32::reg_delete_tree(
            HKEY_CURRENT_USER,
            &format!(r"Software\Microsoft\CTF\TIP\{WIN_EN_CLSID}\LanguageProfile\0x00000409"),
        );
        println!("user: English removed");
    }
    let zh_plan = plan_chinese_removal(removed, want);
    if zh_plan.remove_chinese_dir {
        stop_server(&paths.app);
        let (words, k) = remove_zh_words(
            state,
            &paths.zh_user,
            &paths.rime_user,
            &paths.unsynced,
            unsent,
        )
        .map_err(|e| e.to_string())?;
        kept |= k;
        win32::reg_delete_tree(
            HKEY_CURRENT_USER,
            &format!(r"Software\Microsoft\CTF\TIP\{WIN_CLSID}\LanguageProfile\0x00000804"),
        );
        win32::reg_delete_tree(
            HKEY_CURRENT_USER,
            &format!(r"Software\Microsoft\CTF\TIP\{WIN_WEASEL_CLSID}"),
        );
        if state.rime_settings_existed() == Some(false) {
            win32::reg_delete_tree(HKEY_CURRENT_USER, r"Software\Rime");
        }
        println!("user: Chinese removed, its learned words {words}");
    } else {
        if zh_plan.remove_zh_profile {
            win32::reg_delete_tree(
                HKEY_CURRENT_USER,
                &format!(
                    r"Software\Microsoft\CTF\TIP\{WIN_CLSID}\LanguageProfile\0x00000804\{WIN_ZH_PROFILE}"
                ),
            );
            println!("user: Chinese (Pinyin) removed");
        }
        if zh_plan.remove_wb_profile {
            win32::reg_delete_tree(
                HKEY_CURRENT_USER,
                &format!(
                    r"Software\Microsoft\CTF\TIP\{WIN_CLSID}\LanguageProfile\0x00000804\{WIN_WB_PROFILE}"
                ),
            );
            println!("user: Chinese (Wubi 86) removed");
        }
    }
    if removed.iter().any(|r| r == "ja") {
        stop_server(&paths.app);
        stop_mozc(&paths.app);
        let (words, k) = remove_ja_words(
            state,
            &paths.ja_user,
            &paths.mozc_user,
            &paths.unsynced,
            unsent,
        )
        .map_err(|e| e.to_string())?;
        kept |= k;
        win32::reg_delete_tree(
            HKEY_CURRENT_USER,
            &format!(r"Software\Microsoft\CTF\TIP\{WIN_CLSID}\LanguageProfile\0x00000411"),
        );
        win32::reg_delete_tree(
            HKEY_CURRENT_USER,
            &format!(r"Software\Microsoft\CTF\TIP\{WIN_MOZC_CLSID}"),
        );
        println!("user: Japanese removed, its learned words {words}");
    }
    Ok(kept)
}

fn schedule_update_check(paths: &UserPaths) -> Result<(), String> {
    let exe = paths.app.join("sebtype-configurator.exe");
    let domain = env::var("USERDOMAIN").unwrap_or_default();
    let user = env::var("USERNAME").unwrap_or_default();
    let who = if domain.is_empty() {
        user
    } else {
        format!(r"{domain}\{user}")
    };
    let xml = update_check_task_xml(&exe, &who);
    let task_file = env::temp_dir().join(format!("sebtype-update-task-{}.xml", std::process::id()));
    let utf16: Vec<u8> = "\u{feff}"
        .chars()
        .chain(xml.chars())
        .collect::<String>()
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(&task_file, utf16).map_err(|e| e.to_string())?;
    let out = Command::new("schtasks.exe")
        .args([
            "/create",
            "/tn",
            "SebType update check",
            "/xml",
            &task_file.to_string_lossy(),
            "/f",
        ])
        .creation_flags(NO_WINDOW)
        .output();
    let _ = fs::remove_file(&task_file);
    let out = out.map_err(|e| e.to_string())?;
    if !out.status.success() {
        let msg = format!(
            "{} {}",
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
        return Err(format!(
            "scheduling 'SebType update check' failed ({:?}): {}",
            out.status.code(),
            msg.trim()
        ));
    }
    println!("user: daily update check scheduled");
    Ok(())
}

// ============================================================================
// Subcommand: user-apply
// ============================================================================

fn run_user_apply(want: &[String], unsent: bool, redeploy: bool) -> Result<i32, String> {
    let paths = UserPaths::resolve().map_err(|e| e.to_string())?;
    let mut state = load_state(&paths.state_file)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "setup.json missing before user-apply".to_string())?;

    let pending_file = paths.state_dir.join(PENDING_WANT_FILE);
    let pending: Option<PendingWinWant> = fs::read_to_string(&pending_file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let effective_want = match pending {
        Some(p) if p.raw == want => p.effective,
        _ => {
            let conf_text = fs::read_to_string(&paths.conf_file).unwrap_or_default();
            resolve_win_user_want(want, &state.chosen, &inno_selected_tasks(), &conf_text, &[])
        }
    };

    // Enable SebType TSF profiles for chosen languages
    for id in &effective_want {
        enable_tsf_profile(id).map_err(|e| e.to_string())?;
    }
    win32::reg_delete_tree(
        HKEY_CURRENT_USER,
        &format!(r"Software\Microsoft\CTF\TIP\{WIN_WEASEL_CLSID}"),
    );
    win32::reg_delete_tree(
        HKEY_CURRENT_USER,
        &format!(r"Software\Microsoft\CTF\TIP\{WIN_MOZC_CLSID}"),
    );

    let removed = compute_removed_languages(&state.chosen, &effective_want);
    let kept = cleanup_removed_languages(&paths, &state, &removed, &effective_want, unsent)?;

    // Disable Alt+Shift / Ctrl+Shift language toggle hotkeys (3 = none)
    let needs_toggle = WIN_TOGGLE_NAMES.iter().any(|name| {
        win32::reg_get_string(HKEY_CURRENT_USER, r"Keyboard Layout\Toggle", name).as_deref()
            != Some("3")
    });
    if needs_toggle {
        println!("user: Alt+Shift and Ctrl+Shift switch keys off");
        for name in WIN_TOGGLE_NAMES {
            win32::reg_set_string(HKEY_CURRENT_USER, r"Keyboard Layout\Toggle", name, "3")
                .map_err(|e| e.to_string())?;
        }
        win32::update_toggle_keys();
    }

    // One-time learning & store migration (in-process)
    match crate::migrate_learning() {
        Ok(()) => println!("user: learning settings current"),
        Err(e) => {
            eprintln!("learning: {e}");
            println!(
                "user: learning settings not migrated (exit 1), the Configurator tries again when it starts"
            );
        }
    }

    schedule_update_check(&paths)?;

    if redeploy {
        let server = paths.app.join("sebtype-server.exe");
        let start = Instant::now();
        let mut child = Command::new(&server)
            .arg("/deploy")
            .creation_flags(NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("failed to start sebtype-server /deploy: {e}"))?;
        let timeout = Duration::from_secs(330);
        let status = loop {
            if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
                break st;
            }
            if start.elapsed() >= timeout {
                let _ = child.kill();
                return Err("SebType deploy/migration took over 5 minutes".into());
            }
            thread::sleep(Duration::from_millis(200));
        };
        if !status.success() {
            return Err(format!(
                "SebType deploy/migration failed ({})",
                status.code().unwrap_or(1)
            ));
        }
        println!(
            "user: SebType migrated/deployed in {} s",
            start.elapsed().as_secs()
        );
    }

    // Strip any legacy [Chinese] Scheme=... line once the Windows profiles are migrated.
    let current_conf = fs::read_to_string(&paths.conf_file).unwrap_or_default();
    if crate::conf::value(&current_conf, "Chinese", "Scheme").is_some() {
        crate::write_file(
            &paths.conf_file,
            crate::conf::strip_legacy_scheme(&current_conf),
        )
        .map_err(|e| e.to_string())?;
    }

    state.chosen = effective_want.clone();
    save_state(&paths.state_file, &state).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&pending_file);
    println!("user: done ({})", effective_want.join(","));
    Ok(if kept { 2 } else { 0 })
}

// ============================================================================
// Subcommand: user-undo
// ============================================================================

fn acquire_schedule_lock(state_dir: &Path, lock_path: &Path) -> Result<Option<fs::File>, String> {
    if !state_dir.is_dir() {
        return Ok(None);
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(100));
            }
            Err(fs::TryLockError::WouldBlock) => return Err("held for 30 s".into()),
            Err(fs::TryLockError::Error(e)) => return Err(e.to_string()),
        }
    }
}

fn task_exists(name: &str) -> bool {
    Command::new("schtasks.exe")
        .args(["/query", "/tn", name])
        .creation_flags(NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn delete_task(name: &str) {
    let _ = Command::new("schtasks.exe")
        .args(["/delete", "/tn", name, "/f"])
        .creation_flags(NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

const SEBTYPE_TIP_CLSIDS: [&str; 4] = [WIN_CLSID, WIN_EN_CLSID, WIN_WEASEL_CLSID, WIN_MOZC_CLSID];

fn should_prune_tip_key(sub: &str, saved_tip_keys: &[String]) -> bool {
    SEBTYPE_TIP_CLSIDS
        .iter()
        .any(|c| c.eq_ignore_ascii_case(sub))
        && !saved_tip_keys.iter().any(|k| k.eq_ignore_ascii_case(sub))
}

/// Exit codes: 0 = ok, 2 = kept unsynced words, 10 = ok + warned, 12 = kept + warned.
fn run_user_undo(unsent: bool) -> Result<i32, String> {
    let paths = UserPaths::resolve().map_err(|e| e.to_string())?;
    let Some(state) = load_state(&paths.state_file).map_err(|e| e.to_string())? else {
        println!("user: nothing to undo");
        return Ok(0);
    };

    // Clean up legacy Weasel/Mozc TIP keys and every language SebType had set up.
    win32::reg_delete_tree(
        HKEY_CURRENT_USER,
        &format!(r"Software\Microsoft\CTF\TIP\{WIN_WEASEL_CLSID}"),
    );
    win32::reg_delete_tree(
        HKEY_CURRENT_USER,
        &format!(r"Software\Microsoft\CTF\TIP\{WIN_MOZC_CLSID}"),
    );
    let kept = cleanup_removed_languages(&paths, &state, &state.chosen, &[], unsent)?;

    // Import backed-up registry keys and prune only SebType's own TIP subkeys when absent from
    // state.tip_keys, preserving any third-party IMEs installed after SebType.
    for f in &state.reg_backups {
        import_reg_key(f);
    }
    for sub in win32::reg_enum_subkeys(HKEY_CURRENT_USER, r"Software\Microsoft\CTF\TIP")
        .map_err(|e| e.to_string())?
    {
        if should_prune_tip_key(&sub, &state.tip_keys) {
            win32::reg_delete_tree(
                HKEY_CURRENT_USER,
                &format!(r"Software\Microsoft\CTF\TIP\{sub}"),
            );
        }
    }

    // Restore HKCU\Keyboard Layout\Toggle
    let _ = win32::reg_ensure_key(HKEY_CURRENT_USER, r"Keyboard Layout\Toggle");
    for name in WIN_TOGGLE_NAMES {
        match state.toggle.get(name).and_then(|v| v.as_deref()) {
            Some(val) => {
                let _ =
                    win32::reg_set_string(HKEY_CURRENT_USER, r"Keyboard Layout\Toggle", name, val);
            }
            None => {
                win32::reg_delete_value(HKEY_CURRENT_USER, r"Keyboard Layout\Toggle", name);
            }
        }
    }
    win32::update_toggle_keys();

    // Remove sync & update scheduled tasks, Credential Manager login, and sync/update files
    let schedule_lock_path = paths.state_dir.join("schedule.lock");
    let (lock_handle, unlocked_err) =
        match acquire_schedule_lock(&paths.state_dir, &schedule_lock_path) {
            Ok(h) => (h, None),
            Err(e) => (None, Some(e)),
        };
    delete_task("SebType sync");
    win32::cred_delete_generic("login.SebType sync");
    delete_task("SebType update check");

    for name in [
        PENDING_WANT_FILE,
        "update.json",
        "updates",
        "sync.json",
        "sync.lock",
        "sebtype_sync.py",
        "sync-bridge",
        "rime-data",
    ] {
        let p = paths.state_dir.join(name);
        if p.is_dir() {
            let _ = fs::remove_dir_all(&p);
        } else if p.exists() {
            let _ = fs::remove_file(&p);
        }
    }
    drop(lock_handle);
    let _ = fs::remove_file(&schedule_lock_path);

    let mut warned = false;
    if let Some(reason) = unlocked_err {
        warned = true;
        let mut left = Vec::new();
        if task_exists("SebType sync") {
            left.push("the 'SebType sync' task");
        }
        if paths.state_dir.join("sync.json").exists() {
            left.push("sync.json");
        }
        if schedule_lock_path.exists() {
            left.push("schedule.lock");
        }
        let left_str = if left.is_empty() {
            "nothing".to_string()
        } else {
            left.join(", ")
        };
        println!(
            "user: warning: sync removed without its schedule lock ({reason}); \
             a SebType Configurator still running may make the 'SebType sync' task again. Left: {left_str}"
        );
    }

    // Remove sebtype.conf and empty %APPDATA%\SebType
    let _ = fs::remove_file(&paths.conf_file);
    if let Some(conf_dir) = paths.conf_file.parent() {
        let _ = remove_dir_if_empty(conf_dir);
    }
    let _ = fs::remove_file(&paths.state_file);
    if !state.backup.is_empty() {
        let backup_path = Path::new(&state.backup);
        if backup_path.is_dir() {
            let _ = fs::remove_dir_all(backup_path);
        } else if backup_path.exists() {
            let _ = fs::remove_file(backup_path);
        }
    }
    println!("user: undone; input methods, switch keys and per-window setting as before SebType");
    Ok(match (kept, warned) {
        (false, false) => 0,
        (true, false) => 2,
        (false, true) => 10,
        (true, true) => 12,
    })
}

// ============================================================================
// CLI dispatcher for `--setup-windows`
// ============================================================================

pub fn run_cli(args: &[String]) -> i32 {
    let Some(sub) = args.first().map(String::as_str) else {
        eprintln!(
            "--setup-windows: expected machine | user-save | user-prepare | user-apply | user-undo"
        );
        return 2;
    };
    let rest = &args[1..];
    let mut undo = false;
    let mut unsent = false;
    let mut redeploy = false;
    let mut languages_raw = String::new();
    let mut snapshot_file: Option<PathBuf> = None;
    let mut plan_out: Option<PathBuf> = None;

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--undo" => undo = true,
            "--unsent" => unsent = true,
            "--redeploy" => redeploy = true,
            "--languages" => {
                i += 1;
                if let Some(v) = rest.get(i) {
                    languages_raw = v.clone();
                }
            }
            "--snapshot-file" => {
                i += 1;
                if let Some(v) = rest.get(i) {
                    snapshot_file = Some(PathBuf::from(v));
                }
            }
            "--plan-out" => {
                i += 1;
                if let Some(v) = rest.get(i) {
                    plan_out = Some(PathBuf::from(v));
                }
            }
            other => {
                eprintln!("--setup-windows {sub}: unknown option {other}");
                return 2;
            }
        }
        i += 1;
    }

    let want = if undo {
        Vec::new()
    } else {
        match parse_win_languages(&languages_raw) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        }
    };

    let res: Result<i32, String> = match sub {
        "machine" => run_machine(undo, &want).map(|()| 0),
        "user-save" => match snapshot_file {
            Some(sf) => run_user_save(&sf).map(|()| 0),
            None => Err("--snapshot-file is required".into()),
        },
        "user-prepare" => match (snapshot_file, plan_out) {
            (Some(sf), Some(po)) => run_user_prepare(undo, &want, &sf, &po).map(|()| 0),
            _ => Err("--snapshot-file and --plan-out are required".into()),
        },
        "user-apply" => run_user_apply(&want, unsent, redeploy),
        "user-undo" => run_user_undo(unsent),
        other => Err(format!("--setup-windows: unknown subcommand {other}")),
    };
    match res {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_prunes_only_sebtype_tip_clsids_absent_from_saved_state() {
        let third_party = "{11111111-2222-3333-4444-555555555555}";
        let saved = vec![WIN_MOZC_CLSID.to_ascii_lowercase()];
        assert!(should_prune_tip_key(WIN_CLSID, &saved));
        assert!(should_prune_tip_key(
            &WIN_EN_CLSID.to_ascii_lowercase(),
            &saved
        ));
        assert!(should_prune_tip_key(WIN_WEASEL_CLSID, &saved));
        assert!(!should_prune_tip_key(WIN_MOZC_CLSID, &saved));
        assert!(!should_prune_tip_key(third_party, &saved));
    }
}
