//! Core lifecycle, key/candidate dispatch, and `JNI_OnLoad` registration for `NativeCore`.

use std::ffi::{c_void, CStr};
use std::ptr;
use std::sync::Arc;

use sebtype_core::{Core, Key, Settings};

use crate::chinese::{
    Java_dev_sebb_sebtype_core_NativeCore_chineseState,
    Java_dev_sebb_sebtype_core_NativeCore_setChineseDict,
    Java_dev_sebb_sebtype_core_NativeCore_setChineseModel,
    Java_dev_sebb_sebtype_core_NativeCore_setWubiDict,
};
use crate::english::{
    Java_dev_sebb_sebtype_core_NativeCore_setEnglishOptions,
    Java_dev_sebb_sebtype_core_NativeCore_setEnglishPaths,
};
use crate::env::{
    core_callbacks_initialized, platform, set_base_vm_handles, set_core_callbacks,
    try_base_vm_handles, BaseVmHandles, CoreCallbacks, GlobalRef, LocalRef,
};
use crate::japanese::{
    Java_dev_sebb_sebtype_core_NativeCore_japaneseState,
    Java_dev_sebb_sebtype_core_NativeCore_setJapaneseDict,
    Java_dev_sebb_sebtype_core_NativeCore_setJapaneseModel,
};
use crate::jni_sys::{
    JavaVm, Jboolean, Jclass, Jint, JintArray, JniEnv, JniNativeMethod, Jobject, JobjectArray,
    Jstring, JNI_ERR, JNI_FALSE, JNI_OK, JNI_TRUE, JNI_VERSION_1_6,
};
use crate::marshal::{
    build_candidate_page, build_state, decode_field, decode_keys, decode_lang, extract_layout,
    from_jstring, jni_has_exception, jstring_matches, to_jstring, to_jstring_array,
};
use crate::state::{lock_state, make_engine, MAX_CANDIDATES};

/// Configures user directories and initializes the singleton [`Core`] instance.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and string handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_configure(
    env: *mut JniEnv,
    _cls: Jclass,
    chinese_user: Jstring,
    japanese_user: Jstring,
    legacy_mozc_dir: Jstring,
    conf: Jstring,
) {
    // SAFETY: `env` and string handles are provided by the JVM per JNI calling conventions.
    // Decode sequentially so an exception from one `GetStringChars` aborts before any further JNI call.
    let Some(zh_user) = (unsafe { from_jstring(env, chinese_user) }) else {
        return;
    };
    // SAFETY: No exception is pending after the preceding `from_jstring`.
    let Some(ja_user) = (unsafe { from_jstring(env, japanese_user) }) else {
        return;
    };
    // SAFETY: No exception is pending after the preceding `from_jstring`.
    let Some(mozc_dir) = (unsafe { from_jstring(env, legacy_mozc_dir) }) else {
        return;
    };
    // SAFETY: No exception is pending after the preceding `from_jstring`.
    let Some(conf_str) = (unsafe { from_jstring(env, conf) }) else {
        return;
    };

    let mut st = lock_state();
    {
        let mut p = st.paths.lock().unwrap_or_else(|e| e.into_inner());
        p.pinyin.user_dir = zh_user;
        p.pinyin.touch = true;
        p.japanese.user_dir = ja_user;
        p.japanese.legacy_mozc_dir = mozc_dir;
        p.japanese.touch = true;
    }
    if st.core.is_some() {
        return;
    }
    let paths_ref = Arc::clone(&st.paths);
    let shared_ref = Arc::clone(&st.shared);
    let settings = st.for_phone(Settings::parse(&conf_str));
    st.core = Some(Core::with_default_clock(
        Box::new(move |l| make_engine(&paths_ref, &shared_ref, l)),
        settings,
    ));
}

