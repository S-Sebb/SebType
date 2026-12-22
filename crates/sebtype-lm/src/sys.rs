//! Thin OS abstractions (zero external crates):
//! - Unix: read-only `mmap` for `.sblm` files, demand-paged anonymous `mmap` + `madvise(MADV_DONTNEED)`
//!   for `LazyArena<T>`, and Android `setpriority(PRIO_PROCESS, 0, 5)` for background worker threads.
//! - Non-Unix (Windows): aligned heap buffer fallback.
//!
//! Apache-2.0, SebType.

use std::fs::File;
#[cfg(not(unix))]
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[cfg(unix)]
mod unix {
    use std::ffi::c_void;
    use std::os::fd::AsRawFd;
    use std::sync::OnceLock;

    pub const PROT_READ: i32 = 1;
    pub const PROT_WRITE: i32 = 2;
    pub const MAP_PRIVATE: i32 = 0x02;

    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))]
    pub const MAP_ANONYMOUS: i32 = 0x1000;
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd")))]
    pub const MAP_ANONYMOUS: i32 = 0x20;

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub const MADV_DONTNEED: i32 = 4;
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    pub const MADV_DONTNEED: i32 = 4;

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    const SC_PAGESIZE: i32 = 29;
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    const SC_PAGESIZE: i32 = 30;

    pub const MAP_FAILED: *mut c_void = !0usize as *mut c_void;

    extern "C" {
        pub fn mmap(
            addr: *mut c_void,
            length: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: i64,
        ) -> *mut c_void;
        pub fn munmap(addr: *mut c_void, length: usize) -> i32;
        pub fn madvise(addr: *mut c_void, length: usize, advice: i32) -> i32;
        fn sysconf(name: i32) -> isize;
        #[cfg(target_os = "android")]
        fn setpriority(which: i32, who: u32, prio: i32) -> i32;
    }

    pub fn page_size() -> usize {
        static PAGE: OnceLock<usize> = OnceLock::new();
        *PAGE.get_or_init(|| {
            let p = unsafe { sysconf(SC_PAGESIZE) };
            if p > 0 {
                p as usize
            } else {
                4096
            }
        })
    }

    #[cfg(target_os = "android")]
    pub fn set_worker_nice() {
        const PRIO_PROCESS: i32 = 0;
        unsafe {
            setpriority(PRIO_PROCESS, 0, 5);
        }
    }

    pub fn mmap_file_slice(file: &std::fs::File, offset: u64, len: usize) -> Option<(*mut u8, usize, usize)> {
        let page = page_size() as u64;
        let map_off = (offset / page) * page;
        let delta = (offset - map_off) as usize;
        let map_len = delta.checked_add(len)?;
        let ptr = unsafe {
            mmap(
                std::ptr::null_mut(),
                map_len,
                PROT_READ,
                MAP_PRIVATE,
                file.as_raw_fd(),
                map_off as i64,
            )
        };
        if ptr == MAP_FAILED || ptr.is_null() {
            return None;
        }
        Some((ptr as *mut u8, map_len, delta))
    }
}

/// Set Android worker thread nice value to +5 (no-op on other OSes).
#[inline]
pub fn set_worker_nice() {
    #[cfg(target_os = "android")]
    unix::set_worker_nice();
}

/// Read-only backing memory for a `.sblm` model: zero-copy `mmap` on Unix or owned buffer.
pub enum Backing {
    Owned(Vec<u8>),
    #[cfg(unix)]
    Mapped {
        base: *mut u8,
        map_len: usize,
        delta: usize,
        len: usize,
    },
}

// SAFETY: Backing is read-only after creation and owns its mapping/buffer exclusively.
unsafe impl Send for Backing {}
unsafe impl Sync for Backing {}

impl Backing {
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        Self::Owned(bytes)
    }

    /// Open a standalone `.sblm` file or an uncompressed byte slice `[offset, offset+length)` inside
    /// a container (e.g., an Android APK). When `length == 0`, maps until EOF.
    ///
    /// Returns `(Backing, slice_offset_mod_4)` where `slice_offset_mod_4` preserves the file offset
    /// alignment check even on non-Unix fallback paths.
    pub fn open_file(path: &Path, offset: i64, length: i64) -> Option<(Self, usize)> {
        if path.as_os_str().is_empty() || offset < 0 || length < 0 {
            return None;
        }
        #[cfg(not(unix))]
        let mut file = File::open(path).ok()?;
        #[cfg(unix)]
        let file = File::open(path).ok()?;
        let file_size = file.metadata().ok()?.len();
        let off = offset as u64;
        if file_size <= off {
            return None;
        }
        let avail = file_size - off;
        let use_len = if length > 0 {
            (length as u64).min(avail)
        } else {
            avail
        };
        let use_len = usize::try_from(use_len).ok()?;

        #[cfg(unix)]
        {
            let (base, map_len, delta) = unix::mmap_file_slice(&file, off, use_len)?;
            let slice_align = (base as usize).wrapping_add(delta) & 3;
            Some((
                Self::Mapped {
                    base,
                    map_len,
                    delta,
                    len: use_len,
                },
                slice_align,
            ))
        }

        #[cfg(not(unix))]
        {
            file.seek(SeekFrom::Start(off)).ok()?;
            let mut buf = vec![0u8; use_len];
            file.read_exact(&mut buf).ok()?;
            let slice_align = (off as usize) & 3;
            Some((Self::Owned(buf), slice_align))
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        match self {
            Self::Owned(v) => v.as_slice(),
            #[cfg(unix)]
            Self::Mapped {
                base, delta, len, ..
            } => unsafe { std::slice::from_raw_parts(base.add(*delta), *len) },
        }
    }
}

