//! Per-user/per-session Windows named-pipe transport, server connection loop,
//! and hang-guarded [`Guarded`] client wrapper.

#![cfg(windows)]

use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::protocol::{decode_reply, decode_request, encode_request, Op, Reply, Request};
use crate::win32::*;

/// Upper bound on a single named-pipe message payload (4 MiB) so a misbehaving peer cannot OOM the server.
pub const MAX_PIPE_MESSAGE_BYTES: usize = 4 * 1024 * 1024;

/// Desired access mask for named-pipe clients (`0x0012019B`):
/// - `FILE_GENERIC_READ` (`0x00120089` = `SYNCHRONIZE | READ_CONTROL | FILE_READ_DATA | FILE_READ_EA | FILE_READ_ATTRIBUTES`)
/// - `FILE_WRITE_DATA` (`0x00000002`)
/// - `FILE_WRITE_EA` (`0x00000010`)
/// - `FILE_WRITE_ATTRIBUTES` (`0x00000100`, required by `SetNamedPipeHandleState`)
///
/// Explicitly excludes `FILE_CREATE_PIPE_INSTANCE` / `FILE_APPEND_DATA` (`0x00000004`),
/// `WRITE_DAC` (`0x00040000`), and `WRITE_OWNER` (`0x00080000`) so new clients no longer request
/// bit `0x04` (unlike `GENERIC_WRITE`), allowing the server DACL to tighten from `0x0012019F` to
/// `0x0012019B` once pre-transition TIP DLLs have cycled out.
const PIPE_CLIENT_ACCESS: DWORD = 0x0012_019B;

/// Raw Windows `HANDLE` wrapper that is `Send` (Win32 pipe/kernel handles are process-wide).
#[derive(Clone, Copy, Debug)]
pub struct PipeHandle(pub HANDLE);

// SAFETY: Win32 kernel pipe handles are process-wide and safe to send across threads.
unsafe impl Send for PipeHandle {}
// SAFETY: Win32 kernel pipe handles are opaque process-wide tokens safe to share across threads.
unsafe impl Sync for PipeHandle {}

impl PipeHandle {
    pub fn is_valid(self) -> bool {
        !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE
    }
}

fn current_user_sid_string() -> Option<String> {
    let mut raw_token: HANDLE = ptr::null_mut();
    // SAFETY: Queries the current process token into `raw_token`.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) } == 0 {
        return None;
    }
    // SAFETY: `OpenProcessToken` succeeded so `raw_token` is an owned kernel handle.
    let token = unsafe { OwnedHandle::from_raw(raw_token) }?;

    let mut needed: DWORD = 0;
    // SAFETY: Size probe call with null buffer and zero length writes required byte count to `needed`.
    unsafe {
        GetTokenInformation(token.raw(), TOKEN_USER, ptr::null_mut(), 0, &mut needed);
    }
    if (needed as usize) < std::mem::size_of::<TokenUser>() {
        return None;
    }
    let words = (needed as usize).div_ceil(std::mem::size_of::<usize>());
    let mut buf = vec![0usize; words];
    let buf_bytes = (buf.len() * std::mem::size_of::<usize>()) as DWORD;
    // SAFETY: `buf` is aligned to `usize` and has capacity `buf_bytes >= needed` for `TokenUser`.
    if unsafe {
        GetTokenInformation(
            token.raw(),
            TOKEN_USER,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            buf_bytes,
            &mut needed,
        )
    } == 0
    {
        return None;
    }
    // SAFETY: `GetTokenInformation(TOKEN_USER)` succeeded and filled at least `size_of::<TokenUser>()`.
    let token_user = unsafe { ptr::read_unaligned(buf.as_ptr() as *const TokenUser) };
    if token_user.user.sid.is_null() {
        return None;
    }
    let mut sid_ptr: *mut u16 = ptr::null_mut();
    // SAFETY: `token_user.user.sid` points into `buf` which remains alive during this call.
    if unsafe { ConvertSidToStringSidW(token_user.user.sid, &mut sid_ptr) } == 0
        || sid_ptr.is_null()
    {
        return None;
    }
    // SAFETY: `ConvertSidToStringSidW` returned a NUL-terminated UTF-16 string allocated via `LocalAlloc`.
    let sid = unsafe { from_wide_ptr(sid_ptr) };
    // SAFETY: `sid_ptr` must be released with `LocalFree` after copying out the string.
    unsafe { LocalFree(sid_ptr as *mut std::ffi::c_void) };
    if sid.is_empty() {
        None
    } else {
        Some(sid)
    }
}

