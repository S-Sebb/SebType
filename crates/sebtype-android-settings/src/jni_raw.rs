//! Minimal zero-dependency raw JNI ABI definitions matching Android NDK `<jni.h>` for
//! `libsebtype_settings.so`.
//!
//! Only the exact JNI 1.6 vtable slots needed by `SettingsBridge` are exposed, and unit tests
//! verify every field offset against the JNI 1.6 specification.

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_void};

pub type Jboolean = u8;
pub type Jbyte = i8;
pub type Jchar = u16;
pub type Jshort = i16;
pub type Jint = i32;
pub type Jlong = i64;
pub type Jfloat = f32;
pub type Jdouble = f64;
pub type Jsize = Jint;

pub type Jobject = *mut c_void;
pub type Jclass = Jobject;
pub type Jstring = Jobject;
pub type JmethodId = *mut c_void;

pub const JNI_FALSE: Jboolean = 0;
pub const JNI_TRUE: Jboolean = 1;
pub const JNI_OK: Jint = 0;
pub const JNI_ERR: Jint = -1;
pub const JNI_VERSION_1_6: Jint = 0x0001_0006;

#[repr(C)]
#[derive(Clone, Copy)]
pub union JValue {
    pub z: Jboolean,
    pub i: Jint,
    pub j: Jlong,
    pub l: Jobject,
}

impl JValue {
    #[inline]
    pub const fn obj(v: Jobject) -> Self {
        Self { l: v }
    }
}

#[repr(C)]
pub struct JniInvokeInterface {
    pub reserved: [*const c_void; 3],
    pub destroy_java_vm: unsafe extern "C" fn(*mut JavaVm) -> Jint,
    pub attach_current_thread:
        unsafe extern "C" fn(*mut JavaVm, *mut *mut JniEnv, *mut c_void) -> Jint,
    pub detach_current_thread: unsafe extern "C" fn(*mut JavaVm) -> Jint,
    pub get_env: unsafe extern "C" fn(*mut JavaVm, *mut *mut c_void, Jint) -> Jint,
    pub attach_current_thread_as_daemon:
        unsafe extern "C" fn(*mut JavaVm, *mut *mut JniEnv, *mut c_void) -> Jint,
}

#[repr(C)]
pub struct JavaVm {
    pub functions: *const JniInvokeInterface,
}

#[repr(C)]
pub struct JniNativeInterface {
    pub _pad0: [*const c_void; 16],
    pub exception_describe: unsafe extern "C" fn(*mut JniEnv), // 16
    pub exception_clear: unsafe extern "C" fn(*mut JniEnv),    // 17
    pub _pad2: [*const c_void; 3],                             // 18..=20
    pub new_global_ref: unsafe extern "C" fn(*mut JniEnv, Jobject) -> Jobject, // 21
    pub delete_global_ref: unsafe extern "C" fn(*mut JniEnv, Jobject), // 22
    pub delete_local_ref: unsafe extern "C" fn(*mut JniEnv, Jobject), // 23
    pub _pad3: [*const c_void; 89],                            // 24..=112
    pub get_static_method_id:
        unsafe extern "C" fn(*mut JniEnv, Jclass, *const c_char, *const c_char) -> JmethodId, // 113
    pub _pad4: [*const c_void; 29],                            // 114..=142
    pub call_static_void_method_a:
        unsafe extern "C" fn(*mut JniEnv, Jclass, JmethodId, *const JValue), // 143
    pub _pad5: [*const c_void; 19],                            // 144..=162
    pub new_string: unsafe extern "C" fn(*mut JniEnv, *const Jchar, Jsize) -> Jstring, // 163
    pub get_string_length: unsafe extern "C" fn(*mut JniEnv, Jstring) -> Jsize, // 164
    pub get_string_chars: unsafe extern "C" fn(*mut JniEnv, Jstring, *mut Jboolean) -> *const Jchar, // 165
    pub release_string_chars: unsafe extern "C" fn(*mut JniEnv, Jstring, *const Jchar), // 166
    pub _pad6: [*const c_void; 61],                                                     // 167..=227
    pub exception_check: unsafe extern "C" fn(*mut JniEnv) -> Jboolean,                 // 228
    pub _pad7: [*const c_void; 4],                                                      // 229..=232
}

#[repr(C)]
pub struct JniEnv {
    pub functions: *const JniNativeInterface,
}