/// Applies serialized settings text to the active [`Core`].
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `conf` handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setSettings(
    env: *mut JniEnv,
    _cls: Jclass,
    conf: Jstring,
) {
    // SAFETY: `env` and `conf` are provided by the JVM per JNI calling conventions.
    let Some(conf_str) = (unsafe { from_jstring(env, conf) }) else {
        return;
    };
    let mut st = lock_state();
    let next = st.for_phone(Settings::parse(&conf_str));
    if let Some(core) = st.core.as_mut() {
        core.set_settings(next);
    }
}

/// Returns the serialized settings text of the active [`Core`].
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_settings(
    env: *mut JniEnv,
    _cls: Jclass,
) -> Jstring {
    let s = {
        let st = lock_state();
        st.core
            .as_ref()
            .map(|c| c.settings().serialize())
            .unwrap_or_default()
    };
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM.
    unsafe { to_jstring(env, &s).unwrap_or(ptr::null_mut()) }
}

/// Selects the active input language (`0 = English, 1 = Chinese, 2 = Japanese, 3 = Wubi`).
///
/// # Safety
/// Standard JNI entrypoint called by the JVM.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_selectLanguage(
    _env: *mut JniEnv,
    _cls: Jclass,
    l: Jint,
) {
    let mut st = lock_state();
    if let Some(core) = st.core.as_mut() {
        core.select_language(decode_lang(l));
    }
}

/// Updates the focused input field type and whether learning is permitted.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setField(
    _env: *mut JniEnv,
    _cls: Jclass,
    field: Jint,
    learning: Jboolean,
) {
    let mut st = lock_state();
    if let Some(core) = st.core.as_mut() {
        core.set_field(decode_field(field), learning != JNI_FALSE);
    }
}

/// Sets the active application/conversation scope identifier for contextual learning.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `scope` handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setScope(
    env: *mut JniEnv,
    _cls: Jclass,
    scope: Jstring,
    named: Jboolean,
) {
    // SAFETY: `env` and `scope` are provided by the JVM per JNI calling conventions.
    let Some(s) = (unsafe { from_jstring(env, scope) }) else {
        return;
    };
    let mut st = lock_state();
    if let Some(core) = st.core.as_mut() {
        core.set_scope(&s, named != JNI_FALSE);
    }
}

/// Updates the active on-screen keyboard mode and orientation.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setKeys(
    _env: *mut JniEnv,
    _cls: Jclass,
    keys: Jint,
    landscape: Jboolean,
) {
    let mut st = lock_state();
    if let Some(core) = st.core.as_mut() {
        core.set_keys(decode_keys(keys), landscape != JNI_FALSE);
    }
}

/// Dispatches a key press without touch coordinates and returns the updated `NativeState`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_key(
    env: *mut JniEnv,
    _cls: Jclass,
    sym: Jint,
    mods: Jint,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    let taken = core.key(&Key::press(sym as u32, mods as u32));
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { build_state(env, core, taken) }
}

/// Dispatches a key press with touch `(x, y)` coordinates and returns the updated `NativeState`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_keyAt(
    env: *mut JniEnv,
    _cls: Jclass,
    sym: Jint,
    mods: Jint,
    x: Jint,
    y: Jint,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    let taken = core.key(&Key {
        sym: sym as u32,
        mods: mods as u32,
        release: false,
        x,
        y,
        repeat: false,
    });
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { build_state(env, core, taken) }
}

/// Updates the touch keyboard geometry layout from a flattened `int[]` of 5-tuples.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `keys` handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setLayout(
    env: *mut JniEnv,
    _cls: Jclass,
    width: Jint,
    height: Jint,
    keys: JintArray,
) {
    // SAFETY: `env` and `keys` are provided by the JVM per JNI calling conventions.
    let Some(layout) = (unsafe { extract_layout(env, width, height, keys) }) else {
        return;
    };
    let mut st = lock_state();
    if let Some(core) = st.core.as_mut() {
        core.set_layout(layout);
    }
}

