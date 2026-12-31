//! Unit tests for JNI marshaling, pending-exception bailouts, and local/global ref cleanup.

use std::cell::RefCell;
use std::ffi::{c_char, CStr};
use std::fs;
use std::path::PathBuf;
use std::ptr;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use sebtype_core::{Candidate, Core, Field, Key, Keys, Lang, PersonalWord, Settings};
use sebtype_pinyin::PinyinPaths;

use crate::chinese::Java_dev_sebb_sebtype_core_NativeCore_setWubiDict;
use crate::client::{
    register_native_client_with_class, Java_dev_sebb_sebtype_core_NativeClient_jaPosOf,
    Java_dev_sebb_sebtype_core_NativeClient_normalizeServer,
    Java_dev_sebb_sebtype_core_NativeClient_syncCheck,
    Java_dev_sebb_sebtype_core_NativeClient_updateNewerAndroid,
    Java_dev_sebb_sebtype_core_NativeClient_updateParseReleasesPage,
};
use crate::env::BaseVmHandles;
use crate::ime::{
    live_handle_counts, register_native_ime_with_class,
    Java_dev_sebb_sebtype_core_NativeIme_classifyField,
    Java_dev_sebb_sebtype_core_NativeIme_emojiIndexDestroy,
    Java_dev_sebb_sebtype_core_NativeIme_emojiParseByNameHandle,
    Java_dev_sebb_sebtype_core_NativeIme_engineTextCreate,
    Java_dev_sebb_sebtype_core_NativeIme_engineTextDestroy,
    Java_dev_sebb_sebtype_core_NativeIme_engineTextEnter,
    Java_dev_sebb_sebtype_core_NativeIme_engineTextShouldCapitalise,
    Java_dev_sebb_sebtype_core_NativeIme_keysCreate,
    Java_dev_sebb_sebtype_core_NativeIme_keysDestroy,
    Java_dev_sebb_sebtype_core_NativeIme_multiTapCreate,
    Java_dev_sebb_sebtype_core_NativeIme_multiTapDestroy,
    Java_dev_sebb_sebtype_core_NativeIme_parseLayout,
    Java_dev_sebb_sebtype_core_NativeIme_shouldCapitalise,
    Java_dev_sebb_sebtype_core_NativeIme_waitingCreate,
    Java_dev_sebb_sebtype_core_NativeIme_waitingDestroy,
};
use crate::jni_sys::{
    JValue, Jarray, Jboolean, JbooleanArray, Jbyte, JbyteArray, Jchar, Jclass, Jfloat, JfloatArray,
    Jint, JintArray, Jlong, JlongArray, JmethodId, JniEnv, JniNativeInterface, JniNativeMethod,
    Jobject, JobjectArray, Jsize, Jstring, JNI_FALSE, JNI_OK, JNI_TRUE,
};
use crate::lifecycle::{
    init_base_vm_handles, init_core_callbacks, Java_dev_sebb_sebtype_core_NativeCore_setContext,
};
use crate::marshal::{
    build_state_with_handles, decode_field, decode_keys, decode_lang, extract_english_options,
    to_jstring_array_with_class,
};
use crate::state::{
    lock_state, make_engine, BridgeState, EnginePaths, SharedChineseAssets, WubiDictConfig,
};

#[test]
fn enum_decoders_match_native_core_constants() {
    assert_eq!(decode_lang(0), Lang::English);
    assert_eq!(decode_lang(1), Lang::Chinese);
    assert_eq!(decode_lang(2), Lang::Japanese);
    assert_eq!(decode_lang(3), Lang::Wubi);
    assert_eq!(decode_lang(99), Lang::English);

    assert_eq!(decode_field(0), Field::Text);
    assert_eq!(decode_field(1), Field::Plain);
    assert_eq!(decode_field(2), Field::Number);
    assert_eq!(decode_field(3), Field::Phone);
    assert_eq!(decode_field(4), Field::Password);
    assert_eq!(decode_field(-1), Field::Text);

    assert_eq!(decode_keys(0), Keys::Kana);
    assert_eq!(decode_keys(1), Keys::Letters);
    assert_eq!(decode_keys(2), Keys::Symbols);
    assert_eq!(decode_keys(3), Keys::NineKey);
    assert_eq!(decode_keys(42), Keys::Kana);
}

#[test]
fn phone_settings_override_commit_on_switch_and_english_options() {
    let mut st = BridgeState::new();
    st.phone_options.autocorrect = false;
    st.phone_options.double_space_period = true;
    st.phone_options.english_words.push(PersonalWord {
        word: "SebType".to_owned(),
        frequency: 250,
        shortcut: "st".to_owned(),
    });
    let s = st.for_phone(Settings::parse("[Languages]\nOrder=en,zh\n"));
    assert!(!s.commit_on_switch);
    assert!(!s.autocorrect);
    assert!(s.double_space_period);
    assert_eq!(s.english_words.len(), 1);
    assert_eq!(s.english_words[0].word, "SebType");
    assert_eq!(s.languages, vec![Lang::English, Lang::Chinese]);
}

// ---- Strict -Xcheck:jni-style mock JNIEnv for pending-exception & ref-leak unit tests ----

#[derive(Clone)]
enum MockObj {
    Str(Vec<u16>),
    ObjArray(Vec<Option<usize>>),
    ByteArray(Vec<Jbyte>),
    IntArray(Vec<Jint>),
    LongArray(Vec<Jlong>),
    FloatArray(Vec<Jfloat>),
    BoolArray(Vec<Jboolean>),
    Class,
    StateObj,
}

#[derive(Default)]
struct MockJniState {
    objects: Vec<Option<MockObj>>,
    live_locals: usize,
    live_globals: usize,
    pending_exception: bool,
    fail_new_string_on_call: Option<usize>,
    new_string_calls: usize,
    fail_get_obj_elem_on_call: Option<usize>,
    get_obj_elem_calls: usize,
    fail_get_string_chars_on_call: Option<usize>,
    get_string_chars_calls: usize,
    get_string_length_calls: usize,
    fail_static_method_name: Option<&'static str>,
    new_object_calls: usize,
    candidate_args: Option<[usize; 3]>,
    mock_http_response: Option<Vec<u8>>,
    fail_call_object_method: bool,
}

impl MockJniState {
    fn assert_no_pending(&self, op: &str) {
        assert!(
            !self.pending_exception,
            "JNI violation: called {op} while Java exception is pending"
        );
    }

    fn alloc_local(&mut self, obj: MockObj) -> Jobject {
        self.objects.push(Some(obj));
        self.live_locals += 1;
        self.objects.len() as Jobject
    }

    fn idx(obj: Jobject) -> usize {
        (obj as usize).checked_sub(1).expect("invalid mock jobject")
    }
}

thread_local! {
    static MOCK: RefCell<MockJniState> = RefCell::new(MockJniState::default());
}

unsafe extern "C" fn mock_find_class(_env: *mut JniEnv, name: *const c_char) -> Jclass {
    // SAFETY: Test harness passes valid NUL-terminated static C strings.
    let name_str = unsafe { CStr::from_ptr(name) }.to_str().unwrap_or("");
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("FindClass");
        match name_str {
            "dev/sebb/sebtype/core/NativeCore"
            | "dev/sebb/sebtype/core/NativeIme"
            | "dev/sebb/sebtype/core/NativeClient"
            | "dev/sebb/sebtype/core/NativeHttpTransport"
            | "java/lang/String"
            | "dev/sebb/sebtype/core/NativeCandidatePage"
            | "dev/sebb/sebtype/core/NativeState" => st.alloc_local(MockObj::Class),
            _ => {
                st.pending_exception = true;
                ptr::null_mut()
            }
        }
    })
}

unsafe extern "C" fn mock_exception_clear(_env: *mut JniEnv) {
    MOCK.with(|m| m.borrow_mut().pending_exception = false);
}

