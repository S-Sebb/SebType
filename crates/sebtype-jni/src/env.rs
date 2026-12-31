//! JVM handle caching, worker-thread JNI attachment, RAII JNI reference guards,
//! and Android platform helpers (`stderr` -> logcat, Bionic `mallopt` purging).

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;

use crate::jni_sys::{
    JavaVm, Jclass, JmethodId, JniEnv, Jobject, JNI_FALSE, JNI_OK, JNI_VERSION_1_6,
};

/// Process-global JNI class/method handles that depend ONLY on `java.lang.String`, `NativeCandidatePage` and
/// `NativeState`, safe to resolve during `JNI_OnLoad` without triggering `NativeCore` or
/// `NativeIme` class initialization (preventing `<clinit>` AB-BA deadlocks).
pub(crate) struct BaseVmHandles {
    pub(crate) vm: *mut JavaVm,
    pub(crate) string_class: Jclass,
    pub(crate) native_state_class: Jclass,
    pub(crate) native_state_init: JmethodId,
    pub(crate) page_class: Jclass,
    pub(crate) page_init: JmethodId,
}

// SAFETY: `JavaVM*`, JNI global refs, and `jmethodID`s are process-global and thread-safe in JNI.
unsafe impl Send for BaseVmHandles {}
// SAFETY: `JavaVM*`, JNI global refs, and `jmethodID`s are immutable after `JNI_OnLoad`.
unsafe impl Sync for BaseVmHandles {}

/// Process-global `NativeCore` callback handles resolved inside `NativeCore.initNativeCore`
/// on the thread that already owns `NativeCore.<clinit>`.
pub(crate) struct CoreCallbacks {
    pub(crate) native_core: Jclass,
    pub(crate) english_ready: JmethodId,
    pub(crate) chinese_ready: JmethodId,
    pub(crate) japanese_ready: JmethodId,
}

// SAFETY: JNI global refs and `jmethodID`s are process-global and thread-safe in JNI.
unsafe impl Send for CoreCallbacks {}
// SAFETY: Immutable once published via `OnceLock`.
unsafe impl Sync for CoreCallbacks {}

static BASE_VM: OnceLock<BaseVmHandles> = OnceLock::new();
static CORE_CB: OnceLock<CoreCallbacks> = OnceLock::new();

pub(crate) fn set_base_vm_handles(env: *mut JniEnv, handles: BaseVmHandles) {
    if let Err(extra) = BASE_VM.set(handles) {
        // SAFETY: `env` is valid and `extra` owns freshly created global refs not published.
        unsafe {
            let fns = &*(*env).functions;
            (fns.delete_global_ref)(env, extra.string_class);
            (fns.delete_global_ref)(env, extra.native_state_class);
            (fns.delete_global_ref)(env, extra.page_class);
        }
    }
}

#[inline]
pub(crate) fn try_base_vm_handles() -> Option<&'static BaseVmHandles> {
    BASE_VM.get()
}

pub(crate) fn set_core_callbacks(env: *mut JniEnv, callbacks: CoreCallbacks) {
    if let Err(extra) = CORE_CB.set(callbacks) {
        // SAFETY: `env` is valid and `extra.native_core` is an unpublished global ref.
        unsafe {
            let fns = &*(*env).functions;
            (fns.delete_global_ref)(env, extra.native_core);
        }
    }
}

#[inline]
pub(crate) fn core_callbacks_initialized() -> bool {
    CORE_CB.get().is_some()
}

/// RAII wrapper around a JNI local reference that calls `DeleteLocalRef` on drop
/// unless ownership is transferred back to the JVM via [`LocalRef::into_raw`].
pub(crate) struct LocalRef {
    env: *mut JniEnv,
    raw: Jobject,
}

impl LocalRef {
    /// Wraps an already-owned JNI local reference, or returns `None` if `raw` is null.
    ///
    /// # Safety
    /// `env` must be a valid `JNIEnv*` for the current thread, and if non-null, `raw` must be a
    /// valid local reference owned by the caller.
    #[inline]
    pub(crate) unsafe fn from_raw(env: *mut JniEnv, raw: Jobject) -> Option<Self> {
        if raw.is_null() {
            None
        } else {
            Some(Self { env, raw })
        }
    }

    #[inline]
    pub(crate) fn as_raw(&self) -> Jobject {
        self.raw
    }