/// Updates surrounding text context around the cursor.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env`, `before`, and `after` handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setContext(
    env: *mut JniEnv,
    _cls: Jclass,
    before: Jstring,
    after: Jstring,
    selection: Jboolean,
) {
    // SAFETY: `env` and `before` are provided by the JVM per JNI calling conventions.
    let Some(b) = (unsafe { from_jstring(env, before) }) else {
        return;
    };
    // SAFETY: No exception is pending after decoding `before`.
    let Some(a) = (unsafe { from_jstring(env, after) }) else {
        return;
    };
    let mut st = lock_state();
    if let Some(core) = st.core.as_mut() {
        core.set_context(&b, &a, selection != JNI_FALSE);
    }
}

/// Polls asynchronous engine work and returns an updated `NativeState` if anything changed.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_settle(
    env: *mut JniEnv,
    _cls: Jclass,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    if core.settle() {
        // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
        unsafe { build_state(env, core, true) }
    } else {
        ptr::null_mut()
    }
}

/// Clears composition, replays ASCII keystrokes from `text`, settles, and returns `NativeState`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `text` handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_type(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
) -> Jobject {
    // SAFETY: `env` and `text` are provided by the JVM per JNI calling conventions.
    let Some(s) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    core.clear();
    for b in s.bytes() {
        core.key(&Key::press(b as u32, 0));
    }
    core.settle();
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { build_state(env, core, true) }
}

/// Runs a stateless typing preview on language `l` and returns candidate strings.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `text` handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_tryTyping(
    env: *mut JniEnv,
    _cls: Jclass,
    l: Jint,
    text: Jstring,
) -> JobjectArray {
    // SAFETY: `env` and `text` are provided by the JVM per JNI calling conventions.
    let Some(s) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let texts: Vec<String> = {
        let mut st = lock_state();
        if let Some(core) = st.core.as_mut() {
            let field = core.field();
            if let Some(e) = core.engine(decode_lang(l)) {
                e.try_typing(&s, MAX_CANDIDATES, field)
                    .into_iter()
                    .map(|c| c.text)
                    .collect()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        }
    };
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { to_jstring_array(env, &texts) }
}

/// Selects candidate `index`, optionally verifying it still matches `expected` to prevent races.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `expected` handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_selectCandidate(
    env: *mut JniEnv,
    _cls: Jclass,
    index: Jint,
    expected: Jstring,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    if !expected.is_null() {
        let lang = core.language();
        if core.running(lang).is_none() {
            return ptr::null_mut();
        }
        let list = core.candidates(MAX_CANDIDATES);
        let Some(cand) = usize::try_from(index).ok().and_then(|i| list.get(i)) else {
            return ptr::null_mut();
        };
        // SAFETY: `env` and non-null `expected` are valid JNI handles per caller contract.
        match unsafe { jstring_matches(env, expected, &cand.text) } {
            Some(true) => {}
            Some(false) | None => return ptr::null_mut(),
        }
    }
    core.select_candidate(index);
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { build_state(env, core, true) }
}

/// Selects a 9-key syllable prefix by index, optionally verifying it still matches `expected`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `expected` handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_selectSyllablePrefix(
    env: *mut JniEnv,
    _cls: Jclass,
    index: Jint,
    expected: Jstring,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    if !expected.is_null() {
        let lang = core.language();
        if core.running(lang).is_none() {
            return ptr::null_mut();
        }
        let prefixes = core.syllable_prefixes();
        let Some(prefix) = usize::try_from(index).ok().and_then(|i| prefixes.get(i)) else {
            return ptr::null_mut();
        };
        // SAFETY: `env` and non-null `expected` are valid JNI handles per caller contract.
        match unsafe { jstring_matches(env, expected, prefix) } {
            Some(true) => {}
            Some(false) | None => return ptr::null_mut(),
        }
    }
    let taken = core.select_syllable_prefix(index);
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { build_state(env, core, taken) }
}