unsafe extern "C" fn mock_new_global_ref(_env: *mut JniEnv, obj: Jobject) -> Jobject {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("NewGlobalRef");
        assert!(!obj.is_null());
        st.live_globals += 1;
        // Distinguish global handle from local handle by tagging high bit.
        ((obj as usize) | 0x4000_0000) as Jobject
    })
}

unsafe extern "C" fn mock_delete_global_ref(_env: *mut JniEnv, obj: Jobject) {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        assert!(!obj.is_null());
        st.live_globals = st
            .live_globals
            .checked_sub(1)
            .expect("double DeleteGlobalRef");
    })
}

unsafe extern "C" fn mock_delete_local_ref(_env: *mut JniEnv, obj: Jobject) {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        assert!(!obj.is_null());
        st.live_locals = st
            .live_locals
            .checked_sub(1)
            .expect("double DeleteLocalRef");
    })
}

unsafe extern "C" fn mock_new_object_a(
    _env: *mut JniEnv,
    _cls: Jclass,
    _mid: JmethodId,
    _args: *const JValue,
) -> Jobject {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("NewObjectA");
        st.new_object_calls += 1;
        let slots = match _mid as usize {
            0x102 => [11, 16, 17],
            0x103 => [0, 1, 2],
            _ => return st.alloc_local(MockObj::StateObj),
        };
        // SAFETY: these indices are object arguments in the two signatures below.
        st.candidate_args = Some(slots.map(|i| MockJniState::idx(unsafe { (*_args.add(i)).l })));
        st.alloc_local(MockObj::StateObj)
    })
}

unsafe extern "C" fn mock_get_method_id(
    _env: *mut JniEnv,
    _cls: Jclass,
    _name: *const c_char,
    _sig: *const c_char,
) -> JmethodId {
    MOCK.with(|m| {
        let st = m.borrow();
        st.assert_no_pending("GetMethodID");
        // SAFETY: JNI method signatures are NUL-terminated.
        match unsafe { CStr::from_ptr(_sig) }.to_bytes() {
            b"(ZLjava/lang/String;IIIZII[Ljava/lang/String;[ZI[Ljava/lang/String;II[Ljava/lang/String;Z[Ljava/lang/String;[Z)V" => 0x102 as JmethodId,
            b"([Ljava/lang/String;[Ljava/lang/String;[Z)V" => 0x103 as JmethodId,
            _ => 0x101 as JmethodId,
        }
    })
}

unsafe extern "C" fn mock_call_object_method_a(
    _env: *mut JniEnv,
    _obj: Jobject,
    _mid: JmethodId,
    _args: *const JValue,
) -> Jobject {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("CallObjectMethodA");
        if st.fail_call_object_method {
            st.pending_exception = true;
            return ptr::null_mut();
        }
        let bytes = st.mock_http_response.clone().unwrap_or_default();
        let signed: Vec<Jbyte> = bytes.into_iter().map(|b| b as Jbyte).collect();
        st.alloc_local(MockObj::ByteArray(signed))
    })
}

unsafe extern "C" fn mock_get_static_method_id(
    _env: *mut JniEnv,
    _cls: Jclass,
    name: *const c_char,
    _sig: *const c_char,
) -> JmethodId {
    // SAFETY: Test harness passes valid NUL-terminated static C strings.
    let name_str = unsafe { CStr::from_ptr(name) }.to_str().unwrap_or("");
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("GetStaticMethodID");
        if st.fail_static_method_name == Some(name_str) {
            st.pending_exception = true;
            return ptr::null_mut();
        }
        0x202 as JmethodId
    })
}

unsafe extern "C" fn mock_call_static_void_method_a(
    _env: *mut JniEnv,
    _cls: Jclass,
    _mid: JmethodId,
    _args: *const JValue,
) {
    MOCK.with(|m| m.borrow().assert_no_pending("CallStaticVoidMethodA"));
}

unsafe extern "C" fn mock_new_string(
    _env: *mut JniEnv,
    chars: *const Jchar,
    len: Jsize,
) -> Jstring {
    // SAFETY: Caller passes a valid UTF-16 buffer of `len` elements.
    let slice = if len > 0 {
        unsafe { std::slice::from_raw_parts(chars, len as usize) }
    } else {
        &[]
    };
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("NewString");
        st.new_string_calls += 1;
        if st.fail_new_string_on_call == Some(st.new_string_calls) {
            st.pending_exception = true;
            return ptr::null_mut();
        }
        st.alloc_local(MockObj::Str(slice.to_vec()))
    })
}

unsafe extern "C" fn mock_get_string_length(_env: *mut JniEnv, s: Jstring) -> Jsize {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("GetStringLength");
        st.get_string_length_calls += 1;
        let idx = MockJniState::idx(s);
        match st.objects[idx].as_ref().unwrap() {
            MockObj::Str(u) => u.len() as Jsize,
            _ => panic!("not a string"),
        }
    })
}

unsafe extern "C" fn mock_get_string_chars(
    _env: *mut JniEnv,
    s: Jstring,
    _is_copy: *mut Jboolean,
) -> *const Jchar {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("GetStringChars");
        st.get_string_chars_calls += 1;
        if st.fail_get_string_chars_on_call == Some(st.get_string_chars_calls) {
            st.pending_exception = true;
            return ptr::null();
        }
        let idx = MockJniState::idx(s);
        match st.objects[idx].as_ref().unwrap() {
            MockObj::Str(u) => Box::into_raw(u.clone().into_boxed_slice()) as *const Jchar,
            _ => panic!("not a string"),
        }
    })
}

unsafe extern "C" fn mock_release_string_chars(_env: *mut JniEnv, s: Jstring, chars: *const Jchar) {
    let len = MOCK.with(|m| {
        let st = m.borrow();
        let idx = MockJniState::idx(s);
        match st.objects[idx].as_ref().unwrap() {
            MockObj::Str(u) => u.len(),
            _ => panic!("not a string"),
        }
    });
    let slice = ptr::slice_from_raw_parts_mut(chars as *mut Jchar, len);
    // SAFETY: `chars` was allocated with `Box::into_raw` of exact length `len` in `mock_get_string_chars`.
    drop(unsafe { Box::from_raw(slice) });
}

unsafe extern "C" fn mock_get_string_utf_chars(
    _env: *mut JniEnv,
    _s: Jstring,
    _is_copy: *mut Jboolean,
) -> *const c_char {
    unimplemented!()
}

unsafe extern "C" fn mock_release_string_utf_chars(
    _env: *mut JniEnv,
    _s: Jstring,
    _chars: *const c_char,
) {
    unimplemented!()
}

unsafe extern "C" fn mock_get_array_length(_env: *mut JniEnv, arr: Jarray) -> Jsize {
    MOCK.with(|m| {
        let st = m.borrow();
        st.assert_no_pending("GetArrayLength");
        let idx = MockJniState::idx(arr);
        match st.objects[idx].as_ref().unwrap() {
            MockObj::ObjArray(v) => v.len() as Jsize,
            MockObj::ByteArray(v) => v.len() as Jsize,
            MockObj::IntArray(v) => v.len() as Jsize,
            MockObj::LongArray(v) => v.len() as Jsize,
            MockObj::FloatArray(v) => v.len() as Jsize,
            MockObj::BoolArray(v) => v.len() as Jsize,
            _ => panic!("not an array"),
        }
    })
}

unsafe extern "C" fn mock_new_object_array(
    _env: *mut JniEnv,
    len: Jsize,
    _cls: Jclass,
    _init: Jobject,
) -> JobjectArray {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("NewObjectArray");
        st.alloc_local(MockObj::ObjArray(vec![None; len.max(0) as usize]))
    })
}

