//! Thin OS abstractions (zero external crates):
//! - Unix: read-only `mmap` for `.sblm` files (using `getpagesize()` so Linux, Android Bionic,
//!   and macOS all get the exact page size), demand-paged anonymous `mmap` + `madvise(MADV_DONTNEED)`
//!   for `LazyArena<T>`, and Android `setpriority(PRIO_PROCESS, 0, 5)` for background worker threads.
//! - Windows: zero-copy `CreateFileMappingW` + `MapViewOfFile` for `.sblm` files (respecting
//!   `dwAllocationGranularity` and `FILE_SHARE_READ`), with `Vec` fallback for `LazyArena<T>`.
//!
//! Apache-2.0, SebType.

use std::path::Path;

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
    use std::ffi::c_void;
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::sync::OnceLock;

    pub const PROT_READ: i32 = 1;
    pub const PROT_WRITE: i32 = 2;
    pub const MAP_PRIVATE: i32 = 0x02;

    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    pub const MAP_ANONYMOUS: i32 = 0x1000;
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    pub const MAP_ANONYMOUS: i32 = 0x20;

    pub const MADV_DONTNEED: i32 = 4;
    pub const MAP_FAILED: *mut c_void = !0usize as *mut c_void;

    // Matches standard C `off_t` width (64-bit on LP64, 32-bit on ILP32 unless LFS).
    pub type OffT = isize;

    extern "C" {
        pub fn mmap(
            addr: *mut c_void,
            length: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: OffT,
        ) -> *mut c_void;
        pub fn munmap(addr: *mut c_void, length: usize) -> i32;
        pub fn madvise(addr: *mut c_void, length: usize, advice: i32) -> i32;
        fn getpagesize() -> i32;
        #[cfg(target_os = "android")]
        fn setpriority(which: i32, who: u32, prio: i32) -> i32;
    }

    pub fn page_size() -> usize {
        static PAGE: OnceLock<usize> = OnceLock::new();
        *PAGE.get_or_init(|| {
            let p = unsafe { getpagesize() };
            if p >= 4096 && (p as usize).is_power_of_two() {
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

    pub fn mmap_file_slice(file: &File, offset: u64, len: usize) -> Option<(*mut u8, usize, usize)> {
        let page = page_size() as u64;
        let map_off = (offset / page) * page;
        let map_off_t = OffT::try_from(map_off).ok()?;
        let delta = usize::try_from(offset - map_off).ok()?;
        let map_len = delta.checked_add(len)?;
        if map_len > isize::MAX as usize {
            return None;
        }
        let ptr = unsafe {
            mmap(
                std::ptr::null_mut(),
                map_len,
                PROT_READ,
                MAP_PRIVATE,
                file.as_raw_fd(),
                map_off_t,
            )
        };
        if ptr == MAP_FAILED || ptr.is_null() {
            return None;
        }
        Some((ptr as *mut u8, map_len, delta))
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
    const PAGE_READONLY: u32 = 0x02;
    const FILE_MAP_READ: u32 = 0x0004;
    const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

    #[repr(C)]
    #[allow(dead_code)]
    struct SystemInfo {
        dw_oem_id: u32,
        dw_page_size: u32,
        lp_minimum_application_address: *mut c_void,
        lp_maximum_application_address: *mut c_void,
        dw_active_processor_mask: usize,
        dw_number_of_processors: u32,
        dw_processor_type: u32,
        dw_allocation_granularity: u32,
        w_processor_level: u16,
        w_processor_revision: u16,
    }

    struct HandleGuard(*mut c_void);
    impl HandleGuard {
        fn into_raw(mut self) -> *mut c_void {
            let h = self.0;
            self.0 = std::ptr::null_mut();
            h
        }
    }
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: *mut c_void,
        ) -> *mut c_void;
        fn GetFileSizeEx(h_file: *mut c_void, lp_file_size: *mut i64) -> i32;
        fn GetSystemInfo(lp_system_info: *mut SystemInfo);
        fn CreateFileMappingW(
            h_file: *mut c_void,
            lp_attributes: *const c_void,
            fl_protect: u32,
            dw_maximum_size_high: u32,
            dw_maximum_size_low: u32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn MapViewOfFile(
            h_file_mapping_object: *mut c_void,
            dw_desired_access: u32,
            dw_file_offset_high: u32,
            dw_file_offset_low: u32,
            dw_number_of_bytes_to_map: usize,
        ) -> *mut c_void;
        pub fn UnmapViewOfFile(lp_base_address: *const c_void) -> i32;
        pub fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    pub struct WinMapping {
        pub file_handle: *mut c_void,
        pub map_handle: *mut c_void,
        pub base: *mut u8,
        pub delta: usize,
        pub len: usize,
    }

    pub fn mmap_file_slice(path: &Path, offset: u64, length: u64) -> Option<WinMapping> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);

        let fh = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if fh == INVALID_HANDLE_VALUE || fh.is_null() {
            return None;
        }

        let fh = HandleGuard(fh);

        let mut fsize: i64 = 0;
        if unsafe { GetFileSizeEx(fh.0, &mut fsize) } == 0 || fsize <= 0 || (fsize as u64) <= offset
        {
            return None;
        }
        let avail = (fsize as u64) - offset;
        let use_len_u64 = if length > 0 { length.min(avail) } else { avail };
        let use_len = usize::try_from(use_len_u64).ok()?;
        if use_len == 0 {
            return None;
        }

        let mut si = SystemInfo {
            dw_oem_id: 0,
            dw_page_size: 0,
            lp_minimum_application_address: std::ptr::null_mut(),
            lp_maximum_application_address: std::ptr::null_mut(),
            dw_active_processor_mask: 0,
            dw_number_of_processors: 0,
            dw_processor_type: 0,
            dw_allocation_granularity: 0,
            w_processor_level: 0,
            w_processor_revision: 0,
        };
        unsafe {
            GetSystemInfo(&mut si);
        }
        let gran = if si.dw_allocation_granularity > 0 {
            si.dw_allocation_granularity as u64
        } else {
            65536
        };
        let map_off = (offset / gran) * gran;
        let delta = usize::try_from(offset - map_off).ok()?;
        let map_len = delta.checked_add(use_len)?;
        if map_len > isize::MAX as usize {
            return None;
        }

        let mh = unsafe {
            CreateFileMappingW(fh.0, std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null())
        };
        if mh.is_null() {
            return None;
        }
        let mh = HandleGuard(mh);

        let view = unsafe {
            MapViewOfFile(
                mh.0,
                FILE_MAP_READ,
                (map_off >> 32) as u32,
                (map_off & 0xFFFF_FFFF) as u32,
                map_len,
            )
        };
        if view.is_null() {
            return None;
        }

        Some(WinMapping {
            file_handle: fh.into_raw(),
            map_handle: mh.into_raw(),
            base: view as *mut u8,
            delta,
            len: use_len,
        })
    }
}

/// Set Android worker thread nice value to +5 (no-op on other OSes).
#[inline]
pub fn set_worker_nice() {
    #[cfg(target_os = "android")]
    unix::set_worker_nice();
}

enum BackingInner {
    Owned(Vec<u8>),
    #[cfg(unix)]
    Mapped {
        base: *mut u8,
        map_len: usize,
        delta: usize,
        len: usize,
    },
    #[cfg(windows)]
    Mapped(win::WinMapping),
}

/// Opaque read-only backing memory for a `.sblm` model: zero-copy `mmap` on Unix and Windows,
/// or an owned byte buffer. Raw pointers are strictly encapsulated.
pub struct Backing(BackingInner);

// SAFETY: Backing is read-only after creation and exclusively owns its mapping or buffer.
unsafe impl Send for Backing {}
unsafe impl Sync for Backing {}

impl Backing {
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        Self(BackingInner::Owned(bytes))
    }

    /// Open a standalone `.sblm` file or an uncompressed byte slice `[offset, offset+length)` inside
    /// a container (e.g., an Android APK). When `length == 0`, maps until EOF.
    ///
    /// Returns `(Backing, slice_offset_mod_4)`.
    pub fn open_file(path: &Path, offset: i64, length: i64) -> Option<(Self, usize)> {
        if path.as_os_str().is_empty() || offset < 0 || length < 0 {
            return None;
        }
        let off = offset as u64;
        let req_len = length as u64;

        #[cfg(unix)]
        {
            let file = std::fs::File::open(path).ok()?;
            let file_size = file.metadata().ok()?.len();
            if file_size <= off {
                return None;
            }
            let avail = file_size - off;
            let use_len = usize::try_from(if req_len > 0 { req_len.min(avail) } else { avail }).ok()?;
            let (base, map_len, delta) = unix::mmap_file_slice(&file, off, use_len)?;
            let slice_align = (base as usize).wrapping_add(delta) & 3;
            Some((
                Self(BackingInner::Mapped {
                    base,
                    map_len,
                    delta,
                    len: use_len,
                }),
                slice_align,
            ))
        }

        #[cfg(windows)]
        {
            let mapping = win::mmap_file_slice(path, off, req_len)?;
            let slice_align = (mapping.base as usize).wrapping_add(mapping.delta) & 3;
            Some((Self(BackingInner::Mapped(mapping)), slice_align))
        }

        #[cfg(not(any(unix, windows)))]
        {
            use std::io::{Read, Seek, SeekFrom};
            let mut file = std::fs::File::open(path).ok()?;
            let file_size = file.metadata().ok()?.len();
            if file_size <= off {
                return None;
            }
            let avail = file_size - off;
            let use_len = usize::try_from(if req_len > 0 { req_len.min(avail) } else { avail }).ok()?;
            file.seek(SeekFrom::Start(off)).ok()?;
            let mut buf = vec![0u8; use_len];
            file.read_exact(&mut buf).ok()?;
            let slice_align = (off as usize) & 3;
            Some((Self(BackingInner::Owned(buf)), slice_align))
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        match &self.0 {
            BackingInner::Owned(v) => v.as_slice(),
            #[cfg(unix)]
            BackingInner::Mapped {
                base, delta, len, ..
            } => unsafe { std::slice::from_raw_parts(base.add(*delta), *len) },
            #[cfg(windows)]
            BackingInner::Mapped(m) => unsafe { std::slice::from_raw_parts(m.base.add(m.delta), m.len) },
        }
    }
}

impl Drop for Backing {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let BackingInner::Mapped { base, map_len, .. } = self.0 {
            if !base.is_null() && map_len > 0 {
                unsafe {
                    unix::munmap(base as *mut std::ffi::c_void, map_len);
                }
            }
        }
        #[cfg(windows)]
        if let BackingInner::Mapped(ref m) = self.0 {
            unsafe {
                if !m.base.is_null() {
                    win::UnmapViewOfFile(m.base as *const std::ffi::c_void);
                }
                if !m.map_handle.is_null() {
                    win::CloseHandle(m.map_handle);
                }
                if !m.file_handle.is_null() {
                    win::CloseHandle(m.file_handle);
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
pub struct LazyArena<T: Zeroable> {
    ptr: *mut T,
    count: usize,
    vec: Vec<T>,
    #[cfg(unix)]
    map_base: *mut u8,
    #[cfg(unix)]
    map_bytes: usize,
}

// SAFETY: LazyArena exclusively owns its backing buffer/mmap.
unsafe impl<T: Zeroable + Send> Send for LazyArena<T> {}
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
            if std::mem::align_of::<T>() <= unix::page_size() {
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

impl<T: Zeroable> Drop for LazyArena<T> {
    fn drop(&mut self) {
        self.release();
    }
}
