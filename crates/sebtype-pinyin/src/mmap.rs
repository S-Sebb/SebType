// SebType core: zero-dependency read-only file mapping for binary dictionaries (zh.dict). Apache-2.0, SebType.

use std::fs::{File, OpenOptions};
use std::path::Path;

pub(crate) enum Mapping {
    Owned(Vec<u8>),
    #[cfg(any(unix, windows))]
    Mmap(MmapRegion),
}

impl Mapping {
    pub(crate) fn as_slice(&self) -> &[u8] {
        match self {
            Mapping::Owned(v) => v.as_slice(),
            #[cfg(any(unix, windows))]
            Mapping::Mmap(m) => m.as_slice(),
        }
    }

    pub(crate) fn open_file(path: &Path, offset: i64, length: i64) -> Option<Self> {
        if offset < 0 || length < 0 {
            return None;
        }

        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 0x0000_0001;
            // Match C++ CreateFileW(..., FILE_SHARE_READ, ...): block concurrent writers from mutating
            // the mapped dictionary bytes out from under our read-only slice.
            opts.share_mode(FILE_SHARE_READ);
        }
        let file = opts.open(path).ok()?;
        let total_file = i64::try_from(file.metadata().ok()?.len()).ok()?;
        if total_file <= 0 {
            return None;
        }
        let region_len = if length > 0 {
            length
        } else {
            total_file.checked_sub(offset)?
        };
        if offset > total_file || region_len <= 0 || region_len > total_file - offset {
            return None;
        }
        let data_len = usize::try_from(region_len).ok()?;
        if data_len > isize::MAX as usize {
            return None;
        }

        #[cfg(unix)]
        {
            let region = MmapRegion::map_unix(&file, offset, data_len)?;
            // 4-byte-aligned APK/container offsets stay zero-copy; unaligned sub-file offsets fall back
            // to an aligned owned buffer matching C++ pinyin_dict.cpp.
            if (region.as_slice().as_ptr() as usize) % 4 != 0 {
                return Some(Mapping::Owned(region.as_slice().to_vec()));
            }
            Some(Mapping::Mmap(region))
        }

        #[cfg(windows)]
        {
            let region = MmapRegion::map_windows(file, offset, data_len)?;
            if (region.as_slice().as_ptr() as usize) % 4 != 0 {
                return Some(Mapping::Owned(region.as_slice().to_vec()));
            }
            Some(Mapping::Mmap(region))
        }

        #[cfg(not(any(unix, windows)))]
        {
            use std::io::{Read, Seek, SeekFrom};
            let mut f = file;
            f.seek(SeekFrom::Start(offset as u64)).ok()?;
            let mut buf = vec![0u8; data_len];
            f.read_exact(&mut buf).ok()?;
            Some(Mapping::Owned(buf))
        }
    }
}

/// Read-only memory-mapped slice of a dictionary file.
///
/// Safety invariant (matching C++ `pinyin_dict.cpp`): the underlying dictionary file (`zh.dict` or
/// read-only APK/container asset) is immutable and never truncated or written while mapped.
#[cfg(unix)]
pub(crate) struct MmapRegion {
    base: *mut u8,
    view_len: usize,
    delta: usize,
    data_len: usize,
}

// SAFETY: `MmapRegion` owns a `PROT_READ` private mapping and only ever exposes shared `&[u8]`
// references; it contains no interior mutability and unmaps only on `&mut self` in `Drop`.
#[cfg(unix)]
unsafe impl Send for MmapRegion {}
#[cfg(unix)]
unsafe impl Sync for MmapRegion {}

#[cfg(unix)]
impl MmapRegion {
    fn map_unix(file: &File, offset: i64, data_len: usize) -> Option<Self> {
        use std::ffi::{c_int, c_void};
        use std::os::unix::io::AsRawFd;

        const PROT_READ: c_int = 1;
        const MAP_PRIVATE: c_int = 2;

        extern "C" {
            // Portable across Linux glibc/musl, Android Bionic, macOS, and BSDs without hardcoding
            // platform-divergent `_SC_PAGESIZE` numbers (e.g. glibc 30 vs Android Bionic 0x27).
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
        }

        let page_sz = unsafe { getpagesize() };
        let page = if page_sz > 0 { page_sz as i64 } else { 4096 };
        let aligned_off = (offset / page) * page;
        let delta = usize::try_from(offset - aligned_off).ok()?;
        let view_len = delta.checked_add(data_len)?;
        if view_len > isize::MAX as usize {
            return None;
        }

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
        if ptr == usize::MAX as *mut c_void || ptr.is_null() {
            return None;
        }
        Some(Self {
            base: ptr as *mut u8,
            view_len,
            delta,
            data_len,
        })
    }

