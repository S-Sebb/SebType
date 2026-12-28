//! Minimal Win32 FFI bindings (`kernel32`, `advapi32`, `shell32`, `ole32`, `user32`) and RAII
//! kernel-handle guards with zero external crates.

#![cfg(windows)]
// Win32 FFI bindings intentionally preserve standard SDK typedef and symbol naming.
#![allow(
    non_snake_case,
    non_camel_case_types,
    dead_code,
    clippy::upper_case_acronyms
)]

use std::ffi::{c_void, OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr;

pub type HANDLE = *mut c_void;
pub type HWND = *mut c_void;
pub type HINSTANCE = *mut c_void;
pub type HICON = *mut c_void;
pub type HCURSOR = *mut c_void;
pub type HBRUSH = *mut c_void;
pub type HMENU = *mut c_void;
pub type HWINEVENTHOOK = *mut c_void;
pub type PSECURITY_DESCRIPTOR = *mut c_void;
pub type WPARAM = usize;
pub type LPARAM = isize;
pub type LRESULT = isize;
pub type BOOL = i32;
pub type DWORD = u32;
pub type ULONG = u32;
pub type LONG = i32;
pub type UINT = u32;
pub type WORD = u16;
pub type LANGID = u16;
pub type HRESULT = i32;

pub const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;

pub const GENERIC_READ: DWORD = 0x8000_0000;
pub const GENERIC_WRITE: DWORD = 0x4000_0000;
pub const OPEN_EXISTING: DWORD = 3;
pub const FILE_FLAG_OVERLAPPED: DWORD = 0x4000_0000;
pub const FILE_FLAG_FIRST_PIPE_INSTANCE: DWORD = 0x0008_0000;
pub const SECURITY_SQOS_PRESENT: DWORD = 0x0010_0000;
pub const SECURITY_IDENTIFICATION: DWORD = 0x0001_0000;

pub const PIPE_ACCESS_DUPLEX: DWORD = 0x0000_0003;
pub const PIPE_TYPE_MESSAGE: DWORD = 0x0000_0004;
pub const PIPE_READMODE_MESSAGE: DWORD = 0x0000_0002;
pub const PIPE_WAIT: DWORD = 0x0000_0000;
pub const PIPE_REJECT_REMOTE_CLIENTS: DWORD = 0x0000_0008;
pub const PIPE_UNLIMITED_INSTANCES: DWORD = 255;

pub const SDDL_REVISION_1: DWORD = 1;

pub const ERROR_FILE_NOT_FOUND: DWORD = 2;
pub const ERROR_BROKEN_PIPE: DWORD = 109;
pub const ERROR_ALREADY_EXISTS: DWORD = 183;
pub const ERROR_PIPE_BUSY: DWORD = 231;
pub const ERROR_MORE_DATA: DWORD = 234;
pub const ERROR_PIPE_CONNECTED: DWORD = 535;
pub const ERROR_IO_PENDING: DWORD = 997;
pub const ERROR_TIMEOUT: DWORD = 1460;

pub const WAIT_OBJECT_0: DWORD = 0x0000_0000;
pub const WAIT_ABANDONED: DWORD = 0x0000_0080;

pub const MOVEFILE_REPLACE_EXISTING: DWORD = 0x0000_0001;
pub const MOVEFILE_WRITE_THROUGH: DWORD = 0x0000_0008;

pub const TOKEN_QUERY: DWORD = 0x0008;
pub const TOKEN_USER: DWORD = 1;
pub const TOKEN_SESSION_ID: DWORD = 12;
pub const TOKEN_ELEVATION: DWORD = 20;

pub const TH32CS_SNAPPROCESS: DWORD = 0x0000_0002;
pub const PROCESS_QUERY_LIMITED_INFORMATION: DWORD = 0x1000;

pub const EVENT_SYSTEM_FOREGROUND: DWORD = 0x0003;
pub const WINEVENT_OUTOFCONTEXT: DWORD = 0x0000;
pub const WINEVENT_SKIPOWNPROCESS: DWORD = 0x0002;

pub const WM_QUERYENDSESSION: UINT = 0x0011;
pub const WM_ENDSESSION: UINT = 0x0016;

pub const LANG_CHINESE: u16 = 0x04;
pub const LANG_JAPANESE: u16 = 0x11;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

pub const FOLDERID_ROAMING_APP_DATA: Guid = Guid {
    data1: 0x3EB6_85DB,
    data2: 0x65F9,
    data3: 0x4CF6,
    data4: [0xA0, 0x3A, 0xE3, 0xEF, 0x65, 0x72, 0x9F, 0x3D],
};

pub const FOLDERID_LOCAL_APP_DATA: Guid = Guid {
    data1: 0xF1B3_2785,
    data2: 0x6FBA,
    data3: 0x4FCF,
    data4: [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91],
};

pub const FOLDERID_LOCAL_APP_DATA_LOW: Guid = Guid {
    data1: 0xA520_A1A4,
    data2: 0x1780,
    data3: 0x4FF6,
    data4: [0xBD, 0x18, 0x16, 0x73, 0x43, 0xC5, 0xAF, 0x16],
};

#[repr(C)]
pub struct SecurityAttributes {
    pub n_length: DWORD,
    pub lp_security_descriptor: *mut c_void,
    pub b_inherit_handle: BOOL,
}

#[repr(C)]
pub struct Overlapped {
    pub internal: usize,
    pub internal_high: usize,
    pub offset: DWORD,
    pub offset_high: DWORD,
    pub h_event: HANDLE,
}

impl Default for Overlapped {
    fn default() -> Self {
        Self {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Default)]
pub struct SystemTime {
    pub year: WORD,
    pub month: WORD,
    pub day_of_week: WORD,
    pub day: WORD,
    pub hour: WORD,
    pub minute: WORD,
    pub second: WORD,
    pub milliseconds: WORD,
}

#[repr(C)]
pub struct ProcessEntry32W {
    pub dw_size: DWORD,
    pub cnt_usage: DWORD,
    pub th32_process_id: DWORD,
    pub th32_default_heap_id: usize,
    pub th32_module_id: DWORD,
    pub cnt_threads: DWORD,
    pub th32_parent_process_id: DWORD,
    pub pc_pri_class_base: LONG,
    pub dw_flags: DWORD,
    pub sz_exe_file: [u16; 260],
}

#[repr(C)]
#[derive(Default)]
pub struct TokenElevation {
    pub token_is_elevated: DWORD,
}

#[repr(C)]
pub struct SidAndAttributes {
    pub sid: *mut c_void,
    pub attributes: DWORD,
}

#[repr(C)]
pub struct TokenUser {
    pub user: SidAndAttributes,
}

#[repr(C)]
#[derive(Default)]
pub struct Point {
    pub x: LONG,
    pub y: LONG,
}

#[repr(C)]
pub struct Msg {
    pub hwnd: HWND,
    pub message: UINT,
    pub w_param: WPARAM,
    pub l_param: LPARAM,
    pub time: DWORD,
    pub pt: Point,
}

impl Default for Msg {
    fn default() -> Self {
        Self {
            hwnd: ptr::null_mut(),
            message: 0,
            w_param: 0,
            l_param: 0,
            time: 0,
            pt: Point::default(),
        }
    }
}

pub type WndProc = unsafe extern "system" fn(HWND, UINT, WPARAM, LPARAM) -> LRESULT;
pub type WinEventProc =
    unsafe extern "system" fn(HWINEVENTHOOK, DWORD, HWND, LONG, LONG, DWORD, DWORD);

#[repr(C)]
pub struct WndClassW {
    pub style: UINT,
    pub lpfn_wnd_proc: Option<WndProc>,
    pub cb_cls_extra: i32,
    pub cb_wnd_extra: i32,
    pub h_instance: HINSTANCE,
    pub h_icon: HICON,
    pub h_cursor: HCURSOR,
    pub hbr_background: HBRUSH,
    pub lpsz_menu_name: *const u16,
    pub lpsz_class_name: *const u16,
}

#[link(name = "kernel32")]
extern "system" {
    pub fn GetCurrentProcess() -> HANDLE;
    pub fn GetCurrentProcessId() -> DWORD;
    pub fn GetCurrentThreadId() -> DWORD;
    pub fn ProcessIdToSessionId(dwProcessId: DWORD, pSessionId: *mut DWORD) -> BOOL;
    pub fn GetLastError() -> DWORD;
    pub fn SetLastError(dwErrCode: DWORD);
    pub fn GetTickCount64() -> u64;
    pub fn CloseHandle(hObject: HANDLE) -> BOOL;
    pub fn CreateFileW(
        lpFileName: *const u16,
        dwDesiredAccess: DWORD,
        dwShareMode: DWORD,
        lpSecurityAttributes: *const SecurityAttributes,
        dwCreationDisposition: DWORD,
        dwFlagsAndAttributes: DWORD,
        hTemplateFile: HANDLE,
    ) -> HANDLE;
    pub fn ReadFile(
        hFile: HANDLE,
        lpBuffer: *mut u8,
        nNumberOfBytesToRead: DWORD,
        lpNumberOfBytesRead: *mut DWORD,
        lpOverlapped: *mut Overlapped,
    ) -> BOOL;
    pub fn WriteFile(
        hFile: HANDLE,
        lpBuffer: *const u8,
        nNumberOfBytesToWrite: DWORD,
        lpNumberOfBytesWritten: *mut DWORD,
        lpOverlapped: *mut Overlapped,
    ) -> BOOL;
    pub fn FlushFileBuffers(hFile: HANDLE) -> BOOL;
    pub fn CancelIo(hFile: HANDLE) -> BOOL;
    pub fn GetOverlappedResult(
        hFile: HANDLE,
        lpOverlapped: *const Overlapped,
        lpNumberOfBytesTransferred: *mut DWORD,
        bWait: BOOL,
    ) -> BOOL;
    pub fn CreateEventW(
        lpEventAttributes: *const SecurityAttributes,
        bManualReset: BOOL,
        bInitialState: BOOL,
        lpName: *const u16,
    ) -> HANDLE;
    pub fn WaitForSingleObject(hHandle: HANDLE, dwMilliseconds: DWORD) -> DWORD;
    pub fn CreateNamedPipeW(
        lpName: *const u16,
        dwOpenMode: DWORD,
        dwPipeMode: DWORD,
        nMaxInstances: DWORD,
        nOutBufferSize: DWORD,
        nInBufferSize: DWORD,
        nDefaultTimeOut: DWORD,
        lpSecurityAttributes: *const SecurityAttributes,
    ) -> HANDLE;
    pub fn ConnectNamedPipe(hNamedPipe: HANDLE, lpOverlapped: *mut Overlapped) -> BOOL;
    pub fn DisconnectNamedPipe(hNamedPipe: HANDLE) -> BOOL;
    pub fn WaitNamedPipeW(lpNamedPipeName: *const u16, nTimeOut: DWORD) -> BOOL;
    pub fn SetNamedPipeHandleState(
        hNamedPipe: HANDLE,
        lpMode: *const DWORD,
        lpMaxCollectionCount: *const DWORD,
        lpCollectDataTimeout: *const DWORD,
    ) -> BOOL;
    pub fn PeekNamedPipe(
        hNamedPipe: HANDLE,
        lpBuffer: *mut c_void,
        nBufferSize: DWORD,
        lpBytesRead: *mut DWORD,
        lpTotalBytesAvail: *mut DWORD,
        lpBytesLeftThisMessage: *mut DWORD,
    ) -> BOOL;
    pub fn GetNamedPipeClientProcessId(Pipe: HANDLE, ClientProcessId: *mut ULONG) -> BOOL;
    pub fn CreateMutexW(
        lpMutexAttributes: *const SecurityAttributes,
        bInitialOwner: BOOL,
        lpName: *const u16,
    ) -> HANDLE;
    pub fn ReleaseMutex(hMutex: HANDLE) -> BOOL;
    pub fn MoveFileExW(
        lpExistingFileName: *const u16,
        lpNewFileName: *const u16,
        dwFlags: DWORD,
    ) -> BOOL;
    pub fn GetLocalTime(lpSystemTime: *mut SystemTime);
    pub fn GetModuleHandleW(lpModuleName: *const u16) -> HINSTANCE;
    pub fn GetCommandLineW() -> *const u16;
    pub fn GetUserDefaultUILanguage() -> LANGID;
    pub fn CreateToolhelp32Snapshot(dwFlags: DWORD, th32ProcessID: DWORD) -> HANDLE;
    pub fn Process32FirstW(hSnapshot: HANDLE, lppe: *mut ProcessEntry32W) -> BOOL;
    pub fn Process32NextW(hSnapshot: HANDLE, lppe: *mut ProcessEntry32W) -> BOOL;
    pub fn OpenProcess(dwDesiredAccess: DWORD, bInheritHandle: BOOL, dwProcessId: DWORD) -> HANDLE;
    pub fn QueryFullProcessImageNameW(
        hProcess: HANDLE,
        dwFlags: DWORD,
        lpExeName: *mut u16,
        lpdwSize: *mut DWORD,
    ) -> BOOL;
    pub fn TerminateProcess(hProcess: HANDLE, uExitCode: UINT) -> BOOL;
    pub fn LocalFree(hMem: *mut c_void) -> *mut c_void;
}

#[link(name = "advapi32")]
extern "system" {
    pub fn GetUserNameW(lpBuffer: *mut u16, pcbBuffer: *mut DWORD) -> BOOL;
    pub fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        StringSecurityDescriptor: *const u16,
        StringSDRevision: DWORD,
        SecurityDescriptor: *mut PSECURITY_DESCRIPTOR,
        SecurityDescriptorSize: *mut ULONG,
    ) -> BOOL;
    pub fn OpenProcessToken(
        ProcessHandle: HANDLE,
        DesiredAccess: DWORD,
        TokenHandle: *mut HANDLE,
    ) -> BOOL;
    pub fn GetTokenInformation(
        TokenHandle: HANDLE,
        TokenInformationClass: DWORD,
        TokenInformation: *mut c_void,
        TokenInformationLength: DWORD,
        ReturnLength: *mut DWORD,
    ) -> BOOL;
    pub fn ConvertSidToStringSidW(Sid: *mut c_void, StringSid: *mut *mut u16) -> BOOL;
}

#[link(name = "shell32")]
extern "system" {
    pub fn SHGetKnownFolderPath(
        rfid: *const Guid,
        dwFlags: DWORD,
        hToken: HANDLE,
        ppszPath: *mut *mut u16,
    ) -> HRESULT;
    pub fn CommandLineToArgvW(lpCmdLine: *const u16, pNumArgs: *mut i32) -> *mut *mut u16;
}

#[link(name = "ole32")]
extern "system" {
    pub fn CoTaskMemFree(pv: *mut c_void);
}

#[link(name = "user32")]
extern "system" {
    pub fn GetClassNameW(hWnd: HWND, lpClassName: *mut u16, nMaxCount: i32) -> i32;
    pub fn GetWindowThreadProcessId(hWnd: HWND, lpdwProcessId: *mut DWORD) -> DWORD;
    pub fn SetWinEventHook(
        eventMin: DWORD,
        eventMax: DWORD,
        hmodWinEventProc: HINSTANCE,
        pfnWinEventProc: WinEventProc,
        idProcess: DWORD,
        idThread: DWORD,
        dwFlags: DWORD,
    ) -> HWINEVENTHOOK;
    pub fn GetMessageW(
        lpMsg: *mut Msg,
        hWnd: HWND,
        wMsgFilterMin: UINT,
        wMsgFilterMax: UINT,
    ) -> BOOL;
    pub fn TranslateMessage(lpMsg: *const Msg) -> BOOL;
    pub fn DispatchMessageW(lpMsg: *const Msg) -> LRESULT;
    pub fn RegisterClassW(lpWndClass: *const WndClassW) -> WORD;
    pub fn CreateWindowExW(
        dwExStyle: DWORD,
        lpClassName: *const u16,
        lpWindowName: *const u16,
        dwStyle: DWORD,
        X: i32,
        Y: i32,
        nWidth: i32,
        nHeight: i32,
        hWndParent: HWND,
        hMenu: HMENU,
        hInstance: HINSTANCE,
        lpParam: *mut c_void,
    ) -> HWND;
    pub fn DefWindowProcW(hWnd: HWND, Msg: UINT, wParam: WPARAM, lParam: LPARAM) -> LRESULT;
}

/// RAII wrapper around an owned Win32 kernel `HANDLE` that closes it on drop.
pub struct OwnedHandle(HANDLE);

impl OwnedHandle {
    /// Wraps an owned Win32 handle, returning `None` if null or `INVALID_HANDLE_VALUE`.
    ///
    /// # Safety
    /// If valid, `raw` must be an owned Win32 kernel handle closeable via `CloseHandle`.
    pub unsafe fn from_raw(raw: HANDLE) -> Option<Self> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(raw))
        }
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is a valid owned kernel handle per `from_raw` contract.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