/// Moves the composition cursor to `position` and returns the updated `NativeState`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_moveCursor(
    env: *mut JniEnv,
    _cls: Jclass,
    position: Jint,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    core.move_cursor(position);
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { build_state(env, core, true) }
}

/// Undoes the last commit/autocorrect action and returns the updated `NativeState`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_undo(
    env: *mut JniEnv,
    _cls: Jclass,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    let undone = core.undo();
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { build_state(env, core, undone) }
}

/// Flushes pending composition/commits and returns the updated `NativeState`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_flush(
    env: *mut JniEnv,
    _cls: Jclass,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    core.flush();
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { build_state(env, core, true) }
}

/// Flushes raw composing input without selecting top candidates and returns `NativeState`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_flushInput(
    env: *mut JniEnv,
    _cls: Jclass,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    core.flush_input();
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { build_state(env, core, true) }
}

/// Clears all active composition state and returns the updated `NativeState`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_clear(
    env: *mut JniEnv,
    _cls: Jclass,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    core.clear();
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { build_state(env, core, true) }
}

/// Returns a fresh `NativeState` snapshot of the active [`Core`].
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_state(
    env: *mut JniEnv,
    _cls: Jclass,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `JNI_OnLoad` has run.
    unsafe { build_state(env, core, true) }
}

/// Fetches the expanded candidate list (up to `MAX_CANDIDATES`) for active language `l`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_moreCandidatesWithMeta(
    env: *mut JniEnv,
    _cls: Jclass,
    l: Jint,
) -> Jobject {
    let all = {
        let mut st = lock_state();
        let Some(core) = st.core.as_mut() else {
            return ptr::null_mut();
        };
        let target = decode_lang(l);
        if core.language() != target || core.running(target).is_none() {
            return ptr::null_mut();
        }
        core.candidates(MAX_CANDIDATES)
    };
    let Some(handles) = try_base_vm_handles() else {
        return ptr::null_mut();
    };
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM and `handles` was initialized by `JNI_OnLoad`.
    unsafe { build_candidate_page(env, &all, handles) }
}

/// Toggles alternate input mode (e.g. Katakana / fullwidth) on the active [`Core`].
///
/// # Safety
/// Standard JNI entrypoint called by the JVM.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setAlternate(
    _env: *mut JniEnv,
    _cls: Jclass,
    on: Jboolean,
) {
    let mut st = lock_state();
    if let Some(core) = st.core.as_mut() {
        core.set_alternate(on != JNI_FALSE);
    }
}

/// Starts (or ensures) the engine for language `l` and reports whether it is available.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_start(
    _env: *mut JniEnv,
    _cls: Jclass,
    l: Jint,
) -> Jboolean {
    let mut st = lock_state();
    let ok = st
        .core
        .as_mut()
        .and_then(|c| c.engine(decode_lang(l)))
        .is_some_and(|e| e.available());
    if ok {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

/// Reports whether the engine for language `l` is currently loaded.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_running(
    _env: *mut JniEnv,
    _cls: Jclass,
    l: Jint,
) -> Jboolean {
    let mut st = lock_state();
    let ok = st
        .core
        .as_mut()
        .and_then(|c| c.running(decode_lang(l)))
        .is_some();
    if ok {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

/// Reports whether the engine for language `l` has background work in flight.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_busy(
    _env: *mut JniEnv,
    _cls: Jclass,
    l: Jint,
) -> Jboolean {
    let mut st = lock_state();
    let ok = st
        .core
        .as_mut()
        .and_then(|c| c.running(decode_lang(l)))
        .is_some_and(|e| e.busy());
    if ok {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

/// Stops the engine for language `l`, trims caches, and purges allocator pages.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_stop(
    _env: *mut JniEnv,
    _cls: Jclass,
    l: Jint,
) {
    let mut st = lock_state();
    if let Some(core) = st.core.as_mut() {
        core.stop(decode_lang(l));
        core.trim();
    }
    platform::purge_allocator();
}

/// Trims engine memory caches and returns unused allocator pages to the OS.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_trimMemory(
    _env: *mut JniEnv,
    _cls: Jclass,
) {
    let mut st = lock_state();
    if let Some(core) = st.core.as_mut() {
        core.trim();
    }
    platform::purge_allocator();
}

/// Runs dictionary deployment for language `l`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_deploy(
    _env: *mut JniEnv,
    _cls: Jclass,
    l: Jint,
) {
    let mut st = lock_state();
    if let Some(e) = st.core.as_mut().and_then(|c| c.engine(decode_lang(l))) {
        e.deploy();
    }
}

/// Flushes learned user data for language `l` to disk.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_save(
    _env: *mut JniEnv,
    _cls: Jclass,
    l: Jint,
) {
    let mut st = lock_state();
    if let Some(e) = st.core.as_mut().and_then(|c| c.running(decode_lang(l))) {
        e.save();
    }
}