    fn as_slice(&self) -> &[u8] {
        // SAFETY: `base` points to `view_len >= delta + data_len` readable bytes with `view_len <= isize::MAX`,
        // valid for the lifetime of `self` until `Drop` calls `munmap`.
        unsafe { std::slice::from_raw_parts(self.base.add(self.delta), self.data_len) }
    }
}

#[cfg(unix)]
impl Drop for MmapRegion {
    fn drop(&mut self) {
        use std::ffi::{c_int, c_void};
        extern "C" {
            fn munmap(addr: *mut c_void, len: usize) -> c_int;
        }
        // SAFETY: `self.base` and `self.view_len` came from a successful `mmap`/`mmap64` call and are unmapped once.
        unsafe {
            let _ = munmap(self.base as *mut c_void, self.view_len);
        }
    }
}

/// Read-only memory-mapped slice of a dictionary file on Windows.
///
/// The backing file is opened with `FILE_SHARE_READ` (blocking writers while mapped), and only
/// immutable `&[u8]` slices are exposed.
#[cfg(windows)]
pub(crate) struct MmapRegion {
    base: *mut u8,
    map_handle: *mut std::ffi::c_void,
    _file: File,
    delta: usize,
    data_len: usize,
}

// SAFETY: `MmapRegion` owns the read-only file handle, mapping handle, and view pointer exclusively,
// exposing only shared `&[u8]` references and unmapping/closing only in `Drop`.
#[cfg(windows)]
unsafe impl Send for MmapRegion {}
#[cfg(windows)]
unsafe impl Sync for MmapRegion {}

#[cfg(windows)]
impl MmapRegion {
    fn map_windows(file: File, offset: i64, data_len: usize) -> Option<Self> {
        use std::ffi::c_void;
        use std::os::windows::io::AsRawHandle;

        const PAGE_READONLY: u32 = 0x02;
        const FILE_MAP_READ: u32 = 0x0004;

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
            fn CloseHandle(h_object: *mut c_void) -> i32;
        }

        let mut si = std::mem::MaybeUninit::<SystemInfo>::zeroed();
        unsafe { GetSystemInfo(si.as_mut_ptr()) };
        let si = unsafe { si.assume_init() };
        let gran = if si.allocation_granularity > 0 {
            si.allocation_granularity as i64
        } else {
            65536
        };
        let aligned_off = (offset / gran) * gran;
        let delta = usize::try_from(offset - aligned_off).ok()?;
        let view_len = delta.checked_add(data_len)?;
        if view_len > isize::MAX as usize {
            return None;
        }

        let mh = unsafe {
            CreateFileMappingW(
                file.as_raw_handle() as *mut c_void,
                std::ptr::null_mut(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            )
        };
        if mh.is_null() {
            return None;
        }
        let off_u64 = aligned_off as u64;
        let base = unsafe {
            MapViewOfFile(
                mh,
                FILE_MAP_READ,
                (off_u64 >> 32) as u32,
                (off_u64 & 0xffff_ffff) as u32,
                view_len,
            )
        };
        if base.is_null() {
            unsafe {
                CloseHandle(mh);
            }
            return None;
        }
        Some(Self {
            base: base as *mut u8,
            map_handle: mh,
            _file: file,
            delta,
            data_len,
        })
    }

    fn as_slice(&self) -> &[u8] {
        // SAFETY: `base` points to `delta + data_len <= isize::MAX` readable bytes valid until `Drop`.
        unsafe { std::slice::from_raw_parts(self.base.add(self.delta), self.data_len) }
    }
}

#[cfg(windows)]
impl Drop for MmapRegion {
    fn drop(&mut self) {
        use std::ffi::c_void;
        extern "system" {
            fn UnmapViewOfFile(lp_base_address: *const c_void) -> i32;
            fn CloseHandle(h_object: *mut c_void) -> i32;
        }
        // SAFETY: `self.base` and `self.map_handle` are valid Win32 handles owned exclusively by `self`.
        unsafe {
            let _ = UnmapViewOfFile(self.base as *const c_void);
            let _ = CloseHandle(self.map_handle);
        }
    }
}
