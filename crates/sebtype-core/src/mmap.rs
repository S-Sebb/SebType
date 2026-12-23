//! Cross-platform, zero-dependency read-only memory-mapped file abstraction.
//!
//! - Unix: `mmap` / `mmap64` with `PROT_READ | MAP_PRIVATE`, dynamic page size via
//!   `getpagesize()`, and `madvise` access hints (`sequential`, `random`, `willneed`, `dontneed`).
//! - Windows: `OpenOptionsExt::share_mode(FILE_SHARE_READ)` + `CreateFileMappingW` /
//!   `MapViewOfFile` respecting `dwAllocationGranularity`, blocking concurrent writers while mapped.
//! - Empty files and zero-length ranges return an empty owned view without invoking OS map calls.
//!
//! Apache-2.0, SebType.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::ops::Deref;
use std::path::Path;

/// Returns the operating system's memory page size in bytes (at least 4096, power of two).
pub fn page_size() -> usize {
    #[cfg(unix)]
    {
        unix::page_size()
    }
    #[cfg(not(unix))]
    {
        4096
    }
}

fn open_readonly_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        // Block concurrent writers from mutating or truncating mapped dictionary/model bytes
        // out from under our read-only slice.
        opts.share_mode(FILE_SHARE_READ);
    }
    opts.open(path)
}

#[cfg(unix)]
mod unix {
    use std::ffi::{c_int, c_void};
    use std::fs::File;
    use std::io;
    use std::os::unix::io::AsRawFd;
    use std::sync::OnceLock;

    const PROT_READ: c_int = 1;
    const MAP_PRIVATE: c_int = 2;
    const MAP_FAILED: *mut c_void = !0usize as *mut c_void;

    pub const MADV_RANDOM: c_int = 1;
    pub const MADV_SEQUENTIAL: c_int = 2;
    pub const MADV_WILLNEED: c_int = 3;
    pub const MADV_DONTNEED: c_int = 4;

