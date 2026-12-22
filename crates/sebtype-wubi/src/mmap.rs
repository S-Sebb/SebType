// SebType core: zero-dependency read-only file mapping for binary dictionaries. Apache-2.0, SebType.

use std::fs::File;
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
        let file = File::open(path).ok()?;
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

        #[cfg(unix)]
        {
            MmapRegion::map_unix(&file, offset, region_len).map(Mapping::Mmap)
        }

        #[cfg(windows)]
        {
            MmapRegion::map_windows(file, offset, region_len).map(Mapping::Mmap)
        }

        #[cfg(not(any(unix, windows)))]
        {
            use std::io::{Read, Seek, SeekFrom};
            let mut f = file;
            f.seek(SeekFrom::Start(offset as u64)).ok()?;
            let mut buf = vec![0u8; usize::try_from(region_len).ok()?];
            f.read_exact(&mut buf).ok()?;
            Some(Mapping::Owned(buf))
        }
    }
}

#[cfg(unix)]
pub(crate) struct MmapRegion {
    base: *mut u8,
    view_len: usize,
    delta: usize,
    data_len: usize,
}

#[cfg(unix)]
unsafe impl Send for MmapRegion {}
#[cfg(unix)]
unsafe impl Sync for MmapRegion {}

#[cfg(unix)]
impl MmapRegion {
    fn map_unix(file: &File, offset: i64, region_len: i64) -> Option<Self> {
        use std::ffi::{c_int, c_long, c_void};
        use std::os::unix::io::AsRawFd;

        const PROT_READ: c_int = 1;
        const MAP_PRIVATE: c_int = 2;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const SC_PAGESIZE: c_int = 30;
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        ))]
        const SC_PAGESIZE: c_int = 29;
        #[cfg(not(any(
            target_os = "linux",
            target_os = "android",
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        )))]
        const SC_PAGESIZE: c_int = 30;

        extern "C" {
            fn sysconf(name: c_int) -> c_long;
            #[cfg(any(target_pointer_width = "64", not(any(target_os = "linux", target_os = "android"))))]
            fn mmap(
                addr: *mut c_void,
                len: usize,
                prot: c_int,
                flags: c_int,
                fd: c_int,
                offset: i64,
            ) -> *mut c_void;
            #[cfg(all(target_pointer_width = "32", any(target_os = "linux", target_os = "android")))]
            fn mmap64(
                addr: *mut c_void,
                len: usize,
                prot: c_int,
                flags: c_int,
                fd: c_int,
                offset: i64,
            ) -> *mut c_void;
        }

        let page_sz = unsafe { sysconf(SC_PAGESIZE) };
        let page = if page_sz > 0 { page_sz as i64 } else { 4096 };
        let aligned_off = (offset / page) * page;
        let delta = usize::try_from(offset - aligned_off).ok()?;
        let data_len = usize::try_from(region_len).ok()?;
        let view_len = delta.checked_add(data_len)?;

        let ptr = unsafe {
            #[cfg(any(target_pointer_width = "64", not(any(target_os = "linux", target_os = "android"))))]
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
            #[cfg(all(target_pointer_width = "32", any(target_os = "linux", target_os = "android")))]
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
        unsafe {
            let _ = munmap(self.base as *mut c_void, self.view_len);
        }
    }
}

#[cfg(windows)]
pub(crate) struct MmapRegion {
    base: *mut u8,
    map_handle: *mut std::ffi::c_void,
    _file: File,
    delta: usize,
    data_len: usize,
}

#[cfg(windows)]
unsafe impl Send for MmapRegion {}
#[cfg(windows)]
unsafe impl Sync for MmapRegion {}

#[cfg(windows)]
impl MmapRegion {
    fn map_windows(file: File, offset: i64, region_len: i64) -> Option<Self> {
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
        let data_len = usize::try_from(region_len).ok()?;
        let view_len = delta.checked_add(data_len)?;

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
        unsafe {
            let _ = UnmapViewOfFile(self.base as *const c_void);
            let _ = CloseHandle(self.map_handle);
        }
    }
}
