//! Chinese (Pinyin and Wubi 86) JNI entrypoints for `dev.sebb.sebtype.core.NativeCore`.

use std::ptr;

use sebtype_core::Lang;

use crate::jni_sys::{Jclass, Jlong, JniEnv, Jobject, Jstring};
use crate::marshal::{build_state, from_jstring};
use crate::state::{hw_model_threads, lock_state};

/// Sets the Chinese Pinyin dictionary file and byte slice within an APK/asset container.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `file` handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setChineseDict(
    env: *mut JniEnv,
    _cls: Jclass,
    file: Jstring,
    offset: Jlong,
    length: Jlong,
) {
    // SAFETY: `env` and `file` are provided by the JVM according to JNI calling conventions.
    let Some(f) = (unsafe { from_jstring(env, file) }) else {
        return;
    };
    let mut st = lock_state();
    let changed = {
        let mut p = st.paths.lock().unwrap_or_else(|e| e.into_inner());
        if p.pinyin.dict_file == f
            && p.pinyin.dict_offset == offset
            && p.pinyin.dict_length == length
        {
            false
        } else {
            p.pinyin.dict_file = f;
            p.pinyin.dict_offset = offset;
            p.pinyin.dict_length = length;
            true
        }
    };
    if changed {
        st.shared.clear_zh_dict();
        if let Some(core) = st.core.as_mut() {
            core.stop(Lang::Chinese);
            core.stop(Lang::Wubi);
        }
    }
}

/// Sets the Chinese Wubi 86 dictionary file and byte slice within an APK/asset container.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `file` handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setWubiDict(
    env: *mut JniEnv,
    _cls: Jclass,
    file: Jstring,
    offset: Jlong,
    length: Jlong,
) {
    // SAFETY: `env` and `file` are provided by the JVM according to JNI calling conventions.
    let Some(f) = (unsafe { from_jstring(env, file) }) else {
        return;
    };
    let mut st = lock_state();
    let changed = {
        let mut p = st.paths.lock().unwrap_or_else(|e| e.into_inner());
        if p.wubi_dict.file == f && p.wubi_dict.offset == offset && p.wubi_dict.length == length {
            false
        } else {
            p.wubi_dict.file = f;
            p.wubi_dict.offset = offset;
            p.wubi_dict.length = length;
            true
        }
    };
    if changed {
        if let Some(core) = st.core.as_mut() {
            core.stop(Lang::Wubi);
        }
    }
}

/// Sets the Chinese language model file and byte slice within an APK/asset container.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `file` handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setChineseModel(
    env: *mut JniEnv,
    _cls: Jclass,
    file: Jstring,
    offset: Jlong,
    length: Jlong,
) {
    // SAFETY: `env` and `file` are provided by the JVM according to JNI calling conventions.
    let Some(m) = (unsafe { from_jstring(env, file) }) else {
        return;
    };
    let mut st = lock_state();
    let changed = {
        let mut p = st.paths.lock().unwrap_or_else(|e| e.into_inner());
        if p.chinese_model.model == m
            && p.chinese_model.offset == offset
            && p.chinese_model.length == length
        {
            false
        } else {
            p.chinese_model.model = m;
            p.chinese_model.offset = offset;
            p.chinese_model.length = length;
            p.chinese_model.threads = hw_model_threads();
            true
        }
    };
    if changed {
        st.shared.clear_zh_model();
        if let Some(core) = st.core.as_mut() {
            core.stop(Lang::Chinese);
            core.stop(Lang::Wubi);
        }
    }
}

/// Returns the current `NativeState` if Chinese is active and running, or null otherwise.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_chineseState(
    env: *mut JniEnv,
    _cls: Jclass,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    if core.language() != Lang::Chinese || core.running(Lang::Chinese).is_none() {
        return ptr::null_mut();
    }
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { build_state(env, core, true) }
}