unsafe extern "C" fn mock_get_object_array_element(
    _env: *mut JniEnv,
    arr: JobjectArray,
    index: Jsize,
) -> Jobject {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("GetObjectArrayElement");
        st.get_obj_elem_calls += 1;
        if st.fail_get_obj_elem_on_call == Some(st.get_obj_elem_calls) {
            st.pending_exception = true;
            return ptr::null_mut();
        }
        let idx = MockJniState::idx(arr);
        let elem = match st.objects[idx].as_ref().unwrap() {
            MockObj::ObjArray(v) => {
                if index < 0 || (index as usize) >= v.len() {
                    st.pending_exception = true;
                    return ptr::null_mut();
                }
                v[index as usize]
            }
            _ => panic!("not an object array"),
        };
        match elem {
            Some(target_idx) => {
                let cloned = st.objects[target_idx].clone().unwrap();
                st.alloc_local(cloned)
            }
            None => ptr::null_mut(),
        }
    })
}

unsafe extern "C" fn mock_set_object_array_element(
    _env: *mut JniEnv,
    arr: JobjectArray,
    index: Jsize,
    val: Jobject,
) {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("SetObjectArrayElement");
        let idx = MockJniState::idx(arr);
        let val_idx = if val.is_null() {
            None
        } else {
            Some(MockJniState::idx(val))
        };
        match st.objects[idx].as_mut().unwrap() {
            MockObj::ObjArray(v) => {
                if index < 0 || (index as usize) >= v.len() {
                    st.pending_exception = true;
                } else {
                    v[index as usize] = val_idx;
                }
            }
            _ => panic!("not an object array"),
        }
    })
}

unsafe extern "C" fn mock_new_boolean_array(_env: *mut JniEnv, len: Jsize) -> JbooleanArray {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("NewBooleanArray");
        st.alloc_local(MockObj::BoolArray(vec![JNI_FALSE; len.max(0) as usize]))
    })
}

unsafe extern "C" fn mock_new_byte_array(_env: *mut JniEnv, len: Jsize) -> JbyteArray {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("NewByteArray");
        st.alloc_local(MockObj::ByteArray(vec![0; len.max(0) as usize]))
    })
}

unsafe extern "C" fn mock_new_int_array(_env: *mut JniEnv, len: Jsize) -> JintArray {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("NewIntArray");
        st.alloc_local(MockObj::IntArray(vec![0; len.max(0) as usize]))
    })
}

unsafe extern "C" fn mock_new_long_array(_env: *mut JniEnv, len: Jsize) -> JlongArray {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("NewLongArray");
        st.alloc_local(MockObj::LongArray(vec![0; len.max(0) as usize]))
    })
}

unsafe extern "C" fn mock_new_float_array(_env: *mut JniEnv, len: Jsize) -> JfloatArray {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("NewFloatArray");
        st.alloc_local(MockObj::FloatArray(vec![0.0; len.max(0) as usize]))
    })
}

unsafe extern "C" fn mock_get_boolean_array_region(
    _env: *mut JniEnv,
    arr: JbooleanArray,
    start: Jsize,
    len: Jsize,
    buf: *mut Jboolean,
) {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("GetBooleanArrayRegion");
        let idx = MockJniState::idx(arr);
        match st.objects[idx].as_ref().unwrap() {
            MockObj::BoolArray(v) => {
                if start < 0 || len < 0 || ((start + len) as usize) > v.len() {
                    st.pending_exception = true;
                    return;
                }
                let src = &v[start as usize..(start + len) as usize];
                unsafe { ptr::copy_nonoverlapping(src.as_ptr(), buf, len as usize) };
            }
            _ => panic!("not a boolean array"),
        }
    })
}

unsafe extern "C" fn mock_get_byte_array_region(
    _env: *mut JniEnv,
    arr: JbyteArray,
    start: Jsize,
    len: Jsize,
    buf: *mut Jbyte,
) {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("GetByteArrayRegion");
        let idx = MockJniState::idx(arr);
        match st.objects[idx].as_ref().unwrap() {
            MockObj::ByteArray(v) => {
                if start < 0 || len < 0 || ((start + len) as usize) > v.len() {
                    st.pending_exception = true;
                    return;
                }
                let src = &v[start as usize..(start + len) as usize];
                unsafe { ptr::copy_nonoverlapping(src.as_ptr(), buf, len as usize) };
            }
            _ => panic!("not a byte array"),
        }
    })
}

unsafe extern "C" fn mock_get_float_array_region(
    _env: *mut JniEnv,
    arr: JfloatArray,
    start: Jsize,
    len: Jsize,
    buf: *mut Jfloat,
) {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("GetFloatArrayRegion");
        let idx = MockJniState::idx(arr);
        match st.objects[idx].as_ref().unwrap() {
            MockObj::FloatArray(v) => {
                if start < 0 || len < 0 || ((start + len) as usize) > v.len() {
                    st.pending_exception = true;
                    return;
                }
                let src = &v[start as usize..(start + len) as usize];
                unsafe { ptr::copy_nonoverlapping(src.as_ptr(), buf, len as usize) };
            }
            _ => panic!("not a float array"),
        }
    })
}

unsafe extern "C" fn mock_set_byte_array_region(
    _env: *mut JniEnv,
    arr: JbyteArray,
    start: Jsize,
    len: Jsize,
    buf: *const Jbyte,
) {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("SetByteArrayRegion");
        let idx = MockJniState::idx(arr);
        match st.objects[idx].as_mut().unwrap() {
            MockObj::ByteArray(v) => {
                if start < 0 || len < 0 || ((start + len) as usize) > v.len() {
                    st.pending_exception = true;
                    return;
                }
                let slice = unsafe { std::slice::from_raw_parts(buf, len as usize) };
                v[start as usize..(start + len) as usize].copy_from_slice(slice);
            }
            _ => panic!("not a byte array"),
        }
    })
}

unsafe extern "C" fn mock_set_int_array_region(
    _env: *mut JniEnv,
    arr: JintArray,
    start: Jsize,
    len: Jsize,
    buf: *const Jint,
) {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("SetIntArrayRegion");
        let idx = MockJniState::idx(arr);
        match st.objects[idx].as_mut().unwrap() {
            MockObj::IntArray(v) => {
                if start < 0 || len < 0 || ((start + len) as usize) > v.len() {
                    st.pending_exception = true;
                    return;
                }
                let slice = unsafe { std::slice::from_raw_parts(buf, len as usize) };
                v[start as usize..(start + len) as usize].copy_from_slice(slice);
            }
            _ => panic!("not an int array"),
        }
    })
}

unsafe extern "C" fn mock_set_long_array_region(
    _env: *mut JniEnv,
    arr: JlongArray,
    start: Jsize,
    len: Jsize,
    buf: *const Jlong,
) {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("SetLongArrayRegion");
        let idx = MockJniState::idx(arr);
        match st.objects[idx].as_mut().unwrap() {
            MockObj::LongArray(v) => {
                if start < 0 || len < 0 || ((start + len) as usize) > v.len() {
                    st.pending_exception = true;
                    return;
                }
                let slice = unsafe { std::slice::from_raw_parts(buf, len as usize) };
                v[start as usize..(start + len) as usize].copy_from_slice(slice);
            }
            _ => panic!("not a long array"),
        }
    })
}

unsafe extern "C" fn mock_set_float_array_region(
    _env: *mut JniEnv,
    arr: JfloatArray,
    start: Jsize,
    len: Jsize,
    buf: *const Jfloat,
) {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("SetFloatArrayRegion");
        let idx = MockJniState::idx(arr);
        match st.objects[idx].as_mut().unwrap() {
            MockObj::FloatArray(v) => {
                if start < 0 || len < 0 || ((start + len) as usize) > v.len() {
                    st.pending_exception = true;
                    return;
                }
                let slice = unsafe { std::slice::from_raw_parts(buf, len as usize) };
                v[start as usize..(start + len) as usize].copy_from_slice(slice);
            }
            _ => panic!("not a float array"),
        }
    })
}

unsafe extern "C" fn mock_get_int_array_region(
    _env: *mut JniEnv,
    arr: JintArray,
    start: Jsize,
    len: Jsize,
    buf: *mut Jint,
) {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("GetIntArrayRegion");
        let idx = MockJniState::idx(arr);
        match st.objects[idx].as_ref().unwrap() {
            MockObj::IntArray(v) => {
                if start < 0 || len < 0 || ((start + len) as usize) > v.len() {
                    st.pending_exception = true;
                    return;
                }
                let src = &v[start as usize..(start + len) as usize];
                // SAFETY: Caller provides a writable buffer of at least `len` `Jint`s.
                unsafe { ptr::copy_nonoverlapping(src.as_ptr(), buf, len as usize) };
            }
            _ => panic!("not an int array"),
        }
    })
}