/// Clears learned user history for language `l`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_forget(
    _env: *mut JniEnv,
    _cls: Jclass,
    l: Jint,
) {
    let mut st = lock_state();
    if let Some(core) = st.core.as_mut() {
        core.forget_lang(decode_lang(l));
    }
}

/// Returns any error recorded by the last `forget` call for language `l`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with a valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_forgetError(
    env: *mut JniEnv,
    _cls: Jclass,
    l: Jint,
) -> Jstring {
    let msg = {
        let mut st = lock_state();
        st.core
            .as_mut()
            .and_then(|c| c.running(decode_lang(l)))
            .map(|e| e.forget_error())
            .unwrap_or_default()
    };
    // SAFETY: `env` is a valid `JNIEnv*` from the JVM.
    unsafe { to_jstring(env, &msg).unwrap_or(ptr::null_mut()) }
}

// ---- JNI_OnLoad ----

const fn native_method(
    name: &'static CStr,
    sig: &'static CStr,
    fn_ptr: *const c_void,
) -> JniNativeMethod {
    JniNativeMethod {
        name: name.as_ptr(),
        signature: sig.as_ptr(),
        fn_ptr,
    }
}

/// Caches the String class and the NativeState and NativeCandidatePage classes and constructors
/// during `JNI_OnLoad`. Deliberately avoids looking up `NativeCore` or `NativeIme` so `JNI_OnLoad`
/// never triggers their `<clinit>` (preventing multi-threaded startup deadlocks).
/// Any failure releases every acquired local and global ref cleanly.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` for the current thread.
pub(crate) unsafe fn init_base_vm_handles(
    java_vm: *mut JavaVm,
    env: *mut JniEnv,
) -> Option<BaseVmHandles> {
    // SAFETY: `env` is valid per caller contract; `LocalRef` and `GlobalRef` RAII guards release
    // all acquired references on any early error return without leaking.
    unsafe {
        let fns = &*(*env).functions;

        let str_cls = LocalRef::from_raw(env, (fns.find_class)(env, c"java/lang/String".as_ptr()))?;
        if jni_has_exception(env) {
            return None;
        }
        let string_class = GlobalRef::from_raw(env, (fns.new_global_ref)(env, str_cls.as_raw()))?;
        if jni_has_exception(env) {
            return None;
        }

        let state_cls = LocalRef::from_raw(
            env,
            (fns.find_class)(env, c"dev/sebb/sebtype/core/NativeState".as_ptr()),
        )?;
        if jni_has_exception(env) {
            return None;
        }
        let native_state_class =
            GlobalRef::from_raw(env, (fns.new_global_ref)(env, state_cls.as_raw()))?;
        if jni_has_exception(env) {
            return None;
        }

        let native_state_init = (fns.get_method_id)(
            env,
            state_cls.as_raw(),
            c"<init>".as_ptr(),
            c"(ZLjava/lang/String;IIIZII[Ljava/lang/String;[ZI[Ljava/lang/String;II[Ljava/lang/String;Z[Ljava/lang/String;[Z)V"
                .as_ptr(),
        );
        if native_state_init.is_null() || jni_has_exception(env) {
            return None;
        }

        let page = LocalRef::from_raw(
            env,
            (fns.find_class)(env, c"dev/sebb/sebtype/core/NativeCandidatePage".as_ptr()),
        )?;
        if jni_has_exception(env) {
            return None;
        }
        let page_class = GlobalRef::from_raw(env, (fns.new_global_ref)(env, page.as_raw()))?;
        if jni_has_exception(env) {
            return None;
        }
        let page_init = (fns.get_method_id)(
            env,
            page.as_raw(),
            c"<init>".as_ptr(),
            c"([Ljava/lang/String;[Ljava/lang/String;[Z)V".as_ptr(),
        );
        if page_init.is_null() || jni_has_exception(env) {
            return None;
        }

        Some(BaseVmHandles {
            page_class: page_class.into_raw(),
            page_init,
            vm: java_vm,
            string_class: string_class.into_raw(),
            native_state_class: native_state_class.into_raw(),
            native_state_init,
        })
    }
}

