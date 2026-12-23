//! English JNI entrypoints for `dev.sebb.sebtype.core.NativeCore`.

use sebtype_core::Lang;
use sebtype_english::EnglishPaths;

use crate::jni_sys::{
    Jboolean, Jclass, JintArray, Jlong, JniEnv, JobjectArray, Jstring, JNI_FALSE,
};
use crate::marshal::{extract_english_options, from_jstring};
use crate::state::lock_state;

/// Sets the English dictionary, language model, and user dictionary directory paths.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and string handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setEnglishPaths(
    env: *mut JniEnv,
    _cls: Jclass,
    dictionary: Jstring,
    offset: Jlong,
    length: Jlong,
    model: Jstring,
    model_offset: Jlong,
    model_length: Jlong,
    user_dir: Jstring,
) {
    // SAFETY: `env` and string arguments are provided by the JVM per JNI calling conventions.
    // Decode sequentially so an exception from one `GetStringChars` aborts before any further JNI call.
    let Some(dict) = (unsafe { from_jstring(env, dictionary) }) else {
        return;
    };
    // SAFETY: No exception is pending after decoding `dictionary`.
    let Some(mdl) = (unsafe { from_jstring(env, model) }) else {
        return;
    };
    // SAFETY: No exception is pending after decoding `model`.
    let Some(udir) = (unsafe { from_jstring(env, user_dir) }) else {
        return;
    };
    let next = EnglishPaths {
        dictionary: dict,
        dictionary_offset: offset,
        dictionary_length: length,
        model: mdl,
        model_offset,
        model_length,
        user_dir: udir,
        ..Default::default()
    };
    let mut st = lock_state();
    let changed = {
        let mut p = st.paths.lock().unwrap_or_else(|e| e.into_inner());
        if p.english.dictionary == next.dictionary
            && p.english.dictionary_offset == next.dictionary_offset
            && p.english.dictionary_length == next.dictionary_length
            && p.english.model == next.model
            && p.english.model_offset == next.model_offset
            && p.english.model_length == next.model_length
            && p.english.user_dir == next.user_dir
        {
            false
        } else {
            p.english = next;
            true
        }
    };
    if changed {
        if let Some(core) = st.core.as_mut() {
            core.stop(Lang::English);
        }
    }
}

/// Updates phone-specific English typing options and personal dictionary entries.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and array handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setEnglishOptions(
    env: *mut JniEnv,
    _cls: Jclass,
    autocorrect: Jboolean,
    double_space_period: Jboolean,
    words: JobjectArray,
    frequencies: JintArray,
    shortcuts: JobjectArray,
) {
    // SAFETY: `env` and array arguments are provided by the JVM per JNI calling conventions.
    let Some(list) = (unsafe { extract_english_options(env, words, frequencies, shortcuts) })
    else {
        return;
    };

    let mut st = lock_state();
    st.phone_options.autocorrect = autocorrect != JNI_FALSE;
    st.phone_options.double_space_period = double_space_period != JNI_FALSE;
    st.phone_options.english_words = list;
    let cur = st.core.as_ref().map(|c| c.settings().clone());
    if let Some(cur) = cur {
        let next = st.for_phone(cur);
        if let Some(core) = st.core.as_mut() {
            core.set_settings(next);
        }
    }
}