    /// Consumes the guard and returns the underlying `Jobject` without deleting it.
    #[inline]
    pub(crate) fn into_raw(self) -> Jobject {
        let raw = self.raw;
        std::mem::forget(self);
        raw
    }
}

impl Drop for LocalRef {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: `self.env` and `self.raw` were validated on construction in `from_raw`.
            // `DeleteLocalRef` is safe to call even while a Java exception is pending.
            unsafe {
                let fns = &*(*self.env).functions;
                (fns.delete_local_ref)(self.env, self.raw);
            }
        }
    }
}

/// RAII wrapper around a JNI global reference used during `JNI_OnLoad` initialization so any
/// early failure releases already-created global references cleanly.
pub(crate) struct GlobalRef {
    env: *mut JniEnv,
    raw: Jobject,
}

impl GlobalRef {
    /// Wraps an already-owned JNI global reference, or returns `None` if `raw` is null.
    ///
    /// # Safety
    /// `env` must be a valid `JNIEnv*` for the current thread, and if non-null, `raw` must be a
    /// valid global reference owned by the caller.
    #[inline]
    pub(crate) unsafe fn from_raw(env: *mut JniEnv, raw: Jobject) -> Option<Self> {
        if raw.is_null() {
            None
        } else {
            Some(Self { env, raw })
        }
    }

    /// Consumes the guard and returns the underlying global `Jobject` without deleting it.
    #[inline]
    pub(crate) fn into_raw(self) -> Jobject {
        let raw = self.raw;
        std::mem::forget(self);
        raw
    }
}

impl Drop for GlobalRef {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: `self.env` and `self.raw` were validated on construction in `from_raw`.
            // `DeleteGlobalRef` is safe to call even while a Java exception is pending.
            unsafe {
                let fns = &*(*self.env).functions;
                (fns.delete_global_ref)(self.env, self.raw);
            }
        }
    }
}

struct AttachedEnv(Cell<*mut JniEnv>);

impl Drop for AttachedEnv {
    fn drop(&mut self) {
        let env = self.0.get();
        if !env.is_null() {
            if let Some(h) = BASE_VM.get() {
                // SAFETY: `h.vm` is a valid process-global `JavaVM*` cached by `JNI_OnLoad`,
                // and `ATTACHED` is only populated when this thread was attached by us.
                unsafe {
                    let fns = &*(*h.vm).functions;
                    let _ = (fns.detach_current_thread)(h.vm);
                }
            }
        }
    }
}

thread_local! {
    // Only populated when *this* helper attached the thread, so ART cleanly detaches it on thread exit.
    static ATTACHED: AttachedEnv = const { AttachedEnv(Cell::new(ptr::null_mut())) };
}

fn call_from_worker(method: fn(&CoreCallbacks) -> JmethodId) {
    let Some(base) = BASE_VM.get() else {
        return;
    };
    let Some(cb) = CORE_CB.get() else {
        return;
    };
    let env = ATTACHED.with(|slot| {
        let cached = slot.0.get();
        if !cached.is_null() {
            return cached;
        }
        // SAFETY: `base.vm` is a valid `JavaVM*` cached by `JNI_OnLoad`; `get_env` and
        // `attach_current_thread` operate on the current OS thread.
        unsafe {
            let vfns = &*(*base.vm).functions;
            let mut existing: *mut c_void = ptr::null_mut();
            if (vfns.get_env)(base.vm, &mut existing, JNI_VERSION_1_6) == JNI_OK
                && !existing.is_null()
            {
                // Already attached by caller/ART — do NOT register for detach.
                return existing as *mut JniEnv;
            }
            let mut attached: *mut JniEnv = ptr::null_mut();
            if (vfns.attach_current_thread)(base.vm, &mut attached, ptr::null_mut()) != JNI_OK
                || attached.is_null()
            {
                return ptr::null_mut();
            }
            slot.0.set(attached);
            attached
        }
    });
    if env.is_null() {
        return;
    }
    // SAFETY: `env` is attached for the current thread, `cb.native_core` is a live global class
    // ref, and `method(cb)` is a valid static `()V` method ID on `NativeCore`.
    unsafe {
        let fns = &*(*env).functions;
        (fns.call_static_void_method_a)(env, cb.native_core, method(cb), ptr::null());
        if (fns.exception_check)(env) != JNI_FALSE {
            (fns.exception_clear)(env);
        }
    }
}

