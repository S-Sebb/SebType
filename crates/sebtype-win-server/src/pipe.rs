// SebType on Windows: per-user/per-session named pipe transport, server connection loop,
// and Guarded client wrapper (port of windows/src/pipe.h). Apache-2.0, SebType.

#![cfg(windows)]

use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::protocol::{decode_reply, decode_request, encode_request, Op, Reply, Request};
use crate::win32::*;

/// Upper bound on a single named-pipe message payload (4 MiB) so a misbehaving peer cannot OOM the server.
pub const MAX_PIPE_MESSAGE_BYTES: usize = 4 * 1024 * 1024;

/// Raw Windows `HANDLE` wrapper that is `Send` (Win32 pipe/kernel handles are process-wide).
#[derive(Clone, Copy, Debug)]
pub struct PipeHandle(pub HANDLE);

unsafe impl Send for PipeHandle {}
unsafe impl Sync for PipeHandle {}

impl PipeHandle {
    pub fn is_valid(self) -> bool {
        !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE
    }
}

/// `\\.\pipe\SebType.<session>.<user>`: apps of every integrity level and app container in the
/// session reach it (via the server's SDDL security descriptor), other users and sessions have
/// their own. Matches `windows/src/pipe.h::pipeName()` byte-for-byte.
pub fn pipe_name_string() -> String {
    let mut session: DWORD = 0;
    let mut user = [0u16; 257];
    let mut n: DWORD = user.len() as DWORD;
    unsafe {
        ProcessIdToSessionId(GetCurrentProcessId(), &mut session);
        if GetUserNameW(user.as_mut_ptr(), &mut n) == 0 {
            user[0] = 0;
        }
    }
    let user_str = from_wide_nul(&user);
    format!(r"\\.\pipe\SebType.{session}.{user_str}")
}

pub fn pipe_name() -> Vec<u16> {
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    NAME.get_or_init(|| to_wide_str(&pipe_name_string())).clone()
}

/// Security descriptor allowing apps at any integrity level and in app containers (including
/// restricted app containers) to connect, with a low mandatory label for low-integrity writes.
struct PipeSecDesc(*mut std::ffi::c_void);
unsafe impl Send for PipeSecDesc {}
unsafe impl Sync for PipeSecDesc {}

fn pipe_security_descriptor() -> *mut std::ffi::c_void {
    static SD: OnceLock<PipeSecDesc> = OnceLock::new();
    SD.get_or_init(|| {
        let sddl = to_wide_str(
            "D:(A;;GA;;;OW)(A;;GA;;;SY)(A;;GA;;;AC)(A;;GA;;;S-1-15-2-2)S:(ML;;NW;;;LW)",
        );
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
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
        let pipe = unsafe {
            CreateFileW(
                name_w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                ptr::null_mut(),
            )
        };
        if pipe != INVALID_HANDLE_VALUE {
            let mode = PIPE_READMODE_MESSAGE;
            if unsafe { SetNamedPipeHandleState(pipe, &mode, ptr::null(), ptr::null()) } != 0 {
                return Ok(PipeHandle(pipe));
            }
            let err = unsafe { GetLastError() };
            unsafe { CloseHandle(pipe) };
            return Err(err);
        }
        let err = unsafe { GetLastError() };
        if err != ERROR_PIPE_BUSY || waited >= connect_ms {
            return Err(err);
        }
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
pub fn exchange(
    pipe: PipeHandle,
    request: &Request,
    reply_ms: u32,
) -> Result<Reply, (u32, bool)> {
    let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if event.is_null() {
        return Err((unsafe { GetLastError() }, false));
    }
    let mut o = Overlapped {
        h_event: event,
        ..Overlapped::default()
    };
    let start = unsafe { GetTickCount64() };
    let finish = |done: BOOL, o: &mut Overlapped, n: &mut DWORD| -> bool {
        if done != 0 {
            return true;
        }
        if unsafe { GetLastError() } != ERROR_IO_PENDING {
            return false;
        }
        let spent = unsafe { GetTickCount64() }.saturating_sub(start);
        let rem = (reply_ms as u64).saturating_sub(spent) as DWORD;
        if unsafe { WaitForSingleObject(o.h_event, rem) } != WAIT_OBJECT_0 {
            unsafe {
                CancelIo(pipe.0);
                GetOverlappedResult(pipe.0, o, n, 1);
                SetLastError(ERROR_TIMEOUT);
            }
            return false;
        }
        unsafe { GetOverlappedResult(pipe.0, o, n, 0) != 0 }
    };

    let out = encode_request(request);
    let mut n: DWORD = 0;
    let write_done = unsafe {
        WriteFile(
            pipe.0,
            out.as_ptr(),
            out.len() as DWORD,
            &mut n,
            &mut o,
        )
    };
    let mut ok = finish(write_done, &mut o, &mut n) && (n as usize) == out.len();
    let sent = ok || unsafe { GetLastError() } == ERROR_TIMEOUT;

    let mut incoming = Vec::new();
    let mut buf = [0u8; 16384];
    let mut more = ok;
    while more {
        more = false;
        let read_done = unsafe {
            ReadFile(
                pipe.0,
                buf.as_mut_ptr(),
                buf.len() as DWORD,
                &mut n,
                &mut o,
            )
        };
        if finish(read_done, &mut o, &mut n) {
            if incoming.len().saturating_add(n as usize) > MAX_PIPE_MESSAGE_BYTES {
                ok = false;
            } else {
                incoming.extend_from_slice(&buf[..n as usize]);
            }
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
    let error = unsafe { GetLastError() };
    unsafe { CloseHandle(event) };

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
            if unsafe {
                ReadFile(
                    pipe.0,
                    buf.as_mut_ptr(),
                    buf.len() as DWORD,
                    &mut n,
                    ptr::null_mut(),
                )
            } != 0
            {
                if incoming.len().saturating_add(n as usize) > MAX_PIPE_MESSAGE_BYTES {
                    read_ok = false;
                } else {
                    incoming.extend_from_slice(&buf[..n as usize]);
                }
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
    unsafe {
        FlushFileBuffers(pipe.0);
        DisconnectNamedPipe(pipe.0);
        CloseHandle(pipe.0);
    }
}

/// On the server's end of a connection: true if the client closed it (stopped waiting for the reply).
pub fn client_gone(pipe: PipeHandle) -> bool {
    let mut available: DWORD = 0;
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
    if unsafe { GetNamedPipeClientProcessId(pipe.0, &mut pid) } != 0 {
        pid
    } else {
        0
    }
}

/// Kept-connection, hang-guarded pipe client (port of `windows/src/pipe.h::Guarded`, #275/#674).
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
            unsafe { CloseHandle(h.0) };
        }
    }

    pub fn call(&self, mut request: Request) -> Result<Reply, u32> {
        request.client = self.client;
        request.thread = unsafe { GetCurrentThreadId() };
        if self.down.load(Ordering::Relaxed) {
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
                unsafe { CloseHandle(pipe.0) };
                Err(err)
            }
        }
    }

    fn keep(&self, pipe: PipeHandle, kept: bool) {
        if !kept {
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