unsafe extern "C" fn mock_set_boolean_array_region(
    _env: *mut JniEnv,
    arr: JbooleanArray,
    start: Jsize,
    len: Jsize,
    buf: *const Jboolean,
) {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.assert_no_pending("SetBooleanArrayRegion");
        let idx = MockJniState::idx(arr);
        match st.objects[idx].as_mut().unwrap() {
            MockObj::BoolArray(v) => {
                if start < 0 || len < 0 || ((start + len) as usize) > v.len() {
                    st.pending_exception = true;
                    return;
                }
                // SAFETY: Caller provides a readable buffer of at least `len` `Jboolean`s.
                let slice = unsafe { std::slice::from_raw_parts(buf, len as usize) };
                v[start as usize..(start + len) as usize].copy_from_slice(slice);
            }
            _ => panic!("not a boolean array"),
        }
    })
}

unsafe extern "C" fn mock_register_natives(
    _env: *mut JniEnv,
    _cls: Jclass,
    _methods: *const JniNativeMethod,
    _n: Jint,
) -> Jint {
    MOCK.with(|m| {
        m.borrow().assert_no_pending("RegisterNatives");
        JNI_OK
    })
}

unsafe extern "C" fn mock_exception_check(_env: *mut JniEnv) -> Jboolean {
    MOCK.with(|m| {
        if m.borrow().pending_exception {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

fn make_mock_vtable() -> JniNativeInterface {
    JniNativeInterface {
        _pad0: [ptr::null(); 6],
        find_class: mock_find_class,
        _pad1: [ptr::null(); 10],
        exception_clear: mock_exception_clear,
        _pad2: [ptr::null(); 3],
        new_global_ref: mock_new_global_ref,
        delete_global_ref: mock_delete_global_ref,
        delete_local_ref: mock_delete_local_ref,
        _pad4: [ptr::null(); 6],
        new_object_a: mock_new_object_a,
        _pad5: [ptr::null(); 2],
        get_method_id: mock_get_method_id,
        _pad6a: [ptr::null(); 2],
        call_object_method_a: mock_call_object_method_a,
        _pad6b: [ptr::null(); 76],
        get_static_method_id: mock_get_static_method_id,
        _pad7: [ptr::null(); 29],
        call_static_void_method_a: mock_call_static_void_method_a,
        _pad8: [ptr::null(); 19],
        new_string: mock_new_string,
        get_string_length: mock_get_string_length,
        get_string_chars: mock_get_string_chars,
        release_string_chars: mock_release_string_chars,
        _pad9: [ptr::null(); 2],
        get_string_utf_chars: mock_get_string_utf_chars,
        release_string_utf_chars: mock_release_string_utf_chars,
        get_array_length: mock_get_array_length,
        new_object_array: mock_new_object_array,
        get_object_array_element: mock_get_object_array_element,
        set_object_array_element: mock_set_object_array_element,
        new_boolean_array: mock_new_boolean_array,
        new_byte_array: mock_new_byte_array,
        _pad10a: [ptr::null(); 2],
        new_int_array: mock_new_int_array,
        new_long_array: mock_new_long_array,
        new_float_array: mock_new_float_array,
        _pad10b: [ptr::null(); 17],
        get_boolean_array_region: mock_get_boolean_array_region,
        get_byte_array_region: mock_get_byte_array_region,
        _pad10c: [ptr::null(); 2],
        get_int_array_region: mock_get_int_array_region,
        _pad11a: [ptr::null(); 1],
        get_float_array_region: mock_get_float_array_region,
        _pad11b: [ptr::null(); 1],
        set_boolean_array_region: mock_set_boolean_array_region,
        set_byte_array_region: mock_set_byte_array_region,
        _pad12a: [ptr::null(); 2],
        set_int_array_region: mock_set_int_array_region,
        set_long_array_region: mock_set_long_array_region,
        set_float_array_region: mock_set_float_array_region,
        _pad12b: [ptr::null(); 1],
        register_natives: mock_register_natives,
        _pad13: [ptr::null(); 12],
        exception_check: mock_exception_check,
        _pad14: [ptr::null(); 4],
    }
}

fn reset_mock() {
    MOCK.with(|m| *m.borrow_mut() = MockJniState::default());
}

fn alloc_str_array(items: &[Option<&str>]) -> JobjectArray {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        let mut indices = Vec::with_capacity(items.len());
        for item in items {
            match item {
                Some(s) => {
                    let u: Vec<u16> = s.encode_utf16().collect();
                    st.objects.push(Some(MockObj::Str(u)));
                    indices.push(Some(st.objects.len() - 1));
                }
                None => indices.push(None),
            }
        }
        st.objects.push(Some(MockObj::ObjArray(indices)));
        st.objects.len() as JobjectArray
    })
}

fn alloc_int_array(vals: &[Jint]) -> JintArray {
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.objects.push(Some(MockObj::IntArray(vals.to_vec())));
        st.objects.len() as JintArray
    })
}

#[test]
fn extract_english_options_clamps_mismatched_array_lengths_without_throwing() {
    reset_mock();
    let vtable = make_mock_vtable();
    let mut env = JniEnv { functions: &vtable };

    // 3 words, only 1 frequency, only 2 shortcuts (including a null element).
    let words = alloc_str_array(&[Some("SebType"), Some("hello"), Some("world")]);
    let freqs = alloc_int_array(&[250]);
    let shortcuts = alloc_str_array(&[Some("st"), None]);

    // SAFETY: Mock `JniEnv` and array handles were allocated in `MOCK` above.
    let parsed = unsafe { extract_english_options(&mut env, words, freqs, shortcuts) }
        .expect("mismatched lengths should clamp safely without throwing");
    assert_eq!(parsed.len(), 3);
    assert_eq!(
        parsed[0],
        PersonalWord {
            word: "SebType".to_owned(),
            frequency: 250,
            shortcut: "st".to_owned(),
        }
    );
    assert_eq!(
        parsed[1],
        PersonalWord {
            word: "hello".to_owned(),
            frequency: 0,
            shortcut: String::new(),
        }
    );
    assert_eq!(
        parsed[2],
        PersonalWord {
            word: "world".to_owned(),
            frequency: 0,
            shortcut: String::new(),
        }
    );
    MOCK.with(|m| {
        let st = m.borrow();
        assert!(!st.pending_exception);
        assert_eq!(st.live_locals, 0);
    });
}

#[test]
fn extract_english_options_bails_immediately_on_pending_exception() {
    reset_mock();
    let vtable = make_mock_vtable();
    let mut env = JniEnv { functions: &vtable };

    let words = alloc_str_array(&[Some("one"), Some("two"), Some("three")]);
    let freqs = alloc_int_array(&[100, 200, 300]);
    let shortcuts = alloc_str_array(&[Some("1"), Some("2"), Some("3")]);

    // Fail on the 3rd GetObjectArrayElement call (reading words[1]).
    MOCK.with(|m| m.borrow_mut().fail_get_obj_elem_on_call = Some(3));

    // SAFETY: Mock `JniEnv` and array handles were allocated in `MOCK` above.
    let res = unsafe { extract_english_options(&mut env, words, freqs, shortcuts) };
    assert!(res.is_none());
    MOCK.with(|m| {
        let st = m.borrow();
        assert!(
            st.pending_exception,
            "pending Java exception must be preserved"
        );
        assert_eq!(
            st.get_obj_elem_calls, 3,
            "must not make further JNI calls after exception"
        );
        assert_eq!(
            st.live_locals, 0,
            "all temporary local refs must be released"
        );
    });
}

