//! Japanese JNI entrypoints for `dev.sebb.sebtype.core.NativeCore`.

use std::ptr;

use sebtype_core::Lang;

use crate::jni_sys::{Jclass, Jlong, JniEnv, Jobject, Jstring};
use crate::marshal::{build_state, from_jstring};
use crate::state::{hw_model_threads, lock_state};

/// Sets the Japanese dictionary file and byte slice within an APK/asset container.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `file` handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setJapaneseDict(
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
        if p.japanese.dict_file == f
            && p.japanese.dict_offset == offset
            && p.japanese.dict_length == length
        {
            false
        } else {
            p.japanese.dict_file = f;
            p.japanese.dict_offset = offset;
            p.japanese.dict_length = length;
            true
        }
    };
    if changed {
        if let Some(core) = st.core.as_mut() {
            core.stop(Lang::Japanese);
        }
    }
}

/// Sets the Japanese language model file and byte slice within an APK/asset container.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `file` handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setJapaneseModel(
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
        if p.japanese_model.model == m
            && p.japanese_model.model_offset == offset
            && p.japanese_model.model_length == length
        {
            false
        } else {
            p.japanese_model.model = m;
            p.japanese_model.model_offset = offset;
            p.japanese_model.model_length = length;
            p.japanese_model.threads = hw_model_threads() as i32;
            p.japanese_model.next_words = true;
            p.japanese_model.field_text = true;
            p.japanese_model.polling = true;
            true
        }
    };
    if changed {
        if let Some(core) = st.core.as_mut() {
            core.stop(Lang::Japanese);
        }
    }
}

/// Returns the current `NativeState` if Japanese is active and running, or null otherwise.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_japaneseState(
    env: *mut JniEnv,
    _cls: Jclass,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    if core.language() != Lang::Japanese || core.running(Lang::Japanese).is_none() {
        return ptr::null_mut();
    }
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { build_state(env, core, true) }
}