    extern "C" {
        // Portable across Linux glibc/musl, Android Bionic, macOS, and BSDs without hardcoding
        // platform-divergent `_SC_PAGESIZE` numbers (e.g., glibc 30 vs Android Bionic 0x27).
        fn getpagesize() -> c_int;
        #[cfg(any(
            target_pointer_width = "64",
            not(any(target_os = "linux", target_os = "android"))
        ))]
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: c_int,
            flags: c_int,
            fd: c_int,
            offset: i64,
        ) -> *mut c_void;
        #[cfg(all(
            target_pointer_width = "32",
            any(target_os = "linux", target_os = "android")
        ))]
        fn mmap64(
            addr: *mut c_void,
            len: usize,
            prot: c_int,
            flags: c_int,
            fd: c_int,
            offset: i64,
        ) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> c_int;
        fn madvise(addr: *mut c_void, len: usize, advice: c_int) -> c_int;
    }

    pub fn page_size() -> usize {
        static PAGE: OnceLock<usize> = OnceLock::new();
        *PAGE.get_or_init(|| {
            // SAFETY: `getpagesize` takes no arguments and has no preconditions.
            let p = unsafe { getpagesize() };
            if p >= 4096 && (p as usize).is_power_of_two() {
                p as usize
            } else {
                4096
            }
        })
    }

    pub struct MmapRegion {
        base: *mut u8,
        view_len: usize,
        delta: usize,
        data_len: usize,
    }

    // SAFETY: `MmapRegion` owns a `PROT_READ | MAP_PRIVATE` mapping exclusively, exposes only
    // shared `&[u8]` references with no interior mutability, and unmaps only on `&mut self` in `Drop`.
    unsafe impl Send for MmapRegion {}
    // SAFETY: Sharing `&MmapRegion` across threads only grants shared `&[u8]` reads and
    // read-only kernel page advice (`madvise`).
    unsafe impl Sync for MmapRegion {}

    impl MmapRegion {
        pub fn map_file(file: &File, offset: u64, data_len: usize) -> io::Result<Self> {
            debug_assert!(data_len > 0);
            let offset_i64 = i64::try_from(offset)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "offset exceeds i64"))?;
            let page = page_size() as i64;
            let aligned_off = (offset_i64 / page) * page;
            let delta = usize::try_from(offset_i64 - aligned_off)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid page delta"))?;
            let view_len = delta.checked_add(data_len).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "mapping length overflow")
            })?;
            if view_len > isize::MAX as usize {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "mapping exceeds isize::MAX",
                ));
            }

            // SAFETY: `file.as_raw_fd()` is a valid open read-only descriptor, `aligned_off` is
            // page-aligned and non-negative, `view_len > 0`, and we check for `MAP_FAILED`/null.
            let ptr = unsafe {
                #[cfg(any(
                    target_pointer_width = "64",
                    not(any(target_os = "linux", target_os = "android"))
                ))]
                {
                    mmap(
                        std::ptr::null_mut(),
                        view_len,
                        PROT_READ,
                        MAP_PRIVATE,
                        file.as_raw_fd(),
                        aligned_off,
                    )
                }
                #[cfg(all(
                    target_pointer_width = "32",
                    any(target_os = "linux", target_os = "android")
                ))]
                {
                    mmap64(
                        std::ptr::null_mut(),
                        view_len,
                        PROT_READ,
                        MAP_PRIVATE,
                        file.as_raw_fd(),
                        aligned_off,
                    )
                }
            };
            if ptr == MAP_FAILED || ptr.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                base: ptr as *mut u8,
                view_len,
                delta,
                data_len,
            })
        }

        #[inline]
        pub fn as_slice(&self) -> &[u8] {
            // SAFETY: `self.base` is a valid non-null read-only mapping of `self.view_len` bytes
            // with `self.delta + self.data_len == self.view_len <= isize::MAX`, alive until `Drop`.
            // Caller invariant: the underlying read-only asset/dictionary file is immutable while mapped.
            unsafe { std::slice::from_raw_parts(self.base.add(self.delta), self.data_len) }
        }

        pub fn advise(&self, advice: c_int) {
            // SAFETY: `self.base` is page-aligned and `self.view_len` is the live mapping's byte
            // length from `mmap`. `madvise` on a `PROT_READ | MAP_PRIVATE` file mapping is advisory
            // (and even `MADV_DONTNEED` on a file-backed mapping only drops page cache, reloading
            // the same bytes from the file on subsequent reads).
            unsafe {
                let _ = madvise(self.base as *mut c_void, self.view_len, advice);
            }
        }
    }

    impl Drop for MmapRegion {
        fn drop(&mut self) {
            // SAFETY: `self.base` and `self.view_len` were returned by a successful `mmap`/`mmap64`
            // call, exclusively owned by `self`, and unmapped exactly once here.
            unsafe {
                let _ = munmap(self.base as *mut c_void, self.view_len);
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;

    const PAGE_READONLY: u32 = 0x02;
    const FILE_MAP_READ: u32 = 0x0004;

    #[allow(dead_code)]
    #[repr(C)]
    struct SystemInfo {
        oem_id: u32,
        page_size: u32,
        min_app_addr: *mut c_void,
        max_app_addr: *mut c_void,
        active_proc_mask: usize,
        num_processors: u32,
        processor_type: u32,
        allocation_granularity: u32,
        processor_level: u16,
        processor_revision: u16,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemInfo(lp_system_info: *mut SystemInfo);
        fn CreateFileMappingW(
            h_file: *mut c_void,
            lp_file_mapping_attributes: *mut c_void,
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
        fn UnmapViewOfFile(lp_base_address: *const c_void) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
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
                // SAFETY: `self.0` is a valid non-null Win32 handle owned by this guard.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    pub struct MmapRegion {
        base: *mut u8,
        map_handle: *mut c_void,
        // Kept alive until after `Drop` unmaps the view and closes `map_handle` so `FILE_SHARE_READ`
        // prevents concurrent writers from mutating the mapped bytes.
        _file: File,
        delta: usize,
        data_len: usize,
    }

    // SAFETY: `MmapRegion` exclusively owns the read-only file handle, file-mapping handle, and
    // mapped view, exposing only immutable `&[u8]` references and releasing handles in `Drop`.
    unsafe impl Send for MmapRegion {}
    // SAFETY: Sharing `&MmapRegion` across threads only exposes read-only `&[u8]` slices.
    unsafe impl Sync for MmapRegion {}

    impl MmapRegion {
        pub fn map_file(file: File, offset: u64, data_len: usize) -> io::Result<Self> {
            debug_assert!(data_len > 0);
            let mut si = std::mem::MaybeUninit::<SystemInfo>::zeroed();
            // SAFETY: `GetSystemInfo` writes a valid `SystemInfo` struct into the provided pointer.
            let si = unsafe {
                GetSystemInfo(si.as_mut_ptr());
                si.assume_init()
            };
            let gran = if si.allocation_granularity > 0 {
                si.allocation_granularity as u64
            } else {
                65536
            };
            let aligned_off = (offset / gran) * gran;
            let delta = usize::try_from(offset - aligned_off)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid view delta"))?;
            let view_len = delta.checked_add(data_len).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "mapping length overflow")
            })?;
            if view_len > isize::MAX as usize {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "mapping exceeds isize::MAX",
                ));
            }

            // SAFETY: `file.as_raw_handle()` is a valid open read-only file handle of non-zero size.
            let mh = unsafe {
                CreateFileMappingW(
                    file.as_raw_handle(),
                    std::ptr::null_mut(),
                    PAGE_READONLY,
                    0,
                    0,
                    std::ptr::null(),
                )
            };
            if mh.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mh = HandleGuard(mh);

            // SAFETY: `mh.0` is a valid read-only file-mapping handle, `aligned_off` is aligned to
            // `dwAllocationGranularity`, and `aligned_off + view_len` is within the file bounds.
            let base = unsafe {
                MapViewOfFile(
                    mh.0,
                    FILE_MAP_READ,
                    (aligned_off >> 32) as u32,
                    (aligned_off & 0xffff_ffff) as u32,
                    view_len,
                )
            };
            if base.is_null() {
                return Err(io::Error::last_os_error());
            }

            Ok(Self {
                base: base as *mut u8,
                map_handle: mh.into_raw(),
                _file: file,
                delta,
                data_len,
            })
        }

        #[inline]
        pub fn as_slice(&self) -> &[u8] {
            // SAFETY: `self.base` points to a valid read-only mapped view of `delta + data_len <= isize::MAX`
            // bytes, kept live for the lifetime of `self` until `Drop`.
            unsafe { std::slice::from_raw_parts(self.base.add(self.delta), self.data_len) }
        }
    }

    impl Drop for MmapRegion {
        fn drop(&mut self) {
            // SAFETY: `self.base` and `self.map_handle` were returned by `MapViewOfFile` and
            // `CreateFileMappingW` and are exclusively owned by `self`. Both are released here
            // before Rust drops `self._file`.
            unsafe {
                let _ = UnmapViewOfFile(self.base as *const c_void);
                let _ = CloseHandle(self.map_handle);
            }
        }
    }
}