impl Drop for Backing {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Self::Mapped { base, map_len, .. } = *self {
            if !base.is_null() && map_len > 0 {
                unsafe {
                    unix::munmap(base as *mut std::ffi::c_void, map_len);
                }
            }
        }
    }
}

/// Demand-paged zero-initialized arena (`LazyArena<T>`).
///
/// Uses anonymous `mmap` on Unix so untouched KV/Canon arena pages consume zero physical RSS/PSS,
/// and `madvise(MADV_DONTNEED)` returns unused tail pages on `reset_pages()` / `discard_range()`.
/// Falls back to `Vec<T>` on non-Unix or if `mmap` fails.
pub struct LazyArena<T: Copy + Default> {
    ptr: *mut T,
    count: usize,
    vec: Vec<T>,
    #[cfg(unix)]
    map_base: *mut u8,
    #[cfg(unix)]
    map_bytes: usize,
}

// SAFETY: LazyArena exclusively owns its backing buffer/mmap.
unsafe impl<T: Copy + Default + Send> Send for LazyArena<T> {}
unsafe impl<T: Copy + Default + Sync> Sync for LazyArena<T> {}

impl<T: Copy + Default> Default for LazyArena<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Copy + Default> LazyArena<T> {
    pub fn new() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            count: 0,
            vec: Vec::new(),
            #[cfg(unix)]
            map_base: std::ptr::null_mut(),
            #[cfg(unix)]
            map_bytes: 0,
        }
    }

    pub fn allocate(&mut self, count: usize) {
        self.release();
        if count == 0 {
            return;
        }
        self.count = count;

        #[cfg(unix)]
        {
            let bytes = count
                .checked_mul(std::mem::size_of::<T>())
                .expect("LazyArena byte size overflow");
            let p = unsafe {
                unix::mmap(
                    std::ptr::null_mut(),
                    bytes,
                    unix::PROT_READ | unix::PROT_WRITE,
                    unix::MAP_PRIVATE | unix::MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            if p != unix::MAP_FAILED && !p.is_null() {
                self.map_base = p as *mut u8;
                self.map_bytes = bytes;
                self.ptr = p as *mut T;
                return;
            }
        }

        self.vec.resize(count, T::default());
        self.ptr = self.vec.as_mut_ptr();
    }

    pub fn release(&mut self) {
        #[cfg(unix)]
        if !self.map_base.is_null() {
            unsafe {
                unix::munmap(self.map_base as *mut std::ffi::c_void, self.map_bytes);
            }
            self.map_base = std::ptr::null_mut();
            self.map_bytes = 0;
        }
        self.vec.clear();
        self.vec.shrink_to_fit();
        self.ptr = std::ptr::null_mut();
        self.count = 0;
    }

    pub fn reset_pages(&mut self) {
        #[cfg(unix)]
        if !self.map_base.is_null() && self.map_bytes > 0 {
            unsafe {
                unix::madvise(
                    self.map_base as *mut std::ffi::c_void,
                    self.map_bytes,
                    unix::MADV_DONTNEED,
                );
            }
        }
    }

    pub fn discard_range(&mut self, byte_offset: usize, byte_len: usize) {
        #[cfg(unix)]
        {
            if self.map_base.is_null() || byte_len == 0 {
                return;
            }
            let page = unix::page_size();
            let start = byte_offset.saturating_add(page - 1) & !(page - 1);
            let end = byte_offset.saturating_add(byte_len).min(self.map_bytes) & !(page - 1);
            if end > start {
                unsafe {
                    unix::madvise(
                        self.map_base.add(start) as *mut std::ffi::c_void,
                        end - start,
                        unix::MADV_DONTNEED,
                    );
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = (byte_offset, byte_len);
        }
    }

    #[inline]
    pub fn as_ptr(&self) -> *const T {
        self.ptr
    }

    #[inline]
    pub fn as_mut_ptr(&mut self) -> *mut T {
        self.ptr
    }

    #[inline]
    pub fn as_slice(&self) -> &[T] {
        if self.count == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.ptr, self.count) }
        }
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        if self.count == 0 {
            &mut []
        } else {
            unsafe { std::slice::from_raw_parts_mut(self.ptr, self.count) }
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.count
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

impl<T: Copy + Default> Drop for LazyArena<T> {
    fn drop(&mut self) {
        self.release();
    }
}
