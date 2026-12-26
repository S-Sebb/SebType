//! Minimal zero-dependency raw JNI ABI definitions matching Android NDK `<jni.h>`.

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
pub type Jarray = Jobject;
pub type JobjectArray = Jarray;
pub type JbooleanArray = Jarray;
pub type JbyteArray = Jarray;
pub type JintArray = Jarray;
pub type JlongArray = Jarray;
pub type JfloatArray = Jarray;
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
    pub b: Jbyte,
    pub c: Jchar,
    pub s: Jshort,
    pub i: Jint,
    pub j: Jlong,
    pub f: Jfloat,
    pub d: Jdouble,
    pub l: Jobject,
}

impl JValue {
    #[inline]
    pub const fn bool(v: bool) -> Self {
        Self {
            z: if v { JNI_TRUE } else { JNI_FALSE },
        }
    }

    #[inline]
    pub const fn int(v: Jint) -> Self {
        Self { i: v }
    }

    #[inline]
    pub const fn long(v: Jlong) -> Self {
        Self { j: v }
    }

    #[inline]
    pub const fn obj(v: Jobject) -> Self {
        Self { l: v }
    }
}

#[repr(C)]
pub struct JniNativeMethod {
    pub name: *const c_char,
    pub signature: *const c_char,
    pub fn_ptr: *const c_void,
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

/// Exact C ABI layout of `struct JNINativeInterface` from `<jni.h>` (233 function pointer slots).
/// Unit tests verify every field's `offset_of!` against the JNI 1.6 specification.
#[repr(C)]
pub struct JniNativeInterface {
    pub _pad0: [*const c_void; 6], // 0..=5
    pub find_class: unsafe extern "C" fn(*mut JniEnv, *const c_char) -> Jclass, // 6
    pub _pad1: [*const c_void; 10], // 7..=16
    pub exception_clear: unsafe extern "C" fn(*mut JniEnv), // 17
    pub _pad2: [*const c_void; 3], // 18..=20
    pub new_global_ref: unsafe extern "C" fn(*mut JniEnv, Jobject) -> Jobject, // 21
    pub delete_global_ref: unsafe extern "C" fn(*mut JniEnv, Jobject), // 22
    pub delete_local_ref: unsafe extern "C" fn(*mut JniEnv, Jobject), // 23
    pub _pad4: [*const c_void; 6], // 24..=29
    pub new_object_a:
        unsafe extern "C" fn(*mut JniEnv, Jclass, JmethodId, *const JValue) -> Jobject, // 30
    pub _pad5: [*const c_void; 2], // 31..=32
    pub get_method_id:
        unsafe extern "C" fn(*mut JniEnv, Jclass, *const c_char, *const c_char) -> JmethodId, // 33
    pub _pad6a: [*const c_void; 2], // 34..=35
    pub call_object_method_a:
        unsafe extern "C" fn(*mut JniEnv, Jobject, JmethodId, *const JValue) -> Jobject, // 36
    pub _pad6b: [*const c_void; 76], // 37..=112
    pub get_static_method_id:
        unsafe extern "C" fn(*mut JniEnv, Jclass, *const c_char, *const c_char) -> JmethodId, // 113
    pub _pad7: [*const c_void; 29], // 114..=142
    pub call_static_void_method_a:
        unsafe extern "C" fn(*mut JniEnv, Jclass, JmethodId, *const JValue), // 143
    pub _pad8: [*const c_void; 19], // 144..=162
    pub new_string: unsafe extern "C" fn(*mut JniEnv, *const Jchar, Jsize) -> Jstring, // 163
    pub get_string_length: unsafe extern "C" fn(*mut JniEnv, Jstring) -> Jsize, // 164
    pub get_string_chars: unsafe extern "C" fn(*mut JniEnv, Jstring, *mut Jboolean) -> *const Jchar, // 165
    pub release_string_chars: unsafe extern "C" fn(*mut JniEnv, Jstring, *const Jchar), // 166
    pub _pad9: [*const c_void; 2],                                                      // 167..=168
    pub get_string_utf_chars:
        unsafe extern "C" fn(*mut JniEnv, Jstring, *mut Jboolean) -> *const c_char, // 169
    pub release_string_utf_chars: unsafe extern "C" fn(*mut JniEnv, Jstring, *const c_char), // 170
    pub get_array_length: unsafe extern "C" fn(*mut JniEnv, Jarray) -> Jsize,           // 171
    pub new_object_array: unsafe extern "C" fn(*mut JniEnv, Jsize, Jclass, Jobject) -> JobjectArray, // 172
    pub get_object_array_element: unsafe extern "C" fn(*mut JniEnv, JobjectArray, Jsize) -> Jobject, // 173
    pub set_object_array_element: unsafe extern "C" fn(*mut JniEnv, JobjectArray, Jsize, Jobject), // 174
    pub new_boolean_array: unsafe extern "C" fn(*mut JniEnv, Jsize) -> JbooleanArray, // 175
    pub new_byte_array: unsafe extern "C" fn(*mut JniEnv, Jsize) -> JbyteArray,       // 176
    pub _pad10a: [*const c_void; 2],                                                  // 177..=178
    pub new_int_array: unsafe extern "C" fn(*mut JniEnv, Jsize) -> JintArray,         // 179
    pub new_long_array: unsafe extern "C" fn(*mut JniEnv, Jsize) -> JlongArray,       // 180
    pub new_float_array: unsafe extern "C" fn(*mut JniEnv, Jsize) -> JfloatArray,     // 181
    pub _pad10b: [*const c_void; 17],                                                 // 182..=198
    pub get_boolean_array_region:
        unsafe extern "C" fn(*mut JniEnv, JbooleanArray, Jsize, Jsize, *mut Jboolean), // 199
    pub get_byte_array_region:
        unsafe extern "C" fn(*mut JniEnv, JbyteArray, Jsize, Jsize, *mut Jbyte), // 200
    pub _pad10c: [*const c_void; 2],                                                  // 201..=202
    pub get_int_array_region: unsafe extern "C" fn(*mut JniEnv, JintArray, Jsize, Jsize, *mut Jint), // 203
    pub _pad11a: [*const c_void; 1], // 204
    pub get_float_array_region:
        unsafe extern "C" fn(*mut JniEnv, JfloatArray, Jsize, Jsize, *mut Jfloat), // 205
    pub _pad11b: [*const c_void; 1], // 206
    pub set_boolean_array_region:
        unsafe extern "C" fn(*mut JniEnv, JbooleanArray, Jsize, Jsize, *const Jboolean), // 207
    pub set_byte_array_region:
        unsafe extern "C" fn(*mut JniEnv, JbyteArray, Jsize, Jsize, *const Jbyte), // 208
    pub _pad12a: [*const c_void; 2], // 209..=210
    pub set_int_array_region:
        unsafe extern "C" fn(*mut JniEnv, JintArray, Jsize, Jsize, *const Jint), // 211
    pub set_long_array_region:
        unsafe extern "C" fn(*mut JniEnv, JlongArray, Jsize, Jsize, *const Jlong), // 212
    pub set_float_array_region:
        unsafe extern "C" fn(*mut JniEnv, JfloatArray, Jsize, Jsize, *const Jfloat), // 213
    pub _pad12b: [*const c_void; 1], // 214
    pub register_natives:
        unsafe extern "C" fn(*mut JniEnv, Jclass, *const JniNativeMethod, Jint) -> Jint, // 215
    pub _pad13: [*const c_void; 12], // 216..=227
    pub exception_check: unsafe extern "C" fn(*mut JniEnv) -> Jboolean, // 228
    pub _pad14: [*const c_void; 4],  // 229..=232
}

#[repr(C)]
pub struct JniEnv {
    pub functions: *const JniNativeInterface,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn jni_vtable_offsets_match_spec() {
        let p = size_of::<*const c_void>();
        assert_eq!(size_of::<JniNativeInterface>(), 233 * p);
        assert_eq!(offset_of!(JniNativeInterface, find_class), 6 * p);
        assert_eq!(offset_of!(JniNativeInterface, exception_clear), 17 * p);
        assert_eq!(offset_of!(JniNativeInterface, new_global_ref), 21 * p);
        assert_eq!(offset_of!(JniNativeInterface, delete_global_ref), 22 * p);
        assert_eq!(offset_of!(JniNativeInterface, delete_local_ref), 23 * p);
        assert_eq!(offset_of!(JniNativeInterface, new_object_a), 30 * p);
        assert_eq!(offset_of!(JniNativeInterface, get_method_id), 33 * p);
        assert_eq!(offset_of!(JniNativeInterface, call_object_method_a), 36 * p);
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
        assert_eq!(
            offset_of!(JniNativeInterface, get_string_utf_chars),
            169 * p
        );
        assert_eq!(
            offset_of!(JniNativeInterface, release_string_utf_chars),
            170 * p
        );
        assert_eq!(offset_of!(JniNativeInterface, get_array_length), 171 * p);
        assert_eq!(offset_of!(JniNativeInterface, new_object_array), 172 * p);
        assert_eq!(
            offset_of!(JniNativeInterface, get_object_array_element),
            173 * p
        );
        assert_eq!(
            offset_of!(JniNativeInterface, set_object_array_element),
            174 * p
        );
        assert_eq!(offset_of!(JniNativeInterface, new_boolean_array), 175 * p);
        assert_eq!(offset_of!(JniNativeInterface, new_byte_array), 176 * p);
        assert_eq!(offset_of!(JniNativeInterface, new_int_array), 179 * p);
        assert_eq!(offset_of!(JniNativeInterface, new_long_array), 180 * p);
        assert_eq!(offset_of!(JniNativeInterface, new_float_array), 181 * p);
        assert_eq!(
            offset_of!(JniNativeInterface, get_boolean_array_region),
            199 * p
        );
        assert_eq!(
            offset_of!(JniNativeInterface, get_byte_array_region),
            200 * p
        );
        assert_eq!(
            offset_of!(JniNativeInterface, get_int_array_region),
            203 * p
        );
        assert_eq!(
            offset_of!(JniNativeInterface, get_float_array_region),
            205 * p
        );
        assert_eq!(
            offset_of!(JniNativeInterface, set_boolean_array_region),
            207 * p
        );
        assert_eq!(
            offset_of!(JniNativeInterface, set_byte_array_region),
            208 * p
        );
        assert_eq!(
            offset_of!(JniNativeInterface, set_int_array_region),
            211 * p
        );
        assert_eq!(
            offset_of!(JniNativeInterface, set_long_array_region),
            212 * p
        );
        assert_eq!(
            offset_of!(JniNativeInterface, set_float_array_region),
            213 * p
        );
        assert_eq!(offset_of!(JniNativeInterface, register_natives), 215 * p);
        assert_eq!(offset_of!(JniNativeInterface, exception_check), 228 * p);

        assert_eq!(size_of::<JniInvokeInterface>(), 8 * p);
        assert_eq!(offset_of!(JniInvokeInterface, attach_current_thread), 4 * p);
        assert_eq!(offset_of!(JniInvokeInterface, detach_current_thread), 5 * p);
        assert_eq!(offset_of!(JniInvokeInterface, get_env), 6 * p);
    }
}