#[test]
fn build_state_and_jstring_array_bail_on_oom_without_calling_further_jni() {
    reset_mock();
    let vtable = make_mock_vtable();
    let mut env = JniEnv { functions: &vtable };

    // 1. to_jstring_array_with_class bails on 2nd NewString failure and releases array ref.
    MOCK.with(|m| m.borrow_mut().fail_new_string_on_call = Some(2));
    // SAFETY: Mock `JniEnv` is backed by `make_mock_vtable()`.
    let arr = unsafe { to_jstring_array_with_class(&mut env, 3, ["a", "b", "c"], 0x10 as Jclass) };
    assert!(arr.is_null());
    MOCK.with(|m| {
        let st = m.borrow();
        assert!(st.pending_exception);
        assert_eq!(st.new_string_calls, 2);
        assert_eq!(st.live_locals, 0);
    });

    // 2. build_state_with_handles bails if commit NewString fails, never calling NewObjectA.
    reset_mock();
    MOCK.with(|m| m.borrow_mut().fail_new_string_on_call = Some(1));
    let mut core = Core::with_default_clock(Box::new(|_| None), Settings::default());
    let handles = BaseVmHandles {
        vm: ptr::null_mut(),
        string_class: 0x2 as Jclass,
        native_state_class: 0x3 as Jclass,
        native_state_init: 0x4 as JmethodId,
        page_class: 0x5 as Jclass,
        page_init: 0x6 as JmethodId,
    };
    // SAFETY: Mock `JniEnv` and synthetic `VmHandles` are used only by the mock vtable.
    let state_obj = unsafe { build_state_with_handles(&mut env, &mut core, true, &handles) };
    assert!(state_obj.is_null());
    MOCK.with(|m| {
        let st = m.borrow();
        assert!(st.pending_exception);
        assert_eq!(st.new_object_calls, 0);
        assert_eq!(st.live_locals, 0);
    });
}

#[test]
fn candidate_metadata_survives_state_cap_and_expansion() {
    struct Suggestions;
    impl sebtype_core::Engine for Suggestions {
        fn candidates(&mut self, max: i32) -> Vec<Candidate> {
            (0..max)
                .map(|i| Candidate {
                    text: format!("路{i}"),
                    comment: match i % 3 {
                        0 => "khlg",
                        1 => "~tf",
                        _ => "",
                    }
                    .into(),
                    learned: i % 5 == 0,
                    ..Default::default()
                })
                .collect()
        }
        fn key(&mut self, _: &Key) -> bool {
            false
        }
        fn take_commit(&mut self) -> String {
            String::new()
        }
        fn preedit(&mut self) -> sebtype_core::Preedit {
            Default::default()
        }
        fn composing(&mut self) -> bool {
            true
        }
        fn flush(&mut self) {}
        fn clear(&mut self) {}
        fn latin(&mut self) -> bool {
            false
        }
        fn set_latin(&mut self, _: bool) {}
        fn alternate(&mut self) -> bool {
            false
        }
        fn set_alternate(&mut self, _: bool) {}
    }
    reset_mock();
    let vtable = make_mock_vtable();
    let mut env = JniEnv { functions: &vtable };
    let h = unsafe { init_base_vm_handles(ptr::null_mut(), &mut env) }.unwrap();
    let mut core = Core::with_default_clock(
        Box::new(|_| Some(Box::new(Suggestions))),
        Settings::default(),
    );
    let all = core.candidates(128);
    for count in [32, 128] {
        let obj = unsafe {
            if count == 32 {
                build_state_with_handles(&mut env, &mut core, true, &h)
            } else {
                crate::marshal::build_candidate_page(&mut env, &all, &h)
            }
        };
        assert!(!obj.is_null());
        unsafe { mock_delete_local_ref(&mut env, obj) };
        MOCK.with(|m| {
            let mut st = m.borrow_mut();
            assert_eq!(st.live_locals, 0);
            let [labels, comments, learned] = st.candidate_args.take().unwrap();
            let strings = |idx: usize| {
                let Some(MockObj::ObjArray(values)) = &st.objects[idx] else {
                    panic!()
                };
                values
                    .iter()
                    .map(|v| {
                        let Some(MockObj::Str(s)) = &st.objects[v.unwrap()] else {
                            panic!()
                        };
                        String::from_utf16(s).unwrap()
                    })
                    .collect::<Vec<_>>()
            };
            let expected = &all[..count];
            assert_eq!(
                strings(labels),
                expected
                    .iter()
                    .map(|c| &c.text)
                    .cloned()
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                strings(comments),
                expected
                    .iter()
                    .map(|c| &c.comment)
                    .cloned()
                    .collect::<Vec<_>>()
            );
            let Some(MockObj::BoolArray(flags)) = &st.objects[learned] else {
                panic!()
            };
            assert_eq!(
                *flags,
                expected
                    .iter()
                    .map(|c| u8::from(c.learned))
                    .collect::<Vec<_>>()
            );
        });
    }
    // OOM partway through the comments must release both string arrays.
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.fail_new_string_on_call = Some(st.new_string_calls + all.len() + 2);
    });
    assert!(unsafe { crate::marshal::build_candidate_page(&mut env, &all, &h) }.is_null());
    MOCK.with(|m| assert_eq!(m.borrow().live_locals, 0));
}

#[test]
fn init_vm_handles_bails_and_frees_refs_on_missing_callback_method() {
    reset_mock();
    let vtable = make_mock_vtable();
    let mut env = JniEnv { functions: &vtable };

    // 1. Base VM handle initialization must NOT touch NativeCore or NativeIme (no <clinit> cycle),
    //    and succeeds with exactly 3 global refs (String + NativeState + NativeCandidatePage) and 0 leaked local refs.
    let base = unsafe { init_base_vm_handles(ptr::null_mut(), &mut env) };
    assert!(base.is_some());
    MOCK.with(|m| {
        let st = m.borrow();
        assert_eq!(st.live_locals, 0);
        assert_eq!(st.live_globals, 3);
    });

    // 2. Core callback initialization frees its global ref on missing callback method.
    reset_mock();
    let cls = MOCK.with(|m| m.borrow_mut().alloc_local(MockObj::Class));
    MOCK.with(|m| m.borrow_mut().fail_static_method_name = Some("englishReady"));
    let res = unsafe { init_core_callbacks(&mut env, cls, &[]) };
    assert!(res.is_none());
    MOCK.with(|m| {
        let st = m.borrow();
        assert!(st.pending_exception, "NoSuchMethodError must stay pending");
        assert_eq!(
            st.live_globals, 0,
            "global refs must be cleaned up on failure"
        );
    });
}