pub(crate) fn on_english_ready() {
    call_from_worker(|h| h.english_ready);
}

pub(crate) fn on_chinese_ready() {
    call_from_worker(|h| h.chinese_ready);
}

pub(crate) fn on_japanese_ready() {
    call_from_worker(|h| h.japanese_ready);
}

// ---- Android platform helpers (stderr -> logcat, mallopt M_PURGE) ----

#[cfg(target_os = "android")]
pub(crate) mod platform {
    use std::ffi::{c_char, c_int, c_void, CString};
    use std::fs::File;
    use std::io::{BufRead, BufReader};
    use std::os::fd::FromRawFd;
    use std::sync::{Once, OnceLock};
    use std::thread;

    const ANDROID_LOG_ERROR: c_int = 6;
    const STDERR_FILENO: c_int = 2;
    const M_PURGE: c_int = -101;

    #[cfg(target_pointer_width = "64")]
    const RTLD_DEFAULT: *mut c_void = std::ptr::null_mut();
    #[cfg(target_pointer_width = "32")]
    const RTLD_DEFAULT: *mut c_void = 0xffff_ffffusize as *mut c_void;

    #[link(name = "log")]
    extern "C" {
        fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    extern "C" {
        fn pipe(fds: *mut c_int) -> c_int;
        fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
        fn close(fd: c_int) -> c_int;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    /// Redirects native `stderr` to Android logcat (`E/SebType`) once per process.
    pub(crate) fn stderr_to_log() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let mut fds = [0 as c_int; 2];
            // SAFETY: `fds` is a valid writable 2-element `c_int` array for POSIX `pipe(2)`.
            if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
                return;
            }
            // SAFETY: `fds[1]` is the open write end of the pipe created above; duplicating onto
            // `STDERR_FILENO` and closing the original write fd transfers stderr to the pipe.
            unsafe {
                dup2(fds[1], STDERR_FILENO);
                close(fds[1]);
            }
            let read_fd = fds[0];
            let _ = thread::Builder::new()
                .name("sebtype-stderr".to_owned())
                .spawn(move || {
                    // SAFETY: `read_fd` is exclusively owned by this thread and came from `pipe(2)`.
                    let file = unsafe { File::from_raw_fd(read_fd) };
                    let mut reader = BufReader::new(file);
                    let mut buf = Vec::with_capacity(256);
                    loop {
                        buf.clear();
                        match reader.read_until(b'\n', &mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                while matches!(buf.last(), Some(b'\n' | b'\r')) {
                                    buf.pop();
                                }
                                // Replace any interior NULs so CString never fails.
                                for b in &mut buf {
                                    if *b == 0 {
                                        *b = b' ';
                                    }
                                }
                                if let Ok(cstr) = CString::new(buf.as_slice()) {
                                    // SAFETY: Both `c"SebType"` and `cstr` are NUL-terminated C strings.
                                    unsafe {
                                        __android_log_write(
                                            ANDROID_LOG_ERROR,
                                            c"SebType".as_ptr(),
                                            cstr.as_ptr(),
                                        );
                                    }
                                }
                            }
                        }
                    }
                });
        });
    }

    /// Calls Bionic's `mallopt(M_PURGE, 0)` dynamically via `dlsym` for API 24+ compatibility.
    pub(crate) fn purge_allocator() {
        type MalloptFn = unsafe extern "C" fn(c_int, c_int) -> c_int;
        static FN: OnceLock<Option<MalloptFn>> = OnceLock::new();
        // SAFETY: `dlsym` resolves Bionic's standard `int mallopt(int, int)` symbol by name.
        let f = *FN.get_or_init(|| unsafe {
            let sym = dlsym(RTLD_DEFAULT, c"mallopt".as_ptr());
            if sym.is_null() {
                None
            } else {
                Some(std::mem::transmute::<*mut c_void, MalloptFn>(sym))
            }
        });
        if let Some(mallopt) = f {
            // SAFETY: `mallopt` was resolved from Bionic with signature `(c_int, c_int) -> c_int`.
            unsafe {
                let _ = mallopt(M_PURGE, 0);
            }
        }
    }
}

#[cfg(not(target_os = "android"))]
pub(crate) mod platform {
    pub(crate) fn stderr_to_log() {}
    pub(crate) fn purge_allocator() {}
}
