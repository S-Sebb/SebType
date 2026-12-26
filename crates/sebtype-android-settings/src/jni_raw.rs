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
    unsafe {
        let fns = &*(*env).functions;
        let len = (fns.get_string_length)(env, s);
        if len <= 0 {
            return Some(String::new());
        }
        let chars = (fns.get_string_chars)(env, s, std::ptr::null_mut());
        if chars.is_null() {
            clear_if_exception(env);
            return None;
        }
        let slice = std::slice::from_raw_parts(chars, len as usize);
        let out = String::from_utf16_lossy(slice);
        (fns.release_string_chars)(env, s, chars);
        Some(out)
    }
}

/// Creates a new Java `String` from a Rust `&str` via UTF-16 `NewString`.
///
/// # Safety
/// `env` must be a valid JNI environment pointer for the current thread.
pub unsafe fn new_jstring(env: *mut JniEnv, text: &str) -> Jstring {
    if env.is_null() {
        return std::ptr::null_mut();
    }
    let utf16: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let fns = &*(*env).functions;
        let js = (fns.new_string)(env, utf16.as_ptr(), utf16.len() as Jsize);
        clear_if_exception(env);
        js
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
