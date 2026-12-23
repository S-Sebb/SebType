//! Thin POSIX / Linux syscall FFI bindings (zero third-party crate dependencies).
#![allow(dead_code, non_camel_case_types)]

use std::ffi::{c_char, c_int, c_long, c_short, c_uint, c_ulong, c_void, CStr};

pub type pid_t = i32;
pub type off_t = i64;
pub type ssize_t = isize;

pub const CLOCK_MONOTONIC: c_int = 1;
pub const SIGINT: c_int = 2;
pub const SIGKILL: c_int = 9;
pub const SIGTERM: c_int = 15;
pub const SIG_BLOCK: c_int = 0;
pub const SIG_SETMASK: c_int = 2;
pub const WNOHANG: c_int = 1;

pub const X_OK: c_int = 1;
pub const O_RDWR: c_int = 2;
pub const STDIN_FILENO: c_int = 0;
pub const STDOUT_FILENO: c_int = 1;

pub const EINTR: c_int = 4;
pub const EAGAIN: c_int = 11;

pub const EFD_NONBLOCK: c_int = 0x800;
pub const EFD_CLOEXEC: c_int = 0x80000;
pub const MFD_CLOEXEC: c_uint = 1;

pub const EPOLLIN: u32 = 0x001;
pub const EPOLLOUT: u32 = 0x004;
pub const EPOLLERR: u32 = 0x008;
pub const EPOLLHUP: u32 = 0x010;

pub const POLLIN: c_short = 0x001;
pub const POLLOUT: c_short = 0x004;
pub const POLLERR: c_short = 0x008;
pub const POLLHUP: c_short = 0x010;
pub const POLLNVAL: c_short = 0x020;

pub const PROT_READ: c_int = 1;
pub const PROT_WRITE: c_int = 2;
pub const MAP_SHARED: c_int = 1;
pub const MAP_PRIVATE: c_int = 2;
pub const MAP_FAILED: *mut c_void = !0usize as *mut c_void;

pub const AF_UNIX: c_int = 1;
pub const SOCK_STREAM: c_int = 1;
pub const SOCK_NONBLOCK: c_int = 0x800;
pub const SOCK_CLOEXEC: c_int = 0x80000;

pub const BTN_LEFT: u32 = 272;

#[repr(C)]
#[derive(Copy, Clone)]
pub struct sigset_t {
    pub val: [u64; 16],
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct pollfd {
    pub fd: c_int,
    pub events: c_short,
    pub revents: c_short,
}

#[cfg(target_os = "linux")]
extern "C" {
    pub fn __errno_location() -> *mut c_int;
    pub fn strerror(errnum: c_int) -> *const c_char;
    pub fn free(ptr: *mut c_void);

    pub fn getpid() -> pid_t;
    pub fn access(pathname: *const c_char, mode: c_int) -> c_int;
    pub fn open(pathname: *const c_char, flags: c_int, ...) -> c_int;
    pub fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
    pub fn close(fd: c_int) -> c_int;
    pub fn read(fd: c_int, buf: *mut c_void, count: usize) -> ssize_t;
    pub fn write(fd: c_int, buf: *const c_void, count: usize) -> ssize_t;
    pub fn ftruncate(fd: c_int, length: off_t) -> c_int;
    pub fn poll(fds: *mut pollfd, nfds: c_ulong, timeout: c_int) -> c_int;

    pub fn eventfd(initval: c_uint, flags: c_int) -> c_int;
    pub fn memfd_create(name: *const c_char, flags: c_uint) -> c_int;
    pub fn mmap(
        addr: *mut c_void,
        length: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: off_t,
    ) -> *mut c_void;
    pub fn munmap(addr: *mut c_void, length: usize) -> c_int;

    pub fn sigemptyset(set: *mut sigset_t) -> c_int;
    pub fn sigaddset(set: *mut sigset_t, signum: c_int) -> c_int;
    pub fn sigprocmask(how: c_int, set: *const sigset_t, oldset: *mut sigset_t) -> c_int;

    pub fn fork() -> pid_t;
    pub fn execv(pathname: *const c_char, argv: *const *const c_char) -> c_int;
    pub fn waitpid(pid: pid_t, wstatus: *mut c_int, options: c_int) -> pid_t;
    pub fn kill(pid: pid_t, sig: c_int) -> c_int;
    pub fn _exit(status: c_int) -> !;

    pub fn socketpair(domain: c_int, ty: c_int, protocol: c_int, sv: *mut c_int) -> c_int;
    pub fn sysconf(name: c_int) -> c_long;
}

#[cfg(target_os = "linux")]
pub fn last_errno() -> c_int {
    // SAFETY: `__errno_location()` returns a valid thread-local `c_int*` in glibc/musl.
    unsafe { *__errno_location() }
}

#[cfg(target_os = "linux")]
pub fn strerror_string(errnum: c_int) -> String {
    // SAFETY: `strerror` returns null or a valid NUL-terminated C string.
    unsafe {
        let p = strerror(errnum);
        if p.is_null() {
            format!("errno {errnum}")
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn getpid_portable() -> i32 {
    std::process::id() as i32
}

#[cfg(target_os = "linux")]
pub fn getpid_portable() -> i32 {
    // SAFETY: POSIX `getpid(2)` has no preconditions and cannot fail.
    unsafe { getpid() }
}
