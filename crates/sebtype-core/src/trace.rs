// SebType core: Android ATrace sections for Perfetto / android/perf/perf.sh (#320, #264, #870).
// Resolved dynamically via dlsym("libandroid.so") on Android; zero-cost no-op on other platforms.
// Apache-2.0, SebType.

use std::ffi::CStr;

#[cfg(target_os = "android")]
mod imp {
    use std::ffi::{c_char, c_int, c_void, CStr};
    use std::sync::OnceLock;

    const RTLD_LAZY: c_int = 0x00001;
    const RTLD_LOCAL: c_int = 0;

    #[cfg(target_pointer_width = "64")]
    const RTLD_DEFAULT: *mut c_void = std::ptr::null_mut();
    #[cfg(target_pointer_width = "32")]
    const RTLD_DEFAULT: *mut c_void = 0xffff_ffffusize as *mut c_void;

    extern "C" {
        fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    type BeginFn = unsafe extern "C" fn(*const c_char);
    type EndFn = unsafe extern "C" fn();

    struct AtraceFns {
        begin: BeginFn,
        end: EndFn,
    }

    unsafe fn resolve_pair(handle: *mut c_void) -> Option<AtraceFns> {
        // SAFETY: `handle` is `RTLD_DEFAULT` or a live `dlopen` handle, and both symbol names are
        // static NUL-terminated C strings. `ATrace_beginSection`/`ATrace_endSection` match the
        // Android NDK `android/trace.h` ABI.
        let b = dlsym(handle, c"ATrace_beginSection".as_ptr());
        let e = dlsym(handle, c"ATrace_endSection".as_ptr());
        if !b.is_null() && !e.is_null() {
            Some(AtraceFns {
                begin: std::mem::transmute::<*mut c_void, BeginFn>(b),
                end: std::mem::transmute::<*mut c_void, EndFn>(e),
            })
        } else {
            None
        }
    }

    fn fns() -> Option<&'static AtraceFns> {
        static FNS: OnceLock<Option<AtraceFns>> = OnceLock::new();
        FNS.get_or_init(|| {
            // SAFETY: `RTLD_DEFAULT` and `dlopen("libandroid.so", ...)` resolve NDK trace symbols
            // once for process lifetime; the handle is intentionally kept open.
            unsafe {
                if let Some(pair) = resolve_pair(RTLD_DEFAULT) {
                    return Some(pair);
                }
                let handle = dlopen(c"libandroid.so".as_ptr(), RTLD_LAZY | RTLD_LOCAL);
                if handle.is_null() {
                    return None;
                }
                resolve_pair(handle)
            }
        })
        .as_ref()
    }

    pub struct TraceSection {
        end: Option<EndFn>,
    }

    impl TraceSection {
        #[inline]
        pub fn new(name: &CStr) -> Self {
            if let Some(f) = fns() {
                // SAFETY: `name` is a valid NUL-terminated C string and `f.begin` is resolved from
                // Android's `libandroid.so`.
                unsafe { (f.begin)(name.as_ptr()) };
                Self { end: Some(f.end) }
            } else {
                Self { end: None }
            }
        }
    }

    impl Drop for TraceSection {
        #[inline]
        fn drop(&mut self) {
            if let Some(end) = self.end {
                // SAFETY: Paired with `ATrace_beginSection` called in `TraceSection::new`.
                unsafe { end() };
            }
        }
    }
}

#[cfg(not(target_os = "android"))]
mod imp {
    use std::ffi::CStr;

    pub struct TraceSection;

    impl TraceSection {
        #[inline]
        pub fn new(_name: &CStr) -> Self {
            Self
        }
    }
}

/// RAII Perfetto/ATrace section guard (`ATrace_beginSection` / `ATrace_endSection` on Android).
pub use imp::TraceSection;

/// Starts a scoped trace section (ends automatically when the returned guard drops).
#[inline]
pub fn section(name: &CStr) -> TraceSection {
    TraceSection::new(name)
}