/// `\\.\pipe\SebType.<session>.<user_sid>`: apps of every integrity level and app container in
/// the session reach it (via the server's SDDL security descriptor), while other users and
/// sessions remain isolated. Uses the token user SID (`GetTokenInformation(TokenUser)` +
/// `ConvertSidToStringSidW`) instead of `GetUserNameW` because `GetUserNameW` relies on LSA
/// RPC and can fail inside AppContainer sandboxes. Falls back to `GetUserNameW` only if the
/// token SID lookup fails.
pub fn pipe_name_string() -> String {
    let mut session: DWORD = 0;
    // SAFETY: `session` is a valid writable stack `DWORD`.
    unsafe {
        ProcessIdToSessionId(GetCurrentProcessId(), &mut session);
    }
    if let Some(sid) = current_user_sid_string() {
        return format!(r"\\.\pipe\SebType.{session}.{sid}");
    }
    let mut user = [0u16; 257];
    let mut n: DWORD = user.len() as DWORD;
    // SAFETY: `user` is a valid writable stack buffer sized for `GetUserNameW`.
    unsafe {
        if GetUserNameW(user.as_mut_ptr(), &mut n) == 0 {
            user[0] = 0;
        }
    }
    let user_str = from_wide_nul(&user);
    format!(r"\\.\pipe\SebType.{session}.{user_str}")
}

pub fn pipe_name() -> Vec<u16> {
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    NAME.get_or_init(|| to_wide_str(&pipe_name_string()))
        .clone()
}

/// Security descriptor allowing apps at any integrity level and in app containers (including
/// restricted app containers) to connect, with a low mandatory label for low-integrity writes.
struct PipeSecDesc(*mut std::ffi::c_void);
// SAFETY: Security descriptor allocated once by `ConvertStringSecurityDescriptorToSecurityDescriptorW`
// is immutable for the lifetime of the process.
unsafe impl Send for PipeSecDesc {}
// SAFETY: Immutable process-lifetime Win32 security descriptor safe to share across threads.
unsafe impl Sync for PipeSecDesc {}

fn pipe_security_descriptor() -> *mut std::ffi::c_void {
    static SD: OnceLock<PipeSecDesc> = OnceLock::new();
    SD.get_or_init(|| {
        // Owner and SYSTEM retain full access (`GA`); AppContainer (`AC`) and restricted
        // AppContainer (`S-1-15-2-2`) receive `0x0012019F` (`PIPE_CLIENT_ACCESS | 0x04`), which
        // removes `WRITE_DAC`, `WRITE_OWNER`, `DELETE`, and `GENERIC_ALL` while preserving bit
        // `0x04` for a 1-release transition so already-running v0.7.0/v0.8.0 AppContainer TIP DLLs
        // (which open the pipe with `GENERIC_READ | GENERIC_WRITE`) keep working across in-place
        // upgrades without forcing open apps to close.
        let sddl = to_wide_str(
            "D:(A;;GA;;;OW)(A;;GA;;;SY)(A;;0x0012019F;;;AC)(A;;0x0012019F;;;S-1-15-2-2)S:(ML;;NW;;;LW)",
        );
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `sddl` is a NUL-terminated UTF-16 SDDL string and `sd` is a valid out-pointer.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            );
        }
        PipeSecDesc(sd)
    })
    .0
}