/// Registers `NativeCore` native methods on the provided `cls` and caches its worker callback
/// method IDs. Called from `NativeCore.initNativeCore()` on the thread that already holds
/// `NativeCore.<clinit>`, breaking any cross-class initialization cycle. Any failure releases
/// all acquired global refs cleanly.
///
/// # Safety
/// `env` must be a valid `JNIEnv*`, `cls` must be a valid `dev/sebb/sebtype/core/NativeCore`
/// class reference, and `methods` must contain valid C strings and matching function pointers.
pub(crate) unsafe fn init_core_callbacks(
    env: *mut JniEnv,
    cls: Jclass,
    methods: &[JniNativeMethod],
) -> Option<CoreCallbacks> {
    if cls.is_null() {
        return None;
    }
    // SAFETY: `env` and `cls` are valid per caller contract; `GlobalRef` RAII releases
    // `native_core` if any subsequent lookup or `RegisterNatives` call fails.
    unsafe {
        let fns = &*(*env).functions;

        if (fns.register_natives)(env, cls, methods.as_ptr(), methods.len() as Jint) != JNI_OK
            || jni_has_exception(env)
        {
            return None;
        }

        let native_core = GlobalRef::from_raw(env, (fns.new_global_ref)(env, cls))?;
        if jni_has_exception(env) {
            return None;
        }

        let english_ready =
            (fns.get_static_method_id)(env, cls, c"englishReady".as_ptr(), c"()V".as_ptr());
        if english_ready.is_null() || jni_has_exception(env) {
            return None;
        }

        let chinese_ready =
            (fns.get_static_method_id)(env, cls, c"chineseReady".as_ptr(), c"()V".as_ptr());
        if chinese_ready.is_null() || jni_has_exception(env) {
            return None;
        }

        let japanese_ready =
            (fns.get_static_method_id)(env, cls, c"japaneseReady".as_ptr(), c"()V".as_ptr());
        if japanese_ready.is_null() || jni_has_exception(env) {
            return None;
        }

        Some(CoreCallbacks {
            native_core: native_core.into_raw(),
            english_ready,
            chinese_ready,
            japanese_ready,
        })
    }
}

