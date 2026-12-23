//! Thin OS abstractions for `sebtype-lm` (zero third-party crates):
//! - Demand-paged anonymous `mmap` + `madvise(MADV_DONTNEED)` for `LazyArena<T>` on Unix (with
//!   `Vec` fallback on Windows / non-Unix).
//! - Android `setpriority(PRIO_PROCESS, 0, 0)` for LM worker threads (normal `nice = 0`
//!   priority so LM threads share CPU fairly rather than yielding behind background apps, while
//!   remaining below UI `-10` and `SebTypeEngine` `-4`).
//!
//! Read-only file mapping lives in `sebtype_core::mmap::MappedFile`.
//!
//! Apache-2.0, SebType.

mod private {
    pub trait Sealed {}
    impl Sealed for u8 {}
    impl Sealed for u16 {}
    impl Sealed for i32 {}
    impl Sealed for u32 {}
    impl Sealed for u64 {}
    impl Sealed for f32 {}
}

/// Marker trait for POD types where an all-zero bit pattern is valid and alignment fits within a page.
pub trait Zeroable: Copy + Default + private::Sealed {}
impl Zeroable for u8 {}
impl Zeroable for u16 {}
impl Zeroable for i32 {}
impl Zeroable for u32 {}
impl Zeroable for u64 {}
impl Zeroable for f32 {}

#[cfg(unix)]
mod unix {
    use std::ffi::{c_int, c_void};

    pub(super) const PROT_READ: c_int = 1;
    pub(super) const PROT_WRITE: c_int = 2;
    pub(super) const MAP_PRIVATE: c_int = 0x02;

    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    pub(super) const MAP_ANONYMOUS: c_int = 0x1000;
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    pub(super) const MAP_ANONYMOUS: c_int = 0x20;

    pub(super) const MADV_DONTNEED: c_int = 4;
    pub(super) const MAP_FAILED: *mut c_void = !0usize as *mut c_void;

    // Matches standard C `off_t` width (anonymous mmap always passes offset 0).
    pub(super) type OffT = isize;

    extern "C" {
        pub(super) fn mmap(
            addr: *mut c_void,
            length: usize,
            prot: c_int,
            flags: c_int,
            fd: c_int,
            offset: OffT,
        ) -> *mut c_void;
        pub(super) fn munmap(addr: *mut c_void, length: usize) -> c_int;
        pub(super) fn madvise(addr: *mut c_void, length: usize, advice: c_int) -> c_int;
        #[cfg(target_os = "android")]
        fn setpriority(which: c_int, who: u32, prio: c_int) -> c_int;
    }

    #[cfg(target_os = "android")]
    pub(super) fn set_worker_nice() {
        const PRIO_PROCESS: c_int = 0;
        // SAFETY: `setpriority(PRIO_PROCESS, 0, 0)` requests normal `nice = 0` scheduling
        // priority for the calling worker thread on Android without touching memory, so LM
        // threads share CPU fairly rather than yielding behind background apps while remaining
        // below UI (-10) and SebTypeEngine (-4).
        unsafe {
            setpriority(PRIO_PROCESS, 0, 0);
        }
    }
}

/// Set Android worker thread nice value to 0 (no-op on other OSes).
#[inline]
pub fn set_worker_nice() {
    #[cfg(target_os = "android")]
    unix::set_worker_nice();
}

/// Demand-paged zero-initialized arena (`LazyArena<T>`).
///
/// Uses anonymous `mmap` on Unix so untouched KV/Canon arena pages consume zero physical RSS/PSS,
/// and `madvise(MADV_DONTNEED)` returns unused tail pages on `reset_pages()` / `discard_range()`.
/// Falls back to `Vec<T>` on non-Unix or if `mmap` fails.
pub struct LazyArena<T: Zeroable> {
    ptr: *mut T,
    count: usize,
    vec: Vec<T>,
    #[cfg(unix)]
    map_base: *mut u8,
    #[cfg(unix)]
    map_bytes: usize,
}

// SAFETY: `LazyArena` exclusively owns its backing buffer or anonymous mmap region.
unsafe impl<T: Zeroable + Send> Send for LazyArena<T> {}
// SAFETY: Shared `&LazyArena<T>` references only expose shared `&[T]` views with no interior mutability.
unsafe impl<T: Zeroable + Sync> Sync for LazyArena<T> {}

impl<T: Zeroable> Default for LazyArena<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Zeroable> LazyArena<T> {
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

    /// Allocates `count` zero-initialized elements. Returns `false` if allocation overflows
    /// `isize::MAX` or fails; never leaves `count > 0` with a null pointer.
    pub fn allocate(&mut self, count: usize) -> bool {
        self.release();
        if count == 0 {
            return true;
        }
        let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
            return false;
        };
        if bytes > isize::MAX as usize {
            return false;
        }

        #[cfg(unix)]
        {
            if std::mem::align_of::<T>() <= sebtype_core::mmap::page_size() {
                // SAFETY: Anonymous zero-filled `PROT_READ | PROT_WRITE` mapping of `bytes <= isize::MAX`;
                // page-aligned pointer satisfies `align_of::<T>()` and all-zero bytes are valid for `T: Zeroable`.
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
                    self.count = count;
                    return true;
                }
            }
        }

        if self.vec.try_reserve_exact(count).is_err() {
            return false;
        }
        self.vec.resize(count, T::default());
        self.ptr = self.vec.as_mut_ptr();
        self.count = count;
        true
    }

    pub fn release(&mut self) {
        #[cfg(unix)]
        if !self.map_base.is_null() {
            // SAFETY: `self.map_base` and `self.map_bytes` came from a live `mmap` in `allocate`
            // and are unmapped exactly once before nulling `self.map_base`.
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
            // SAFETY: `self.map_base` is page-aligned for `self.map_bytes` of anonymous memory;
            // `MADV_DONTNEED` zeroes those pages on Linux/Android, which is valid for `T: Zeroable`.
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
            let page = sebtype_core::mmap::page_size();
            let start = byte_offset.saturating_add(page - 1) & !(page - 1);
            let end = byte_offset.saturating_add(byte_len).min(self.map_bytes) & !(page - 1);
            if end > start {
                // SAFETY: `start..end` is page-aligned and bounded within `0..self.map_bytes`;
                // zeroing anonymous `T: Zeroable` pages preserves validity.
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
            // SAFETY: `self.ptr` points to `self.count` valid initialized `T` elements owned by `self`.
            unsafe { std::slice::from_raw_parts(self.ptr, self.count) }
        }
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        if self.count == 0 {
            &mut []
        } else {
            // SAFETY: `self.ptr` points to `self.count` uniquely owned initialized `T` elements.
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

impl<T: Zeroable> Drop for LazyArena<T> {
    fn drop(&mut self) {
        self.release();
    }
}