/// Creates a message-mode duplex named-pipe server instance.
pub fn create_pipe_instance(name_w: &[u16], with_security: bool) -> PipeHandle {
    let sa = SecurityAttributes {
        n_length: std::mem::size_of::<SecurityAttributes>() as DWORD,
        lp_security_descriptor: if with_security {
            pipe_security_descriptor()
        } else {
            ptr::null_mut()
        },
        b_inherit_handle: 0,
    };
    let sa_ptr = if with_security && !sa.lp_security_descriptor.is_null() {
        &sa as *const SecurityAttributes
    } else {
        ptr::null()
    };
    // Intentionally omit `FILE_FLAG_FIRST_PIPE_INSTANCE`: open apps retain idle client pipe
    // handles (`keeps = true`) and the server exits via `TerminateProcess` or crash, leaving the
    // pipe name alive in `npfs` until those apps close or type. Requiring first-instance would
    // fail server restarts/in-place upgrades with `ERROR_ACCESS_DENIED`; single-instance
    // enforcement is handled by the `Local\SebType.Server` mutex.
    // SAFETY: `name_w` is NUL-terminated UTF-16 and `sa_ptr` is null or points to live `sa`.
    let h = unsafe {
        CreateNamedPipeW(
            name_w.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            65536,
            65536,
            0,
            sa_ptr,
        )
    };
    PipeHandle(h)
}

/// Connects to the named pipe in message mode, retrying `ERROR_PIPE_BUSY` up to `connect_ms`.
pub fn connect_named(name_w: &[u16], connect_ms: u32) -> Result<PipeHandle, u32> {
    let mut waited = 0u32;
    loop {
        // SAFETY: `name_w` is NUL-terminated UTF-16; returned handle is checked before use/close.
        let pipe = unsafe {
            CreateFileW(
                name_w.as_ptr(),
                PIPE_CLIENT_ACCESS,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                ptr::null_mut(),
            )
        };
        if pipe != INVALID_HANDLE_VALUE {
            let mode = PIPE_READMODE_MESSAGE;
            // SAFETY: `pipe` is a valid named-pipe handle; on error we capture `GetLastError` and close it.
            unsafe {
                if SetNamedPipeHandleState(pipe, &mode, ptr::null(), ptr::null()) != 0 {
                    return Ok(PipeHandle(pipe));
                }
                let err = GetLastError();
                CloseHandle(pipe);
                return Err(err);
            }
        }
        // SAFETY: Thread-local Win32 last-error query and bounded wait on `name_w`.
        let err = unsafe { GetLastError() };
        if err != ERROR_PIPE_BUSY || waited >= connect_ms {
            return Err(err);
        }
        // SAFETY: `name_w` is NUL-terminated UTF-16.
        unsafe { WaitNamedPipeW(name_w.as_ptr(), 50) };
        waited = waited.saturating_add(50);
    }
}

pub fn connect(connect_ms: u32) -> Result<PipeHandle, u32> {
    let name = pipe_name();
    connect_named(&name, connect_ms)
}