#[test]
fn set_context_bails_immediately_when_first_from_jstring_throws() {
    reset_mock();
    let vtable = make_mock_vtable();
    let mut env = JniEnv { functions: &vtable };

    let before = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::Str("before".encode_utf16().collect()))
    }) as Jstring;
    let after = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::Str("after".encode_utf16().collect()))
    }) as Jstring;

    // Throw OOM on the first GetStringChars call (`before`); `after` must never touch JNI.
    MOCK.with(|m| m.borrow_mut().fail_get_string_chars_on_call = Some(1));

    // SAFETY: Mock `JniEnv` and string handles were allocated in `MOCK` above.
    unsafe {
        Java_dev_sebb_sebtype_core_NativeCore_setContext(
            &mut env,
            ptr::null_mut(),
            before,
            after,
            JNI_FALSE,
        );
    }

    MOCK.with(|m| {
        let st = m.borrow();
        assert!(
            st.pending_exception,
            "pending Java exception must be preserved"
        );
        assert_eq!(
            st.get_string_length_calls, 1,
            "must not call GetStringLength on second string while exception is pending"
        );
        assert_eq!(st.get_string_chars_calls, 1);
    });
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("resolve repo root")
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("sebtype-jni-{tag}-{pid}-{nanos}"));
        fs::create_dir_all(&path).expect("create temp test dir");
        Self(path)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn shared_chinese_assets_cache_only_successful_loads_and_share_arcs() {
    let root = repo_root();
    let zh_dict = root.join("data/chinese/zh.dict");
    assert!(zh_dict.is_file(), "missing {}", zh_dict.display());
    let zh_dict_str = zh_dict.to_string_lossy().into_owned();

    let shared = SharedChineseAssets::new();
    // Failed load must NOT be cached permanently.
    assert!(shared.zh_dict("/nonexistent/zh.dict", 0, 0).is_none());
    let d1 = shared
        .zh_dict(&zh_dict_str, 0, 0)
        .expect("open valid zh.dict");
    let d2 = shared
        .zh_dict(&zh_dict_str, 0, 0)
        .expect("reuse cached zh.dict");
    assert!(
        Arc::ptr_eq(&d1, &d2),
        "zh.dict Arc must be shared across Pinyin and Wubi"
    );
    let weak_d = Arc::downgrade(&d1);
    drop(d1);
    drop(d2);
    assert!(
        weak_d.upgrade().is_none(),
        "zh.dict must be released once all engines drop"
    );
    assert!(
        shared.zh_dict(&zh_dict_str, 0, 0).is_some(),
        "zh.dict must reload cleanly after release"
    );

    // Failed model load must NOT be cached permanently; if chinese.sblm exists, share while alive
    // and release once all engines drop.
    assert!(shared.zh_model("/nonexistent/chinese.sblm", 0, 0).is_none());
    let zh_model = root.join("engines/sebtype-lm/chinese.sblm");
    if zh_model.is_file() {
        let zh_model_str = zh_model.to_string_lossy().into_owned();
        let m1 = shared
            .zh_model(&zh_model_str, 0, 0)
            .expect("open valid chinese.sblm");
        let m2 = shared
            .zh_model(&zh_model_str, 0, 0)
            .expect("reuse cached chinese.sblm");
        assert!(
            Arc::ptr_eq(&m1, &m2),
            "chinese.sblm Arc must be shared across Pinyin and Wubi"
        );
        let weak_m = Arc::downgrade(&m1);
        drop(m1);
        drop(m2);
        assert!(
            weak_m.upgrade().is_none(),
            "chinese.sblm must be released once all engines drop"
        );
        assert!(
            shared.zh_model(&zh_model_str, 0, 0).is_some(),
            "chinese.sblm must reload cleanly after release"
        );
    }
}

#[test]
fn set_wubi_dict_jni_updates_paths_and_respects_pending_exception() {
    reset_mock();
    let vtable = make_mock_vtable();
    let mut env = JniEnv { functions: &vtable };

    let path_str = "/assets/chinese/wb86.dict";
    let jpath = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::Str(path_str.encode_utf16().collect()))
    }) as Jstring;

    // SAFETY: Mock `JniEnv` and string handle were allocated in `MOCK` above.
    unsafe {
        Java_dev_sebb_sebtype_core_NativeCore_setWubiDict(
            &mut env,
            ptr::null_mut(),
            jpath,
            128,
            4096,
        );
    }
    {
        let st = lock_state();
        let p = st.paths.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(p.wubi_dict.file, path_str);
        assert_eq!(p.wubi_dict.offset, 128);
        assert_eq!(p.wubi_dict.length, 4096);
    }

    // Pending exception during GetStringChars must bail without clobbering wubi_dict.
    MOCK.with(|m| m.borrow_mut().fail_get_string_chars_on_call = Some(2));
    let jpath2 = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::Str("/other/wb86.dict".encode_utf16().collect()))
    }) as Jstring;
    // SAFETY: Mock `JniEnv` and string handle were allocated in `MOCK` above.
    unsafe {
        Java_dev_sebb_sebtype_core_NativeCore_setWubiDict(&mut env, ptr::null_mut(), jpath2, 0, 0);
    }
    {
        let st = lock_state();
        let p = st.paths.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(p.wubi_dict.file, path_str);
    }
    MOCK.with(|m| assert!(m.borrow().pending_exception));
}

#[test]
fn wubi_engine_typing_pinyin_fallback_and_forget_isolation() {
    let root = repo_root();
    let zh_dict = root.join("data/chinese/zh.dict");
    let wb_dict = root.join("data/wubi/wb86.dict");
    assert!(zh_dict.is_file(), "missing {}", zh_dict.display());
    assert!(wb_dict.is_file(), "missing {}", wb_dict.display());

    let user_dir = TempDirGuard::new("wubi");
    let engine_paths = EnginePaths {
        pinyin: PinyinPaths {
            dict_file: zh_dict.to_string_lossy().into_owned(),
            user_dir: user_dir.0.to_string_lossy().into_owned(),
            touch: true,
            ..PinyinPaths::default()
        },
        wubi_dict: WubiDictConfig {
            file: wb_dict.to_string_lossy().into_owned(),
            offset: 0,
            length: 0,
        },
        ..EnginePaths::default()
    };

    let paths = Arc::new(Mutex::new(engine_paths));
    let shared = Arc::new(SharedChineseAssets::new());
    let paths_ref = Arc::clone(&paths);
    let shared_ref = Arc::clone(&shared);

    let settings = Settings::parse("[Languages]\nOrder=en,zh,wb,ja\n");
    let mut core = Core::with_default_clock(
        Box::new(move |l| make_engine(&paths_ref, &shared_ref, l)),
        settings,
    );

    // 1. Start both Chinese (Pinyin) and Wubi so both share the single mapped Arc<PinyinDict>.
    assert!(core.engine(Lang::Chinese).is_some_and(|e| e.available()));
    assert!(core.engine(Lang::Wubi).is_some_and(|e| e.available()));
    let zh_dict_str = zh_dict.to_string_lossy().into_owned();
    let shared_dict_probe = shared
        .zh_dict(&zh_dict_str, 0, 0)
        .expect("shared zh.dict should be active while engines run");
    let weak_shared_dict = Arc::downgrade(&shared_dict_probe);
    drop(shared_dict_probe);
    assert!(
        weak_shared_dict.upgrade().is_some(),
        "running Pinyin and Wubi engines should hold strong refs to shared zh.dict"
    );

    // 2. Wubi 1-key code: 'g' -> "一"
    core.select_language(Lang::Wubi);
    assert!(core.key(&Key::press(b'g' as u32, 0)));
    let cands_g: Vec<String> = core.candidates(10).into_iter().map(|c| c.text).collect();
    assert!(
        cands_g.iter().any(|c| c == "一"),
        "expected '一' for Wubi 'g', got {cands_g:?}"
    );
    core.clear();

    // 3. Wubi 4-key code: "wqiy" -> "你" (auto-commit or top candidate via Space)
    for b in b"wqiy" {
        assert!(core.key(&Key::press(*b as u32, 0)));
    }
    let mut committed = core.take_commit();
    if committed.is_empty() {
        let cands_ni: Vec<String> = core.candidates(10).into_iter().map(|c| c.text).collect();
        assert_eq!(
            cands_ni.first().map(String::as_str),
            Some("你"),
            "expected '你' as top candidate for Wubi 'wqiy', got {cands_ni:?}"
        );
        assert!(core.key(&Key::press(b' ' as u32, 0)));
        committed = core.take_commit();
    }
    assert_eq!(committed, "你", "expected Wubi 'wqiy' to produce '你'");

    // 4. Wubi Pinyin reverse-lookup fallback: "znihao" -> "你好"
    for b in b"znihao" {
        assert!(core.key(&Key::press(*b as u32, 0)));
    }
    let cands_z: Vec<String> = core.candidates(10).into_iter().map(|c| c.text).collect();
    assert!(
        cands_z.iter().any(|c| c == "你好"),
        "expected Pinyin fallback '你好' for 'znihao', got {cands_z:?}"
    );
    core.clear();

    // 5. Separate Pinyin vs Wubi forget isolation.
    // Learn a novel Wubi phrase and a novel Pinyin phrase.
    if let Some(wb) = core.engine(Lang::Wubi) {
        wb.learn("", "星澜五笔");
        wb.save();
    }
    if let Some(zh) = core.engine(Lang::Chinese) {
        zh.learn("zi ce ci", "自测词");
        zh.save();
    }
    assert!(
        user_dir.0.join("wb86_learned.tsv").is_file(),
        "Wubi should persist wb86_learned.tsv"
    );
    assert!(
        user_dir.0.join("zh_learned.tsv").is_file(),
        "Pinyin should persist zh_learned.tsv"
    );

    // Forgetting Wubi must remove wb86_learned.tsv without touching zh_learned.tsv.
    core.forget_lang(Lang::Wubi);
    assert!(
        !user_dir.0.join("wb86_learned.tsv").exists(),
        "forgetting Wubi must clear wb86_learned.tsv"
    );
    assert!(
        user_dir.0.join("wb86_learned.forgotten").is_file(),
        "forgetting Wubi must write wb86_learned.forgotten"
    );
    assert!(
        user_dir.0.join("zh_learned.tsv").is_file(),
        "forgetting Wubi must preserve zh_learned.tsv"
    );

    // Re-learn Wubi, reload Wubi so Pinyin fallback sees 自测词, then forget Chinese (Pinyin):
    // must clear zh_learned.tsv, preserve wb86_learned.tsv, and reload the running Wubi engine
    // so Pinyin fallback drops forgotten Pinyin words.
    if let Some(wb) = core.engine(Lang::Wubi) {
        wb.reload();
        wb.learn("", "星澜五笔");
        wb.save();
    }
    assert!(user_dir.0.join("wb86_learned.tsv").is_file());
    core.select_language(Lang::Wubi);
    for b in b"ziceci" {
        core.key(&Key::press(*b as u32, 0));
    }
    let fallback_before: Vec<String> = core.candidates(10).into_iter().map(|c| c.text).collect();
    assert!(
        fallback_before.iter().any(|c| c == "自测词"),
        "Wubi Pinyin fallback should see learned Pinyin word before forget: {fallback_before:?}"
    );
    core.clear();

    core.forget_lang(Lang::Chinese);
    assert!(
        !user_dir.0.join("zh_learned.tsv").exists(),
        "forgetting Chinese must clear zh_learned.tsv"
    );
    assert!(
        user_dir.0.join("wb86_learned.tsv").is_file(),
        "forgetting Chinese must preserve wb86_learned.tsv"
    );
    core.select_language(Lang::Wubi);
    for b in b"ziceci" {
        core.key(&Key::press(*b as u32, 0));
    }
    let fallback_after: Vec<String> = core.candidates(10).into_iter().map(|c| c.text).collect();
    assert!(
        !fallback_after.iter().any(|c| c == "自测词"),
        "Wubi Pinyin fallback must not retain forgotten Pinyin word: {fallback_after:?}"
    );

    // 6. Idle-unloading both Chinese and Wubi must release the shared zh.dict mapping.
    core.stop(Lang::Chinese);
    assert!(
        weak_shared_dict.upgrade().is_some(),
        "stopping only Pinyin must keep shared zh.dict alive for Wubi"
    );
    core.stop(Lang::Wubi);
    assert!(
        weak_shared_dict.upgrade().is_none(),
        "stopping both Pinyin and Wubi must release shared zh.dict"
    );
}