/// Registers all `NativeCore` native methods and caches worker-thread callbacks on `cls`.
/// Invoked from `NativeCore.<clinit>` after `libsebtype.so` loads.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `NativeCore` class `cls`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_initNativeCore(
    env: *mut JniEnv,
    cls: Jclass,
) -> Jboolean {
    if core_callbacks_initialized() {
        return JNI_TRUE;
    }

    let methods = [
        native_method(
            c"configure",
            c"(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
            Java_dev_sebb_sebtype_core_NativeCore_configure as *const c_void,
        ),
        native_method(
            c"setChineseDict",
            c"(Ljava/lang/String;JJ)V",
            Java_dev_sebb_sebtype_core_NativeCore_setChineseDict as *const c_void,
        ),
        native_method(
            c"setWubiDict",
            c"(Ljava/lang/String;JJ)V",
            Java_dev_sebb_sebtype_core_NativeCore_setWubiDict as *const c_void,
        ),
        native_method(
            c"setJapaneseDict",
            c"(Ljava/lang/String;JJ)V",
            Java_dev_sebb_sebtype_core_NativeCore_setJapaneseDict as *const c_void,
        ),
        native_method(
            c"setJapaneseModel",
            c"(Ljava/lang/String;JJ)V",
            Java_dev_sebb_sebtype_core_NativeCore_setJapaneseModel as *const c_void,
        ),
        native_method(
            c"setEnglishPaths",
            c"(Ljava/lang/String;JJLjava/lang/String;JJLjava/lang/String;)V",
            Java_dev_sebb_sebtype_core_NativeCore_setEnglishPaths as *const c_void,
        ),
        native_method(
            c"setChineseModel",
            c"(Ljava/lang/String;JJ)V",
            Java_dev_sebb_sebtype_core_NativeCore_setChineseModel as *const c_void,
        ),
        native_method(
            c"setSettings",
            c"(Ljava/lang/String;)V",
            Java_dev_sebb_sebtype_core_NativeCore_setSettings as *const c_void,
        ),
        native_method(
            c"setEnglishOptions",
            c"(ZZ[Ljava/lang/String;[I[Ljava/lang/String;)V",
            Java_dev_sebb_sebtype_core_NativeCore_setEnglishOptions as *const c_void,
        ),
        native_method(
            c"settings",
            c"()Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeCore_settings as *const c_void,
        ),
        native_method(
            c"selectLanguage",
            c"(I)V",
            Java_dev_sebb_sebtype_core_NativeCore_selectLanguage as *const c_void,
        ),
        native_method(
            c"setField",
            c"(IZ)V",
            Java_dev_sebb_sebtype_core_NativeCore_setField as *const c_void,
        ),
        native_method(
            c"setScope",
            c"(Ljava/lang/String;Z)V",
            Java_dev_sebb_sebtype_core_NativeCore_setScope as *const c_void,
        ),
        native_method(
            c"setKeys",
            c"(IZ)V",
            Java_dev_sebb_sebtype_core_NativeCore_setKeys as *const c_void,
        ),
        native_method(
            c"key",
            c"(II)Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_key as *const c_void,
        ),
        native_method(
            c"keyAt",
            c"(IIII)Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_keyAt as *const c_void,
        ),
        native_method(
            c"setLayout",
            c"(II[I)V",
            Java_dev_sebb_sebtype_core_NativeCore_setLayout as *const c_void,
        ),
        native_method(
            c"setContext",
            c"(Ljava/lang/String;Ljava/lang/String;Z)V",
            Java_dev_sebb_sebtype_core_NativeCore_setContext as *const c_void,
        ),
        native_method(
            c"type",
            c"(Ljava/lang/String;)Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_type as *const c_void,
        ),
        native_method(
            c"tryTyping",
            c"(ILjava/lang/String;)[Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeCore_tryTyping as *const c_void,
        ),
        native_method(
            c"selectCandidate",
            c"(ILjava/lang/String;)Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_selectCandidate as *const c_void,
        ),
        native_method(
            c"selectSyllablePrefix",
            c"(ILjava/lang/String;)Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_selectSyllablePrefix as *const c_void,
        ),
        native_method(
            c"moveCursor",
            c"(I)Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_moveCursor as *const c_void,
        ),
        native_method(
            c"undo",
            c"()Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_undo as *const c_void,
        ),
        native_method(
            c"flush",
            c"()Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_flush as *const c_void,
        ),
        native_method(
            c"flushInput",
            c"()Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_flushInput as *const c_void,
        ),
        native_method(
            c"clear",
            c"()Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_clear as *const c_void,
        ),
        native_method(
            c"state",
            c"()Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_state as *const c_void,
        ),
        native_method(
            c"chineseState",
            c"()Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_chineseState as *const c_void,
        ),
        native_method(
            c"japaneseState",
            c"()Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_japaneseState as *const c_void,
        ),
        native_method(
            c"moreCandidatesWithMeta",
            c"(I)Ldev/sebb/sebtype/core/NativeCandidatePage;",
            Java_dev_sebb_sebtype_core_NativeCore_moreCandidatesWithMeta as *const c_void,
        ),
        native_method(
            c"settle",
            c"()Ldev/sebb/sebtype/core/NativeState;",
            Java_dev_sebb_sebtype_core_NativeCore_settle as *const c_void,
        ),
        native_method(
            c"setAlternate",
            c"(Z)V",
            Java_dev_sebb_sebtype_core_NativeCore_setAlternate as *const c_void,
        ),
        native_method(
            c"start",
            c"(I)Z",
            Java_dev_sebb_sebtype_core_NativeCore_start as *const c_void,
        ),
        native_method(
            c"running",
            c"(I)Z",
            Java_dev_sebb_sebtype_core_NativeCore_running as *const c_void,
        ),
        native_method(
            c"busy",
            c"(I)Z",
            Java_dev_sebb_sebtype_core_NativeCore_busy as *const c_void,
        ),
        native_method(
            c"stop",
            c"(I)V",
            Java_dev_sebb_sebtype_core_NativeCore_stop as *const c_void,
        ),
        native_method(
            c"trimMemory",
            c"()V",
            Java_dev_sebb_sebtype_core_NativeCore_trimMemory as *const c_void,
        ),
        native_method(
            c"deploy",
            c"(I)V",
            Java_dev_sebb_sebtype_core_NativeCore_deploy as *const c_void,
        ),
        native_method(
            c"save",
            c"(I)V",
            Java_dev_sebb_sebtype_core_NativeCore_save as *const c_void,
        ),
        native_method(
            c"forget",
            c"(I)V",
            Java_dev_sebb_sebtype_core_NativeCore_forget as *const c_void,
        ),
        native_method(
            c"forgetError",
            c"(I)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeCore_forgetError as *const c_void,
        ),
    ];

    // SAFETY: `env` and `cls` are valid JNI handles provided by `NativeCore.<clinit>`.
    let Some(callbacks) = (unsafe { init_core_callbacks(env, cls, &methods) }) else {
        return JNI_FALSE;
    };
    set_core_callbacks(env, callbacks);
    JNI_TRUE
}