/// One request and its reply over an existing overlapped connection.
/// On error returns `(win32_error, sent)` where `sent` is true if the request may have gone out.
pub fn exchange(pipe: PipeHandle, request: &Request, reply_ms: u32) -> Result<Reply, (u32, bool)> {
    // SAFETY: Creates an owned manual-reset event wrapped in `OwnedHandle` so it always closes.
    let Some(event) =
        (unsafe { OwnedHandle::from_raw(CreateEventW(ptr::null(), 1, 0, ptr::null())) })
    else {
        // SAFETY: Reads thread-local Win32 error immediately after failed `CreateEventW`.
        return Err((unsafe { GetLastError() }, false));
    };
    let mut o = Overlapped {
        h_event: event.raw(),
        ..Overlapped::default()
    };
    // SAFETY: `GetTickCount64` has no preconditions.
    let start = unsafe { GetTickCount64() };
    let finish = |done: BOOL, o: &mut Overlapped, n: &mut DWORD| -> bool {
        if done != 0 {
            return true;
        }
        // SAFETY: `pipe.0` is an open overlapped pipe, `o` is pinned on stack with live `event`,
        // and `CancelIo` + waiting `GetOverlappedResult` guarantees I/O completes before `o` drops.
        unsafe {
            if GetLastError() != ERROR_IO_PENDING {
                return false;
            }
            let spent = GetTickCount64().saturating_sub(start);
            let rem = (reply_ms as u64).saturating_sub(spent) as DWORD;
            if WaitForSingleObject(o.h_event, rem) != WAIT_OBJECT_0 {
                CancelIo(pipe.0);
                GetOverlappedResult(pipe.0, o, n, 1);
                SetLastError(ERROR_TIMEOUT);
                return false;
            }
            GetOverlappedResult(pipe.0, o, n, 0) != 0
        }
    };

    let out = encode_request(request);
    let mut n: DWORD = 0;
    // SAFETY: `pipe.0` is open; `out`, `n`, and `o` remain live until `finish` completes I/O.
    let write_done = unsafe { WriteFile(pipe.0, out.as_ptr(), out.len() as DWORD, &mut n, &mut o) };
    let mut ok = finish(write_done, &mut o, &mut n) && (n as usize) == out.len();
    // SAFETY: Reads thread-local Win32 last-error code.
    let sent = ok || unsafe { GetLastError() } == ERROR_TIMEOUT;

    let mut incoming = Vec::new();
    let mut buf = [0u8; 16384];
    let mut more = ok;
    while more {
        more = false;
        // SAFETY: `pipe.0` is open; `buf`, `n`, and `o` remain live until `finish` completes I/O.
        let read_done =
            unsafe { ReadFile(pipe.0, buf.as_mut_ptr(), buf.len() as DWORD, &mut n, &mut o) };
        if finish(read_done, &mut o, &mut n) {
            if incoming.len().saturating_add(n as usize) > MAX_PIPE_MESSAGE_BYTES {
                ok = false;
            } else {
                incoming.extend_from_slice(&buf[..n as usize]);
            }
        // SAFETY: Reads thread-local Win32 last-error code.
        } else if unsafe { GetLastError() } == ERROR_MORE_DATA {
            if incoming.len().saturating_add(n as usize) > MAX_PIPE_MESSAGE_BYTES {
                ok = false;
            } else {
                incoming.extend_from_slice(&buf[..n as usize]);
                more = true;
            }
        } else {
            ok = false;
        }
    }
    // SAFETY: Reads thread-local Win32 last-error code before `event` drops.
    let error = unsafe { GetLastError() };
    drop(event);

    if ok {
        if let Some(reply) = decode_reply(&incoming) {
            return Ok(reply);
        }
    }
    Err((error, sent))
}

/// Sends one request on a dedicated connection and reads the reply.
pub fn call_named(
    name_w: &[u16],
    request: &Request,
    connect_ms: u32,
    reply_ms: u32,
) -> Result<Reply, u32> {
    let pipe = connect_named(name_w, connect_ms)?;
    let res = exchange(pipe, request, reply_ms);
    // SAFETY: `pipe` was opened by `connect_named` exclusively for this call.
    unsafe { CloseHandle(pipe.0) };
    res.map_err(|(err, _)| err)
}

pub fn call(request: &Request, connect_ms: u32, reply_ms: u32) -> Result<Reply, u32> {
    let name = pipe_name();
    call_named(&name, request, connect_ms, reply_ms)
}