#[test]
fn native_ime_registration_and_jni_entrypoints_clean() {
    reset_mock();
    let vt = make_mock_vtable();
    let mut env = JniEnv { functions: &vt };

    let cls = MOCK.with(|m| m.borrow_mut().alloc_local(MockObj::Class));
    // SAFETY: `env` points to the mock vtable with all required JNI functions wired.
    let ok = unsafe { register_native_ime_with_class(&mut env, cls) };
    assert!(ok);
    MOCK.with(|m| {
        assert_eq!(m.borrow().live_globals, 0);
        // Only the synthetic `cls` local allocated above should exist.
        assert_eq!(m.borrow().live_locals, 1);
    });

    // Exercise parseLayout, classifyField, and zero-copy shouldCapitalise across mock JNI.
    let name = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::Str("letters".encode_utf16().collect()))
    });
    let json = MOCK.with(|m| {
        m.borrow_mut().alloc_local(MockObj::Str(
            r#"{"rows":[["a","b"]]}"#.encode_utf16().collect(),
        ))
    });
    let lang = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::Str("en".encode_utf16().collect()))
    });
    let bytes_obj = unsafe {
        Java_dev_sebb_sebtype_core_NativeIme_parseLayout(
            &mut env,
            ptr::null_mut(),
            name,
            json,
            lang,
            JNI_TRUE,
        )
    };
    assert!(!bytes_obj.is_null());

    let packed = unsafe {
        Java_dev_sebb_sebtype_core_NativeIme_classifyField(
            &mut env,
            ptr::null_mut(),
            sebtype_ime_core::field_kind::TYPE_CLASS_TEXT
                | sebtype_ime_core::field_kind::TYPE_TEXT_VARIATION_PASSWORD,
            sebtype_ime_core::field_kind::IME_ACTION_DONE,
            JNI_FALSE,
        )
    };
    assert_eq!(
        (packed & 0xF) as i32,
        sebtype_ime_core::field_kind::FIELD_PASSWORD
    );
    assert_eq!((packed >> 4) & 1, 0);
    assert_eq!((packed >> 8) & 1, 1);

    let text = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::Str("etc. ".encode_utf16().collect()))
    });
    let cap = unsafe {
        Java_dev_sebb_sebtype_core_NativeIme_shouldCapitalise(
            &mut env,
            ptr::null_mut(),
            text,
            sebtype_ime_core::field_kind::TYPE_TEXT_FLAG_CAP_SENTENCES,
            5,
            JNI_TRUE,
        )
    };
    assert_eq!(cap, JNI_FALSE);

    // Exercise create -> use -> destroy for every stateful handle type and verify zero leaks.
    let before_counts = live_handle_counts();
    unsafe {
        let kh = Java_dev_sebb_sebtype_core_NativeIme_keysCreate(&mut env, ptr::null_mut());
        let eh = Java_dev_sebb_sebtype_core_NativeIme_engineTextCreate(&mut env, ptr::null_mut());
        let hello = MOCK.with(|m| {
            m.borrow_mut()
                .alloc_local(MockObj::Str("Hello. ".encode_utf16().collect()))
        });
        Java_dev_sebb_sebtype_core_NativeIme_engineTextEnter(&mut env, ptr::null_mut(), eh, hello);
        assert_eq!(
            Java_dev_sebb_sebtype_core_NativeIme_engineTextShouldCapitalise(
                &mut env,
                ptr::null_mut(),
                eh,
                sebtype_ime_core::field_kind::TYPE_TEXT_FLAG_CAP_SENTENCES,
            ),
            JNI_TRUE
        );
        let wh = Java_dev_sebb_sebtype_core_NativeIme_waitingCreate(&mut env, ptr::null_mut());
        let mh =
            Java_dev_sebb_sebtype_core_NativeIme_multiTapCreate(&mut env, ptr::null_mut(), 750);
        let sample = MOCK.with(|m| {
            m.borrow_mut().alloc_local(MockObj::Str(
                "# Smileys\n😀\tgrin\t笑\t笑".encode_utf16().collect(),
            ))
        });
        let ih = Java_dev_sebb_sebtype_core_NativeIme_emojiParseByNameHandle(
            &mut env,
            ptr::null_mut(),
            sample,
        );

        assert_eq!(
            live_handle_counts(),
            (
                before_counts.0 + 1,
                before_counts.1 + 1,
                before_counts.2 + 1,
                before_counts.3 + 1,
                before_counts.4 + 1,
            )
        );

        Java_dev_sebb_sebtype_core_NativeIme_keysDestroy(&mut env, ptr::null_mut(), kh);
        Java_dev_sebb_sebtype_core_NativeIme_engineTextDestroy(&mut env, ptr::null_mut(), eh);
        Java_dev_sebb_sebtype_core_NativeIme_waitingDestroy(&mut env, ptr::null_mut(), wh);
        Java_dev_sebb_sebtype_core_NativeIme_multiTapDestroy(&mut env, ptr::null_mut(), mh);
        Java_dev_sebb_sebtype_core_NativeIme_emojiIndexDestroy(&mut env, ptr::null_mut(), ih);
    }
    assert_eq!(live_handle_counts(), before_counts);
}