/// JVM library load hook: redirects Android `stderr` to logcat and caches `java.lang.String`
/// and both result classes without touching `NativeCore` or `NativeIme` (each registers its
/// own natives from its own `<clinit>`).
///
/// # Safety
/// Called once by the JVM with a valid `java_vm` pointer when loading `libsebtype.so`.
#[no_mangle]
pub unsafe extern "C" fn JNI_OnLoad(java_vm: *mut JavaVm, _reserved: *mut c_void) -> Jint {
    if java_vm.is_null() {
        return JNI_ERR;
    }
    platform::stderr_to_log();

    // SAFETY: `java_vm` is non-null and guaranteed valid by the JVM `JNI_OnLoad` contract.
    let env = unsafe {
        let vfns = &*(*java_vm).functions;
        let mut env_void: *mut c_void = ptr::null_mut();
        if (vfns.get_env)(java_vm, &mut env_void, JNI_VERSION_1_6) != JNI_OK || env_void.is_null() {
            return JNI_ERR;
        }
        env_void as *mut JniEnv
    };

    // SAFETY: `env` was obtained from `java_vm` for the current thread.
    let Some(handles) = (unsafe { init_base_vm_handles(java_vm, env) }) else {
        return JNI_ERR;
    };
    set_base_vm_handles(env, handles);
    JNI_VERSION_1_6
}