/// The server's side of a connection: answers each request in turn via `handle(&q, &mut out)` until
/// the client closes the pipe or `handle` returns `false`.
pub fn serve_connection<F>(pipe: PipeHandle, mut handle: F)
where
    F: FnMut(&Request, &mut Vec<u8>) -> bool,
{
    let mut open = true;
    let mut buf = [0u8; 4096];
    let mut incoming = Vec::with_capacity(512);
    let mut out = Vec::with_capacity(512);
    while open {
        incoming.clear();
        let mut read_ok = true;
        let mut more = true;
        while more {
            more = false;
            let mut n: DWORD = 0;
            // SAFETY: Synchronous `ReadFile` on owned server `pipe.0` into stack buffer `buf`.
            let read_res = unsafe {
                ReadFile(
                    pipe.0,
                    buf.as_mut_ptr(),
                    buf.len() as DWORD,
                    &mut n,
                    ptr::null_mut(),
                )
            };
            if read_res != 0 {
                if incoming.len().saturating_add(n as usize) > MAX_PIPE_MESSAGE_BYTES {
                    read_ok = false;
                } else {
                    incoming.extend_from_slice(&buf[..n as usize]);
                }
            // SAFETY: Reads thread-local Win32 last-error code.
            } else if unsafe { GetLastError() } == ERROR_MORE_DATA {
                if incoming.len().saturating_add(n as usize) > MAX_PIPE_MESSAGE_BYTES {
                    read_ok = false;
                } else {
                    incoming.extend_from_slice(&buf[..n as usize]);
                    more = true;
                }
            } else {
                read_ok = false;
            }
        }
        if !read_ok || incoming.is_empty() {
            break;
        }
        let Some(q) = decode_request(&incoming) else {
            break;
        };
        out.clear();
        open = handle(&q, &mut out);
        let mut written: DWORD = 0;
        // SAFETY: Synchronous `WriteFile` of `out` on owned server `pipe.0`.
        if unsafe {
            WriteFile(
                pipe.0,
                out.as_ptr(),
                out.len() as DWORD,
                &mut written,
                ptr::null_mut(),
            )
        } == 0
        {
            break;
        }
    }
    // SAFETY: `pipe` is owned by `serve_connection`; flush, disconnect, and close once.
    unsafe {
        FlushFileBuffers(pipe.0);
        DisconnectNamedPipe(pipe.0);
        CloseHandle(pipe.0);
    }
}

/// On the server's end of a connection: true if the client closed it (stopped waiting for the reply).
pub fn client_gone(pipe: PipeHandle) -> bool {
    let mut available: DWORD = 0;
    // SAFETY: `pipe.0` is an open server pipe handle; `available` is a valid writable `DWORD`.
    unsafe {
        PeekNamedPipe(
            pipe.0,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            &mut available,
            ptr::null_mut(),
        ) == 0
            && GetLastError() == ERROR_BROKEN_PIPE
    }
}

/// Kernel-authenticated named-pipe peer PID for trusted RecentContext scoping (#815).
/// Never trusts caller-supplied `Request::client`; returns 0 if the query fails.
pub fn authenticated_pipe_pid(pipe: PipeHandle) -> u32 {
    if !pipe.is_valid() {
        return 0;
    }
    let mut pid: ULONG = 0;
    // SAFETY: `pipe.0` was checked valid and `pid` is a valid writable `ULONG`.
    if unsafe { GetNamedPipeClientProcessId(pipe.0, &mut pid) } != 0 {
        pid
    } else {
        0
    }
}

/// Kept-connection, hang-guarded named-pipe client (#275/#674).
pub struct Guarded {
    name_w: Vec<u16>,
    reply_ms: u32,
    retry_ms: u32,
    probe_ms: u32,
    client: u32,
    down: AtomicBool,
    tried: AtomicU64,
    idle: Mutex<Vec<PipeHandle>>,
}

impl Guarded {
    pub fn new(reply_ms: u32, retry_ms: u32, probe_ms: u32, client: u32) -> Self {
        Self::with_pipe_name(pipe_name(), reply_ms, retry_ms, probe_ms, client)
    }