#[test]
fn native_client_registration_and_http_transport_have_zero_leaks() {
    reset_mock();
    let vtable = make_mock_vtable();
    let mut env = JniEnv { functions: &vtable };

    let cls = MOCK.with(|m| m.borrow_mut().alloc_local(MockObj::Class));
    let ok = unsafe { register_native_client_with_class(&mut env, cls) };
    assert!(ok);
    MOCK.with(|m| {
        let st = m.borrow();
        assert!(!st.pending_exception);
        // Only the synthetic `cls` local ref remains; interface FindClass local was freed.
        assert_eq!(st.live_locals, 1);
    });

    // 1. HTTP 200 {"files":[]} -> Connected (0) with zero local-ref leaks
    let transport = MOCK.with(|m| {
        let mut st = m.borrow_mut();
        let mut resp = vec![0u8, 0, 200];
        resp.extend_from_slice(br#"{"files":[]}"#);
        st.mock_http_response = Some(resp);
        st.alloc_local(MockObj::StateObj)
    });
    let before_locals = MOCK.with(|m| m.borrow().live_locals);
    let check_ok = unsafe {
        Java_dev_sebb_sebtype_core_NativeClient_syncCheck(&mut env, ptr::null_mut(), transport)
    };
    assert_eq!(check_ok, 0);
    MOCK.with(|m| assert_eq!(m.borrow().live_locals, before_locals));

    // 2. HTTP 401 -> LoginFailed (1) with zero local-ref leaks
    MOCK.with(|m| {
        m.borrow_mut().mock_http_response = Some(vec![0u8, 1, 145]);
    });
    let check_auth = unsafe {
        Java_dev_sebb_sebtype_core_NativeClient_syncCheck(&mut env, ptr::null_mut(), transport)
    };
    assert_eq!(check_auth, 1);
    MOCK.with(|m| assert_eq!(m.borrow().live_locals, before_locals));

    // 3. TLS error -> Tls (4) with zero local-ref leaks
    MOCK.with(|m| {
        m.borrow_mut().mock_http_response = Some(b"\x01cert expired".to_vec());
    });
    let check_tls = unsafe {
        Java_dev_sebb_sebtype_core_NativeClient_syncCheck(&mut env, ptr::null_mut(), transport)
    };
    assert_eq!(check_tls, 4);
    MOCK.with(|m| assert_eq!(m.borrow().live_locals, before_locals));

    // 4. Java exception inside CallObjectMethodA -> clears exception and returns Unreachable
    MOCK.with(|m| {
        m.borrow_mut().fail_call_object_method = true;
    });
    let check_exc = unsafe {
        Java_dev_sebb_sebtype_core_NativeClient_syncCheck(&mut env, ptr::null_mut(), transport)
    };
    assert_eq!(check_exc, 2); // Unreachable
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        assert!(!st.pending_exception);
        assert_eq!(st.live_locals, before_locals);
        st.fail_call_object_method = false;
    });

    // 4b. Pre-existing pending exception -> cleared before returning Unreachable
    MOCK.with(|m| {
        m.borrow_mut().pending_exception = true;
    });
    let check_stale = unsafe {
        Java_dev_sebb_sebtype_core_NativeClient_syncCheck(&mut env, ptr::null_mut(), transport)
    };
    assert_eq!(check_stale, 2); // Unreachable
    MOCK.with(|m| {
        let st = m.borrow();
        assert!(!st.pending_exception);
        assert_eq!(st.live_locals, before_locals);
    });

    // 4c. NewString OOM on second arg (path) -> clears exception and frees first local ref (method)
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        st.new_string_calls = 0;
        st.fail_new_string_on_call = Some(2);
    });
    let check_oom = unsafe {
        Java_dev_sebb_sebtype_core_NativeClient_syncCheck(&mut env, ptr::null_mut(), transport)
    };
    assert_eq!(check_oom, 2); // Unreachable
    MOCK.with(|m| {
        let mut st = m.borrow_mut();
        assert!(!st.pending_exception);
        assert_eq!(st.live_locals, before_locals);
        st.fail_new_string_on_call = None;
    });

    // 5. Exercise pure client JNI methods (normalizeServer, jaPosOf, updateNewerAndroid, updateParseReleasesPage)
    let raw_srv = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::Str("sync.example.com/".encode_utf16().collect()))
    });
    let norm = unsafe {
        Java_dev_sebb_sebtype_core_NativeClient_normalizeServer(&mut env, ptr::null_mut(), raw_srv)
    };
    assert!(!norm.is_null());

    let pos_str = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::Str("固有名詞*".encode_utf16().collect()))
    });
    let pos = unsafe {
        Java_dev_sebb_sebtype_core_NativeClient_jaPosOf(&mut env, ptr::null_mut(), pos_str)
    };
    assert_eq!(pos, 4);

    let v_new = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::Str("0.8.0".encode_utf16().collect()))
    });
    let v_old = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::Str("0.7.0".encode_utf16().collect()))
    });
    assert_eq!(
        unsafe {
            Java_dev_sebb_sebtype_core_NativeClient_updateNewerAndroid(
                &mut env,
                ptr::null_mut(),
                v_new,
                v_old,
            )
        },
        JNI_TRUE
    );

    let page_json = MOCK.with(|m| {
        m.borrow_mut().alloc_local(MockObj::Str(
            r####"[{"tag_name":"v0.7.0","body":"### New\n- Hi\n<!-- not included -->\nsecret","draft":false,"prerelease":false}]"####
                .encode_utf16()
                .collect(),
        ))
    });
    let parsed_page = unsafe {
        Java_dev_sebb_sebtype_core_NativeClient_updateParseReleasesPage(
            &mut env,
            ptr::null_mut(),
            page_json,
        )
    };
    assert!(!parsed_page.is_null());
}

#[test]
fn with_jint_and_jfloat_array_handle_stack_and_heap_paths() {
    use crate::marshal::{with_jfloat_array, with_jint_array};

    reset_mock();
    let vtable = make_mock_vtable();
    let mut env = JniEnv { functions: &vtable };

    // Null arrays yield empty slices without error.
    assert_eq!(
        unsafe { with_jint_array::<4, _>(&mut env, ptr::null_mut(), |s| s.to_vec()) },
        Some(Vec::new())
    );
    assert_eq!(
        unsafe { with_jfloat_array::<4, _>(&mut env, ptr::null_mut(), |s| s.to_vec()) },
        Some(Vec::new())
    );

    // Stack-buffered path (n <= N) and heap-fallback path (n > N).
    let small_i = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::IntArray(vec![10, 20, 30]))
    });
    let large_i = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::IntArray(vec![1, 2, 3, 4, 5, 6]))
    });
    assert_eq!(
        unsafe { with_jint_array::<4, _>(&mut env, small_i, |s| s.to_vec()) },
        Some(vec![10, 20, 30])
    );
    assert_eq!(
        unsafe { with_jint_array::<4, _>(&mut env, large_i, |s| s.to_vec()) },
        Some(vec![1, 2, 3, 4, 5, 6])
    );

    let small_f = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::FloatArray(vec![1.5, 2.5]))
    });
    let large_f = MOCK.with(|m| {
        m.borrow_mut()
            .alloc_local(MockObj::FloatArray(vec![1.0, 2.0, 3.0, 4.0, 5.0]))
    });
    assert_eq!(
        unsafe { with_jfloat_array::<4, _>(&mut env, small_f, |s| s.to_vec()) },
        Some(vec![1.5, 2.5])
    );
    assert_eq!(
        unsafe { with_jfloat_array::<4, _>(&mut env, large_f, |s| s.to_vec()) },
        Some(vec![1.0, 2.0, 3.0, 4.0, 5.0])
    );
}