enum Backing {
    Owned {
        buf: Vec<u8>,
        offset: usize,
        len: usize,
    },
    #[cfg(unix)]
    Mmap(unix::MmapRegion),
    #[cfg(windows)]
    Mmap(windows::MmapRegion),
}

/// Read-only memory-mapped file (or byte slice of a container file) backed by OS `mmap` /
/// `MapViewOfFile`, or an owned byte buffer.
///
/// Safety contract: callers must only map immutable files (such as compiled `.dict` dictionaries
/// and `.sblm` models, or read-only APK assets) that are never truncated or modified in place while
/// mapped.
pub struct MappedFile(Backing);

impl Default for MappedFile {
    fn default() -> Self {
        Self::empty()
    }
}

impl fmt::Debug for MappedFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MappedFile")
            .field("len", &self.len())
            .field("mmapped", &self.is_mmapped())
            .finish()
    }
}

impl MappedFile {
    /// Creates an empty read-only view.
    pub fn empty() -> Self {
        Self(Backing::Owned {
            buf: Vec::new(),
            offset: 0,
            len: 0,
        })
    }

    /// Wraps an owned byte vector without copying.
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        let len = bytes.len();
        Self(Backing::Owned {
            buf: bytes,
            offset: 0,
            len,
        })
    }

    /// Maps an entire file read-only. Empty files succeed and return an empty view.
    ///
    /// # Safety
    ///
    /// The underlying file must not be modified or truncated while the returned [`MappedFile`] is
    /// alive (on Unix, concurrent mutation causes data races on `&[u8]` and truncation can raise
    /// `SIGBUS`).
    pub unsafe fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        // SAFETY: Preconditions are forwarded directly to the caller.
        unsafe { Self::open_range(path, 0, None) }
    }

    /// Maps `[offset, offset + len)` read-only from `path` (or to EOF when `length` is `None`).
    ///
    /// Returns `Err(InvalidInput)` if `offset` or `offset + len` exceeds the file length.
    /// Zero-length resolved ranges succeed and return an empty owned view.
    ///
    /// # Safety
    ///
    /// The underlying file must not be modified or truncated while the returned [`MappedFile`] is
    /// alive.
    pub unsafe fn open_range(
        path: impl AsRef<Path>,
        offset: u64,
        length: Option<u64>,
    ) -> io::Result<Self> {
        let file = open_readonly_file(path.as_ref())?;
        let file_len = file.metadata()?.len();
        if offset > file_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "mapping offset exceeds file size",
            ));
        }
        let avail = file_len - offset;
        let region_len = match length {
            Some(req) => {
                if req > avail {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "mapping range exceeds file size",
                    ));
                }
                req
            }
            None => avail,
        };
        if region_len == 0 {
            return Ok(Self::empty());
        }
        let data_len = usize::try_from(region_len)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "mapping length overflow"))?;
        if data_len > isize::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "mapping length exceeds isize::MAX",
            ));
        }
        Self::map_open_file(file, offset, data_len)
    }

    /// Maps a non-empty strict sub-region `[offset, offset + length)` (or to EOF when `length == 0`)
    /// for dictionary loaders. Returns `None` on invalid bounds, empty files/regions, or I/O errors.
    ///
    /// # Safety
    ///
    /// The underlying file must not be modified or truncated while the returned [`MappedFile`] is
    /// alive.
    pub unsafe fn open_region(path: impl AsRef<Path>, offset: i64, length: i64) -> Option<Self> {
        let path = path.as_ref();
        if path.as_os_str().is_empty() || offset < 0 || length < 0 {
            return None;
        }
        let req = if length > 0 {
            Some(length as u64)
        } else {
            None
        };
        // SAFETY: Preconditions are forwarded directly to the caller.
        let mapped = unsafe { Self::open_range(path, offset as u64, req) }.ok()?;
        if mapped.is_empty() {
            return None;
        }
        Some(mapped)
    }

    /// Maps a non-empty sub-region `[offset, offset + min(length, avail))` (or to EOF when
    /// `length == 0`) for container/APK model loaders. Returns `None` on invalid bounds, empty
    /// regions, or I/O errors.
    ///
    /// # Safety
    ///
    /// The underlying file must not be modified or truncated while the returned [`MappedFile`] is
    /// alive.
    pub unsafe fn open_region_clamped(
        path: impl AsRef<Path>,
        offset: i64,
        length: i64,
    ) -> Option<Self> {
        let path = path.as_ref();
        if path.as_os_str().is_empty() || offset < 0 || length < 0 {
            return None;
        }
        let off = offset as u64;
        let req_len = length as u64;
        let file = open_readonly_file(path).ok()?;
        let file_len = file.metadata().ok()?.len();
        if file_len <= off {
            return None;
        }
        let avail = file_len - off;
        let use_len = if req_len > 0 {
            req_len.min(avail)
        } else {
            avail
        };
        let data_len = usize::try_from(use_len).ok()?;
        if data_len == 0 || data_len > isize::MAX as usize {
            return None;
        }
        Self::map_open_file(file, off, data_len).ok()
    }

    fn map_open_file(file: File, offset: u64, data_len: usize) -> io::Result<Self> {
        #[cfg(unix)]
        {
            unix::MmapRegion::map_file(&file, offset, data_len).map(|r| Self(Backing::Mmap(r)))
        }
        #[cfg(windows)]
        {
            windows::MmapRegion::map_file(file, offset, data_len).map(|r| Self(Backing::Mmap(r)))
        }
        #[cfg(not(any(unix, windows)))]
        {
            use std::io::{Read, Seek, SeekFrom};
            let mut f = file;
            f.seek(SeekFrom::Start(offset))?;
            let mut buf = vec![0u8; data_len];
            f.read_exact(&mut buf)?;
            Ok(Self(Backing::Owned {
                buf,
                offset: 0,
                len: data_len,
            }))
        }
    }

    /// Ensures the backing slice pointer is aligned to `align` bytes (power of two).
    ///
    /// Zero-copy when already aligned (normal files and aligned APK offsets). Otherwise copies into
    /// an overallocated owned buffer whose slice start is guaranteed `0 mod align`.
    ///
    /// # Panics
    ///
    /// Panics if `align > 1` is not a power of two or if `self.len() + align` overflows `usize`.
    pub fn into_aligned(self, align: usize) -> Self {
        let src = self.as_slice();
        if align <= 1 || (src.as_ptr() as usize).is_multiple_of(align) {
            return self;
        }
        assert!(align.is_power_of_two(), "alignment must be a power of two");
        let len = src.len();
        let alloc_len = len
            .checked_add(align)
            .expect("aligned buffer length overflow");
        let mut buf = vec![0u8; alloc_len];
        let rem = (buf.as_ptr() as usize) % align;
        let offset = if rem == 0 { 0 } else { align - rem };
        buf[offset..offset + len].copy_from_slice(src);
        debug_assert_eq!((buf[offset..offset + len].as_ptr() as usize) % align, 0);
        Self(Backing::Owned { buf, offset, len })
    }

    /// Returns the mapped bytes as a shared slice.
    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        match &self.0 {
            Backing::Owned { buf, offset, len } => &buf[*offset..*offset + *len],
            #[cfg(any(unix, windows))]
            Backing::Mmap(r) => r.as_slice(),
        }
    }

    /// Returns the length of the mapped region in bytes.
    #[inline]
    pub fn len(&self) -> usize {
        self.as_slice().len()
    }

    /// Returns `true` if the mapped region contains zero bytes.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.as_slice().is_empty()
    }

    /// Returns `true` when backed by an OS memory mapping rather than an owned heap buffer.
    #[inline]
    pub fn is_mmapped(&self) -> bool {
        match &self.0 {
            Backing::Owned { .. } => false,
            #[cfg(any(unix, windows))]
            Backing::Mmap(_) => true,
        }
    }

    #[cfg(unix)]
    fn advise(&self, advice: std::ffi::c_int) {
        if let Backing::Mmap(ref region) = self.0 {
            region.advise(advice);
        }
    }

    /// Advises the kernel that pages will be accessed sequentially (`MADV_SEQUENTIAL` on Unix).
    pub fn advise_sequential(&self) {
        #[cfg(unix)]
        self.advise(unix::MADV_SEQUENTIAL);
    }

    /// Advises the kernel that pages will be accessed randomly (`MADV_RANDOM` on Unix).
    pub fn advise_random(&self) {
        #[cfg(unix)]
        self.advise(unix::MADV_RANDOM);
    }

    /// Advises the kernel to prefetch pages ahead of use (`MADV_WILLNEED` on Unix).
    pub fn advise_willneed(&self) {
        #[cfg(unix)]
        self.advise(unix::MADV_WILLNEED);
    }

    /// Advises the kernel that clean file-backed pages may be reclaimed (`MADV_DONTNEED` on Unix).
    pub fn advise_dontneed(&self) {
        #[cfg(unix)]
        self.advise(unix::MADV_DONTNEED);
    }
}

impl Deref for MappedFile {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl AsRef<[u8]> for MappedFile {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}