    pub fn with_pipe_name(
        name_w: Vec<u16>,
        reply_ms: u32,
        retry_ms: u32,
        probe_ms: u32,
        client: u32,
    ) -> Self {
        Self {
            name_w,
            reply_ms,
            retry_ms,
            probe_ms,
            client,
            down: AtomicBool::new(false),
            tried: AtomicU64::new(0),
            idle: Mutex::new(Vec::new()),
        }
    }

    pub fn down(&self) -> bool {
        self.down.load(Ordering::Relaxed)
    }

    /// Closes all idle kept pipe connections immediately. Call when the last TSF text service in
    /// the host process deactivates or unloads so idle pipe handles and server worker threads are
    /// not leaked across process/DLL lifetime.
    pub fn close_idle(&self) {
        let handles = std::mem::take(&mut *self.idle.lock().unwrap_or_else(|e| e.into_inner()));
        for h in handles {
            // SAFETY: Every handle in `self.idle` is exclusively owned by `Guarded`.
            unsafe { CloseHandle(h.0) };
        }
    }

    pub fn call(&self, mut request: Request) -> Result<Reply, u32> {
        request.client = self.client;
        // SAFETY: `GetCurrentThreadId` has no preconditions.
        request.thread = unsafe { GetCurrentThreadId() };
        if self.down.load(Ordering::Relaxed) {
            // SAFETY: `GetTickCount64` has no preconditions.
            let now = unsafe { GetTickCount64() };
            let last = self.tried.load(Ordering::Relaxed);
            if now.saturating_sub(last) < self.retry_ms as u64
                || self
                    .tried
                    .compare_exchange(last, now, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
            {
                return Err(ERROR_TIMEOUT);
            }
            let mut reset = Request::new(Op::Reset);
            reset.client = self.client;
            match call_named(&self.name_w, &reset, 0, self.probe_ms) {
                Ok(_) => self.down.store(false, Ordering::SeqCst),
                Err(err) => {
                    if err == ERROR_FILE_NOT_FOUND {
                        self.down.store(false, Ordering::SeqCst);
                        return Err(err);
                    }
                    return Err(ERROR_TIMEOUT);
                }
            }
        }
        match self.send(&request) {
            Ok(reply) => Ok(reply),
            Err(err) => {
                if err == ERROR_TIMEOUT {
                    // SAFETY: `GetTickCount64` has no preconditions.
                    self.tried
                        .store(unsafe { GetTickCount64() }, Ordering::SeqCst);
                    self.down.store(true, Ordering::SeqCst);
                }
                Err(err)
            }
        }
    }

    fn send(&self, request: &Request) -> Result<Reply, u32> {
        let kept = self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop();
        if let Some(pipe) = kept {
            match exchange(pipe, request, self.reply_ms) {
                Ok(reply) => {
                    self.keep(pipe, reply.keeps);
                    return Ok(reply);
                }
                Err((err, sent)) => {
                    // SAFETY: `pipe` was removed from `self.idle` and is exclusively owned here.
                    unsafe { CloseHandle(pipe.0) };
                    if sent {
                        return Err(err);
                    }
                }
            }
        }
        let pipe = connect_named(&self.name_w, 1000)?;
        match exchange(pipe, request, self.reply_ms) {
            Ok(reply) => {
                self.keep(pipe, reply.keeps);
                Ok(reply)
            }
            Err((err, _)) => {
                // SAFETY: `pipe` was just opened by `connect_named` and is closed on failure.
                unsafe { CloseHandle(pipe.0) };
                Err(err)
            }
        }
    }

    fn keep(&self, pipe: PipeHandle, kept: bool) {
        if !kept {
            // SAFETY: `pipe` is exclusively owned by caller and not being retained.
            unsafe { CloseHandle(pipe.0) };
            return;
        }
        self.idle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(pipe);
    }
}

impl Drop for Guarded {
    fn drop(&mut self) {
        self.close_idle();
    }
}