pub fn to_wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn to_wide_os(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

pub fn from_wide_nul(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Decodes a NUL-terminated UTF-16 string pointer.
///
/// # Safety
/// If non-null, `p` must point to a valid NUL-terminated UTF-16 string.
pub unsafe fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: Caller guarantees `p` is a valid NUL-terminated UTF-16 buffer.
    unsafe {
        let mut len = 0usize;
        while *p.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(p, len);
        String::from_utf16_lossy(slice)
    }
}

pub fn move_file_replace_write_through(src: &Path, dst: &Path) -> bool {
    let src_w = to_wide_os(src.as_os_str());
    let dst_w = to_wide_os(dst.as_os_str());
    // SAFETY: `src_w` and `dst_w` are NUL-terminated UTF-16 paths.
    unsafe {
        MoveFileExW(
            src_w.as_ptr(),
            dst_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        ) != 0
    }
}

pub fn known_folder(id: &Guid) -> PathBuf {
    let mut ptr_path: *mut u16 = ptr::null_mut();
    // SAFETY: `id` is a valid KNOWNFOLDERID GUID and `ptr_path` receives a `CoTaskMem` buffer.
    let hr = unsafe { SHGetKnownFolderPath(id, 0, ptr::null_mut(), &mut ptr_path) };
    let path = if hr >= 0 && !ptr_path.is_null() {
        // SAFETY: `SHGetKnownFolderPath` succeeded and returned a NUL-terminated UTF-16 path.
        unsafe {
            let mut len = 0usize;
            while *ptr_path.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr_path, len);
            PathBuf::from(OsString::from_wide(slice))
        }
    } else {
        PathBuf::new()
    };
    if !ptr_path.is_null() {
        // SAFETY: `ptr_path` was allocated by `SHGetKnownFolderPath` and must be freed via `CoTaskMemFree`.
        unsafe { CoTaskMemFree(ptr_path as *mut c_void) };
    }
    path
}