/// RAII guard for a JNI local reference that calls `DeleteLocalRef` on drop.
pub struct LocalRefGuard {
    env: *mut JniEnv,
    raw: Jobject,
}

impl LocalRefGuard {
    /// Wraps an owned JNI local reference, returning `None` if `env` or `raw` is null.
    ///
    /// # Safety
    /// `env` must be a valid `JNIEnv*` for the current thread, and if non-null, `raw` must be a
    /// valid local reference owned by the caller.
    #[inline]
    pub unsafe fn from_raw(env: *mut JniEnv, raw: Jobject) -> Option<Self> {
        if env.is_null() || raw.is_null() {
            None
        } else {
            Some(Self { env, raw })
        }
    }

    #[inline]
    pub fn as_raw(&self) -> Jobject {
        self.raw
    }
}

impl Drop for LocalRefGuard {
    fn drop(&mut self) {
        // SAFETY: `self.env` and `self.raw` were validated non-null on construction.
        // `DeleteLocalRef` is safe to invoke even while a Java exception is pending.
        unsafe {
            let fns = &*(*self.env).functions;
            (fns.delete_local_ref)(self.env, self.raw);
        }
    }
}

/// RAII guard for a pinned UTF-16 `GetStringChars` buffer that always calls `ReleaseStringChars`.
struct JStringCharsGuard {
    env: *mut JniEnv,
    string: Jstring,
    chars: *const Jchar,
    len: usize,
}

impl JStringCharsGuard {
    /// Acquires UTF-16 characters for a non-null `jstring` of length `len > 0`.
    ///
    /// # Safety
    /// `env` must be a valid `JNIEnv*`, `string` a valid non-null `jstring`, and `len` its
    /// `GetStringLength` result.
    unsafe fn acquire(env: *mut JniEnv, string: Jstring, len: usize) -> Option<Self> {
        // SAFETY: Caller guarantees valid `env` and non-null `string`.
        let chars = unsafe {
            let fns = &*(*env).functions;
            (fns.get_string_chars)(env, string, std::ptr::null_mut())
        };
        if chars.is_null() {
            // SAFETY: `env` is valid for the current thread.
            unsafe { clear_if_exception(env) };
            return None;
        }
        Some(Self {
            env,
            string,
            chars,
            len,
        })
    }

    #[inline]
    fn as_slice(&self) -> &[u16] {
        // SAFETY: `self.chars` points to `self.len` valid UTF-16 code units until `Drop`.
        unsafe { std::slice::from_raw_parts(self.chars, self.len) }
    }
}

impl Drop for JStringCharsGuard {
    fn drop(&mut self) {
        // SAFETY: `self.chars` was returned by `GetStringChars` for `(self.env, self.string)`.
        unsafe {
            let fns = &*(*self.env).functions;
            (fns.release_string_chars)(self.env, self.string, self.chars);
        }
    }
}

/// RAII guard for attaching a Rust thread to the JVM and detaching it on drop if (and only if)
/// this guard performed the attachment.
pub struct JniThreadGuard {
    vm: *mut JavaVm,
    env: *mut JniEnv,
    attached: bool,
}

impl JniThreadGuard {
    /// Returns a `JNIEnv*` guard for the current thread, attaching to `vm` if not already attached.
    ///
    /// # Safety
    /// `vm` must be a valid process-global `JavaVM*` cached from `JNI_OnLoad`.
    pub unsafe fn attach(vm: *mut JavaVm) -> Option<Self> {
        if vm.is_null() {
            return None;
        }
        // SAFETY: `vm` is a valid `JavaVM*` with a valid `JniInvokeInterface` vtable.
        unsafe {
            let invoke = &*(*vm).functions;
            let mut env_void: *mut c_void = std::ptr::null_mut();
            let rc = (invoke.get_env)(vm, &mut env_void, JNI_VERSION_1_6);
            if rc == JNI_OK && !env_void.is_null() {
                return Some(Self {
                    vm,
                    env: env_void.cast(),
                    attached: false,
                });
            }
            let mut attached_env: *mut JniEnv = std::ptr::null_mut();
            if (invoke.attach_current_thread)(vm, &mut attached_env, std::ptr::null_mut()) != JNI_OK
                || attached_env.is_null()
            {
                return None;
            }
            Some(Self {
                vm,
                env: attached_env,
                attached: true,
            })
        }
    }

    #[inline]
    pub fn env(&self) -> *mut JniEnv {
        self.env
    }
}

impl Drop for JniThreadGuard {
    fn drop(&mut self) {
        if self.attached {
            // SAFETY: `self.vm` is a valid `JavaVM*` and this guard attached the current thread.
            unsafe {
                let invoke = &*(*self.vm).functions;
                let _ = (invoke.detach_current_thread)(self.vm);
            }
        }
    }
}

/// Reads a Java `String` into a Rust `String` using UTF-16 `GetStringChars` (safe for all
/// astral Unicode / emoji / CJK surrogate pairs).
///
/// # Safety
/// `env` must be a valid JNI environment pointer for the current thread and `s` must be null or
/// a valid local/global `jstring` reference.
pub unsafe fn read_jstring(env: *mut JniEnv, s: Jstring) -> Option<String> {
    if env.is_null() || s.is_null() {
        return None;
    }
    // SAFETY: `env` and non-null `s` are valid per caller contract; `JStringCharsGuard` guarantees
    // `ReleaseStringChars` runs before returning.
    unsafe {
        let fns = &*(*env).functions;
        let len = (fns.get_string_length)(env, s);
        if len <= 0 {
            return Some(String::new());
        }
        let guard = JStringCharsGuard::acquire(env, s, len as usize)?;
        Some(String::from_utf16_lossy(guard.as_slice()))
    }
}

/// Creates a new Java `String` wrapped in a [`LocalRefGuard`] from a Rust `&str` via UTF-16 `NewString`.
///
/// # Safety
/// `env` must be a valid JNI environment pointer for the current thread.
pub unsafe fn new_jstring_ref(env: *mut JniEnv, text: &str) -> Option<LocalRefGuard> {
    if env.is_null() {
        return None;
    }
    let utf16: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: `env` is valid and `utf16` provides a valid pointer and length for `NewString`.
    unsafe {
        let fns = &*(*env).functions;
        let js = (fns.new_string)(env, utf16.as_ptr(), utf16.len() as Jsize);
        clear_if_exception(env);
        LocalRefGuard::from_raw(env, js)
    }
}

/// Clears any pending Java exception on `env`, describing it to logcat when present.
///
/// # Safety
/// `env` must be a valid JNI environment pointer for the current thread.
pub unsafe fn clear_if_exception(env: *mut JniEnv) -> bool {
    if env.is_null() {
        return false;
    }
    // SAFETY: `env` is a valid `JNIEnv*` for the current thread.
    unsafe {
        let fns = &*(*env).functions;
        if (fns.exception_check)(env) != 0 {
            (fns.exception_describe)(env);
            (fns.exception_clear)(env);
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn jni_vtable_offsets_match_spec() {
        let p = size_of::<*const c_void>();
        assert_eq!(size_of::<JniNativeInterface>(), 233 * p);
        assert_eq!(offset_of!(JniNativeInterface, exception_describe), 16 * p);
        assert_eq!(offset_of!(JniNativeInterface, exception_clear), 17 * p);
        assert_eq!(offset_of!(JniNativeInterface, new_global_ref), 21 * p);
        assert_eq!(offset_of!(JniNativeInterface, delete_global_ref), 22 * p);
        assert_eq!(offset_of!(JniNativeInterface, delete_local_ref), 23 * p);
        assert_eq!(
            offset_of!(JniNativeInterface, get_static_method_id),
            113 * p
        );
        assert_eq!(
            offset_of!(JniNativeInterface, call_static_void_method_a),
            143 * p
        );
        assert_eq!(offset_of!(JniNativeInterface, new_string), 163 * p);
        assert_eq!(offset_of!(JniNativeInterface, get_string_length), 164 * p);
        assert_eq!(offset_of!(JniNativeInterface, get_string_chars), 165 * p);
        assert_eq!(
            offset_of!(JniNativeInterface, release_string_chars),
            166 * p
        );
        assert_eq!(offset_of!(JniNativeInterface, exception_check), 228 * p);
        assert_eq!(size_of::<JniInvokeInterface>(), 8 * p);
        assert_eq!(offset_of!(JniInvokeInterface, attach_current_thread), 4 * p);
        assert_eq!(offset_of!(JniInvokeInterface, detach_current_thread), 5 * p);
        assert_eq!(offset_of!(JniInvokeInterface, get_env), 6 * p);
    }
}
