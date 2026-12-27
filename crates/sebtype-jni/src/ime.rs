//! Coarse-grained JNI entrypoints for `dev.sebb.sebtype.core.NativeIme`,
//! delegating Android IME pure logic to `sebtype-ime-core` (#923 Phase 4A).

use std::collections::HashMap;
use std::ffi::{c_void, CStr};
use std::ptr;
use std::sync::{Mutex, OnceLock};

use sebtype_ime_core::emoji::{
    decode_packed_keys, search_direct, update_recents, EmojiCatalog, NameCandidate, NameIndex,
};
use sebtype_ime_core::field_kind::{caps_flags, classify_field};
use sebtype_ime_core::keys::{EngineTextModel, KeySequenceTracker};
use sebtype_ime_core::layout::{
    compute_layout_geometry, encode_layout, globe_pick, key_at_packed, key_face, key_text_scale,
    keycap_room, keys_height, letter_fitted_size, list_row_packed, page_row_height, panel_cells,
    parse_layout, roll_action, rows_height, slid_to_packed, slides, KeyCode, RectBox,
};
use sebtype_ime_core::text_rules::{
    is_non_sentence_period_utf16, is_only_caps_prefix_utf16, should_capitalise_utf16,
};
use sebtype_ime_core::waiting_keys::{
    encode_drain_step, end_typing, english_letter, globe_target, last_other, on_language,
    without_english_shift, NineKeyMultiTapState, WaitingKey, WaitingQueue,
};

use crate::jni_sys::{
    Jboolean, JbooleanArray, JbyteArray, Jclass, Jfloat, JfloatArray, Jint, JintArray, Jlong,
    JlongArray, JniEnv, JniNativeMethod, JobjectArray, Jstring, JNI_FALSE, JNI_OK, JNI_TRUE,
};
use crate::marshal::{
    from_jboolean_array, from_jbyte_array, from_jstring, jni_has_exception, to_jbyte_array,
    to_jfloat_array, to_jint_array, to_jlong_array, to_jstring, to_jstring_array,
    with_jfloat_array, with_jint_array, with_jstring_utf16,
};

#[derive(Default)]
struct ImeStateStore {
    next_handle: u64,
    keys: HashMap<u64, KeySequenceTracker>,
    engine_texts: HashMap<u64, EngineTextModel>,
    waiting_queues: HashMap<u64, WaitingQueue>,
    multi_taps: HashMap<u64, NineKeyMultiTapState>,
    emoji_by_name_handles: HashMap<u64, NameIndex>,
    emoji_by_name: Option<NameIndex>,
    emoji_catalog: Option<EmojiCatalog>,
}

impl ImeStateStore {
    fn alloc_handle(&mut self) -> u64 {
        self.next_handle += 1;
        self.next_handle
    }
}

static IME_STORE: OnceLock<Mutex<ImeStateStore>> = OnceLock::new();

fn lock_ime() -> std::sync::MutexGuard<'static, ImeStateStore> {
    IME_STORE
        .get_or_init(|| Mutex::new(ImeStateStore::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(crate) fn live_handle_counts() -> (usize, usize, usize, usize, usize) {
    let st = lock_ime();
    (
        st.keys.len(),
        st.engine_texts.len(),
        st.waiting_queues.len(),
        st.multi_taps.len(),
        st.emoji_by_name_handles.len(),
    )
}

#[inline]
const fn decode_opt_bool(v: Jint) -> Option<bool> {
    match v {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

#[inline]
const fn to_jbool(v: bool) -> Jboolean {
    if v {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

fn encode_candidates(cands: &[NameCandidate]) -> Vec<String> {
    cands
        .iter()
        .map(|c| {
            let mut s = String::with_capacity(1 + c.text.len());
            s.push(if c.face { 'F' } else { 'U' });
            s.push_str(&c.text);
            s
        })
        .collect()
}

// ---- Layout & Geometry ----

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_parseLayout(
    env: *mut JniEnv,
    _cls: Jclass,
    name: Jstring,
    json: Jstring,
    lang: Jstring,
    full_width: Jboolean,
) -> JbyteArray {
    let Some(name_s) = (unsafe { from_jstring(env, name) }) else {
        return ptr::null_mut();
    };
    let Some(json_s) = (unsafe { from_jstring(env, json) }) else {
        return ptr::null_mut();
    };
    let Some(lang_s) = (unsafe { from_jstring(env, lang) }) else {
        return ptr::null_mut();
    };
    let Ok(page) = parse_layout(&name_s, &json_s, &lang_s, full_width != JNI_FALSE) else {
        return ptr::null_mut();
    };
    let bytes = encode_layout(&page);
    unsafe { to_jbyte_array(env, &bytes) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_layoutGeometry(
    env: *mut JniEnv,
    _cls: Jclass,
    row_heights: JfloatArray,
    row_key_counts: JintArray,
    key_codes: JintArray,
    key_widths: JfloatArray,
    width: Jfloat,
    row_height: Jfloat,
    density: Jfloat,
    height_scale: Jfloat,
    split: Jboolean,
    px: Jfloat,
) -> JfloatArray {
    // SAFETY: `env` and array arguments are valid JNI handles per JNI calling conventions.
    let Some(packed) = (unsafe {
        with_jfloat_array::<16, _>(env, row_heights, |rh| {
            with_jint_array::<16, _>(env, row_key_counts, |rkc| {
                with_jint_array::<64, _>(env, key_codes, |kc| {
                    with_jfloat_array::<64, _>(env, key_widths, |kw| {
                        compute_layout_geometry(
                            rh,
                            rkc,
                            kc,
                            kw,
                            width,
                            row_height,
                            density,
                            height_scale,
                            split != JNI_FALSE,
                            px,
                        )
                    })
                })
            })
        })
        .flatten()
        .flatten()
        .flatten()
    }) else {
        return ptr::null_mut();
    };
    // SAFETY: `env` is a valid `JNIEnv*` with no pending exception.
    unsafe { to_jfloat_array(env, &packed) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_keyTextScale(
    _env: *mut JniEnv,
    _cls: Jclass,
    height_scale: Jfloat,
    key_width_dp: Jfloat,
) -> Jfloat {
    key_text_scale(height_scale, key_width_dp)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_rowsHeight(
    env: *mut JniEnv,
    _cls: Jclass,
    row_heights: JfloatArray,
) -> Jfloat {
    // SAFETY: `env` and `row_heights` are valid JNI handles.
    unsafe { with_jfloat_array::<16, _>(env, row_heights, rows_height) }.unwrap_or(0.0)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_keysHeight(
    env: *mut JniEnv,
    _cls: Jclass,
    row_heights: JfloatArray,
    row_height: Jfloat,
    density: Jfloat,
) -> Jfloat {
    // SAFETY: `env` and `row_heights` are valid JNI handles.
    unsafe {
        with_jfloat_array::<16, _>(env, row_heights, |rh| keys_height(rh, row_height, density))
    }
    .unwrap_or(0.0)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_pageRowHeight(
    env: *mut JniEnv,
    _cls: Jclass,
    row_heights: JfloatArray,
    fill_rows: Jfloat,
    row_height: Jfloat,
) -> Jfloat {
    // SAFETY: `env` and `row_heights` are valid JNI handles.
    unsafe {
        with_jfloat_array::<16, _>(env, row_heights, |rh| {
            page_row_height(rh, fill_rows, row_height)
        })
    }
    .unwrap_or(row_height)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_keyFace(
    env: *mut JniEnv,
    _cls: Jclass,
    left: Jfloat,
    top: Jfloat,
    right: Jfloat,
    bottom: Jfloat,
    density: Jfloat,
    text_scale: Jfloat,
) -> JfloatArray {
    let f = key_face(RectBox::new(left, top, right, bottom), density, text_scale);
    unsafe { to_jfloat_array(env, &[f.left, f.top, f.right, f.bottom]) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_keycapRoom(
    _env: *mut JniEnv,
    _cls: Jclass,
    key_width: Jfloat,
    density: Jfloat,
    text_scale: Jfloat,
    key_px: Jfloat,
) -> Jfloat {
    keycap_room(key_width, density, text_scale, key_px)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_letterFittedSize(
    _env: *mut JniEnv,
    _cls: Jclass,
    widest: Jfloat,
    size: Jfloat,
    room: Jfloat,
) -> Jfloat {
    letter_fitted_size(widest, size, room)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_keyAt(
    env: *mut JniEnv,
    _cls: Jclass,
    boxes: JfloatArray,
    x: Jfloat,
    y: Jfloat,
    height: Jfloat,
) -> Jint {
    // SAFETY: `env` and `boxes` are valid JNI handles; stack buffer avoids heap allocation per touch.
    unsafe { with_jfloat_array::<256, _>(env, boxes, |b| key_at_packed(b, x, y, height)) }
        .flatten()
        .map_or(-1, |i| i as Jint)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_slides(
    _env: *mut JniEnv,
    _cls: Jclass,
    from_code: Jint,
    left: Jfloat,
    top: Jfloat,
    right: Jfloat,
    bottom: Jfloat,
    to_code: Jint,
    x: Jfloat,
    y: Jfloat,
    hysteresis: Jfloat,
) -> Jboolean {
    let (Some(fc), Some(tc)) = (KeyCode::from_i32(from_code), KeyCode::from_i32(to_code)) else {
        return JNI_FALSE;
    };
    to_jbool(slides(
        fc,
        RectBox::new(left, top, right, bottom),
        tc,
        x,
        y,
        hysteresis,
    ))
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_slidTo(
    env: *mut JniEnv,
    _cls: Jclass,
    codes: JintArray,
    boxes: JfloatArray,
    from: Jint,
    x: Jfloat,
    y: Jfloat,
    height: Jfloat,
    hysteresis: Jfloat,
) -> Jint {
    if from < 0 {
        return -1;
    }
    // SAFETY: `env`, `codes`, and `boxes` are valid JNI handles; stack buffers avoid heap allocation per drag event.
    unsafe {
        with_jint_array::<64, _>(env, codes, |c| {
            with_jfloat_array::<256, _>(env, boxes, |b| {
                slid_to_packed(c, b, from as usize, x, y, height, hysteresis)
            })
        })
    }
    .flatten()
    .flatten()
    .map_or(-1, |i| i as Jint)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_panelCells(
    env: *mut JniEnv,
    _cls: Jclass,
    count: Jint,
    left: Jfloat,
    top: Jfloat,
    right: Jfloat,
    bottom: Jfloat,
    width: Jfloat,
    row_height: Jfloat,
    density: Jfloat,
    px: Jfloat,
    nine_key: Jboolean,
    off_x: Jfloat,
    off_y: Jfloat,
) -> JfloatArray {
    let rects = panel_cells(
        count.max(0) as usize,
        RectBox::new(left, top, right, bottom),
        width,
        row_height,
        density,
        px,
        nine_key != JNI_FALSE,
        off_x,
        off_y,
    );
    let mut flat = Vec::with_capacity(rects.len() * 4);
    for r in rects {
        flat.push(r.left);
        flat.push(r.top);
        flat.push(r.right);
        flat.push(r.bottom);
    }
    unsafe { to_jfloat_array(env, &flat) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_listRow(
    env: *mut JniEnv,
    _cls: Jclass,
    rows: JfloatArray,
    g_left: Jfloat,
    g_top: Jfloat,
    g_right: Jfloat,
    g_bottom: Jfloat,
    x: Jfloat,
    y: Jfloat,
    slop: Jfloat,
) -> Jint {
    // SAFETY: `env` and `rows` are valid JNI handles; stack buffer avoids heap allocation on drag.
    unsafe {
        with_jfloat_array::<64, _>(env, rows, |r| {
            list_row_packed(
                r,
                RectBox::new(g_left, g_top, g_right, g_bottom),
                x,
                y,
                slop,
            )
        })
    }
    .unwrap_or(-1)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_globePick(
    env: *mut JniEnv,
    _cls: Jclass,
    shown: JintArray,
    index: Jint,
) -> Jint {
    // SAFETY: `env` and `shown` are valid JNI handles.
    unsafe { with_jint_array::<16, _>(env, shown, |s| globe_pick(s, index)) }
        .flatten()
        .unwrap_or(i32::MIN)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_rollAction(
    _env: *mut JniEnv,
    _cls: Jclass,
    code: Jint,
    list_open: Jboolean,
) -> Jint {
    let kc = KeyCode::from_i32(code).unwrap_or(KeyCode::Text);
    roll_action(kc, list_open != JNI_FALSE) as Jint
}

// ---- Field Classification ----

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_classifyField(
    _env: *mut JniEnv,
    _cls: Jclass,
    input_type: Jint,
    ime_options: Jint,
    has_action_label: Jboolean,
) -> Jlong {
    classify_field(input_type, ime_options, has_action_label != JNI_FALSE).pack()
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_capsFlags(
    _env: *mut JniEnv,
    _cls: Jclass,
    input_type: Jint,
) -> Jint {
    caps_flags(input_type)
}

// ---- Text Rules ----

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_shouldCapitalise(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
    caps_flags_v: Jint,
    offset: Jint,
    at_start: Jboolean,
) -> Jboolean {
    let res = unsafe {
        with_jstring_utf16(env, text, |u16s| {
            should_capitalise_utf16(u16s, caps_flags_v, offset, at_start != JNI_FALSE)
        })
    };
    to_jbool(res.unwrap_or(false))
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_isNonSentencePeriod(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
    dot_index: Jint,
    at_start: Jboolean,
) -> Jboolean {
    let res = unsafe {
        with_jstring_utf16(env, text, |u16s| {
            is_non_sentence_period_utf16(u16s, dot_index, at_start != JNI_FALSE)
        })
    };
    to_jbool(res.unwrap_or(false))
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_isOnlyCapsPrefix(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
) -> Jboolean {
    let res = unsafe { with_jstring_utf16(env, text, is_only_caps_prefix_utf16) };
    to_jbool(res.unwrap_or(false))
}

// ---- Keys & EngineText ----

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_keysCreate(
    _env: *mut JniEnv,
    _cls: Jclass,
) -> Jlong {
    let mut st = lock_ime();
    let h = st.alloc_handle();
    st.keys.insert(h, KeySequenceTracker::new());
    h as Jlong
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_keysAsk(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) -> Jint {
    let st = lock_ime();
    st.keys
        .get(&(handle as u64))
        .map_or(0, KeySequenceTracker::ask)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_keysFresh(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    asked: Jint,
) -> Jboolean {
    let st = lock_ime();
    to_jbool(
        st.keys
            .get(&(handle as u64))
            .is_some_and(|k| k.fresh(asked)),
    )
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_keysPush(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) -> Jlong {
    let mut st = lock_ime();
    st.keys
        .get_mut(&(handle as u64))
        .map_or(0, KeySequenceTracker::push) as Jlong
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_keysDone(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    id: Jlong,
) {
    let mut st = lock_ime();
    if let Some(k) = st.keys.get_mut(&(handle as u64)) {
        k.done(id as u64);
    }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_keysReread(
    env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) -> JlongArray {
    let ids: Vec<i64> = {
        let mut st = lock_ime();
        st.keys
            .get_mut(&(handle as u64))
            .map_or_else(Vec::new, |k| {
                k.reread().into_iter().map(|v| v as i64).collect()
            })
    };
    unsafe { to_jlong_array(env, &ids) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_keysForget(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) {
    let mut st = lock_ime();
    if let Some(k) = st.keys.get_mut(&(handle as u64)) {
        k.forget();
    }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_keysDestroy(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) {
    let mut st = lock_ime();
    st.keys.remove(&(handle as u64));
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_engineTextCreate(
    _env: *mut JniEnv,
    _cls: Jclass,
) -> Jlong {
    let mut st = lock_ime();
    let h = st.alloc_handle();
    st.engine_texts.insert(h, EngineTextModel::new());
    h as Jlong
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_engineTextRead(
    env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    text: Jstring,
) {
    let Some(s) = (unsafe { from_jstring(env, text) }) else {
        return;
    };
    let mut st = lock_ime();
    if let Some(m) = st.engine_texts.get_mut(&(handle as u64)) {
        m.read(&s);
    }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_engineTextEnter(
    env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    text: Jstring,
) {
    let Some(s) = (unsafe { from_jstring(env, text) }) else {
        return;
    };
    let mut st = lock_ime();
    if let Some(m) = st.engine_texts.get_mut(&(handle as u64)) {
        m.enter(&s);
    }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_engineTextRecord(
    env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    recompose: Jboolean,
    compose_before: Jint,
    delete_before: Jint,
    commit: Jstring,
    preedit: Jstring,
) {
    let Some(c) = (unsafe { from_jstring(env, commit) }) else {
        return;
    };
    let Some(p) = (unsafe { from_jstring(env, preedit) }) else {
        return;
    };
    let mut st = lock_ime();
    if let Some(m) = st.engine_texts.get_mut(&(handle as u64)) {
        m.record(
            recompose != JNI_FALSE,
            compose_before,
            delete_before,
            &c,
            &p,
        );
    }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_engineTextTyped(
    env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    text: Jstring,
) {
    let s = if text.is_null() {
        None
    } else {
        match unsafe { from_jstring(env, text) } {
            Some(v) => Some(v),
            None => return,
        }
    };
    let mut st = lock_ime();
    if let Some(m) = st.engine_texts.get_mut(&(handle as u64)) {
        m.typed(s.as_deref());
    }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_engineTextPreedit(
    env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) -> Jstring {
    let s = {
        let st = lock_ime();
        st.engine_texts
            .get(&(handle as u64))
            .map(|m| m.preedit().to_owned())
            .unwrap_or_default()
    };
    unsafe { to_jstring(env, &s).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_engineTextGet(
    env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) -> Jstring {
    let s = {
        let st = lock_ime();
        st.engine_texts
            .get(&(handle as u64))
            .map(EngineTextModel::full_text)
            .unwrap_or_default()
    };
    unsafe { to_jstring(env, &s).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_engineTextShouldCapitalise(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    caps_flags_v: Jint,
) -> Jboolean {
    if caps_flags_v == 0 {
        return JNI_FALSE;
    }
    let st = lock_ime();
    let res = st
        .engine_texts
        .get(&(handle as u64))
        .is_some_and(|m| m.should_capitalise(caps_flags_v));
    to_jbool(res)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_engineTextDestroy(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) {
    let mut st = lock_ime();
    st.engine_texts.remove(&(handle as u64));
}

// ---- WaitingKeys, Language/Shift Rules & MultiTap ----

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_withoutEnglishShift(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
    user_shift: Jint,
) -> Jstring {
    let Some(s) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let out = without_english_shift(&s, decode_opt_bool(user_shift));
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_englishLetter(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
    user_shift: Jint,
    field_capital: Jboolean,
) -> Jstring {
    let Some(s) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let out = english_letter(&s, decode_opt_bool(user_shift), field_capital != JNI_FALSE);
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_endTyping(
    _env: *mut JniEnv,
    _cls: Jclass,
    lang: Jint,
    composing: Jboolean,
    undo: Jboolean,
) -> Jint {
    end_typing(lang, composing != JNI_FALSE, undo != JNI_FALSE) as Jint
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_globeTarget(
    env: *mut JniEnv,
    _cls: Jclass,
    order: JintArray,
    lang: Jint,
    quick: Jboolean,
    last: Jint,
) -> Jint {
    // SAFETY: `env` and `order` are valid JNI handles.
    unsafe {
        with_jint_array::<16, _>(env, order, |ord| {
            globe_target(ord, lang, quick != JNI_FALSE, last)
        })
    }
    .unwrap_or(lang)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_lastOther(
    _env: *mut JniEnv,
    _cls: Jclass,
    from: Jint,
    to: Jint,
    last: Jint,
) -> Jint {
    last_other(from, to, last)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_onLanguage(
    env: *mut JniEnv,
    _cls: Jclass,
    lang: Jint,
    order: JintArray,
) -> Jint {
    // SAFETY: `env` and `order` are valid JNI handles.
    unsafe { with_jint_array::<16, _>(env, order, |ord| on_language(lang, ord)) }.unwrap_or(lang)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingCreate(
    _env: *mut JniEnv,
    _cls: Jclass,
) -> Jlong {
    let mut st = lock_ime();
    let h = st.alloc_handle();
    st.waiting_queues.insert(h, WaitingQueue::new());
    h as Jlong
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingIdle(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) -> Jboolean {
    let st = lock_ime();
    to_jbool(
        st.waiting_queues
            .get(&(handle as u64))
            .is_none_or(WaitingQueue::idle),
    )
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingHasKeys(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) -> Jboolean {
    let st = lock_ime();
    to_jbool(
        st.waiting_queues
            .get(&(handle as u64))
            .is_some_and(WaitingQueue::has_keys),
    )
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingHasComposing(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) -> Jboolean {
    let st = lock_ime();
    to_jbool(
        st.waiting_queues
            .get(&(handle as u64))
            .is_some_and(WaitingQueue::has_composing),
    )
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingReading(
    env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) -> Jstring {
    let s = {
        let st = lock_ime();
        st.waiting_queues
            .get(&(handle as u64))
            .map(WaitingQueue::reading)
            .unwrap_or_default()
    };
    unsafe { to_jstring(env, &s).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingHold(
    env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    code: Jint,
    text: Jstring,
    x: Jint,
    y: Jint,
    user_shift: Jint,
    time_ms: Jlong,
    alternate: Jboolean,
    chinese_starting: Jboolean,
) -> Jboolean {
    let Some(kc) = KeyCode::from_i32(code) else {
        return JNI_FALSE;
    };
    let Some(text_s) = (unsafe { from_jstring(env, text) }) else {
        return JNI_FALSE;
    };
    let mut st = lock_ime();
    let held = st
        .waiting_queues
        .get_mut(&(handle as u64))
        .is_some_and(|q| {
            q.hold(
                WaitingKey {
                    code: kc,
                    text: text_s,
                    x,
                    y,
                    user_shift: decode_opt_bool(user_shift),
                    time_ms,
                    alternate: alternate != JNI_FALSE,
                },
                chinese_starting != JNI_FALSE,
            )
        });
    to_jbool(held)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingEnqueueAction(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    id: Jlong,
) -> Jboolean {
    let mut st = lock_ime();
    to_jbool(
        st.waiting_queues
            .get_mut(&(handle as u64))
            .is_none_or(|q| q.enqueue_action(id as u64)),
    )
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingEnqueueSwitch(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    id: Jlong,
) -> Jlong {
    let mut st = lock_ime();
    st.waiting_queues
        .get_mut(&(handle as u64))
        .and_then(|q| q.enqueue_switch(id as u64))
        .map_or(-1, |g| g as Jlong)
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingBeginSwitchFinish(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    started_gen: Jlong,
) -> Jboolean {
    let mut st = lock_ime();
    to_jbool(
        st.waiting_queues
            .get_mut(&(handle as u64))
            .is_some_and(|q| q.begin_switch_finish(started_gen as u64)),
    )
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingEndSwitchEdit(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) {
    let mut st = lock_ime();
    if let Some(q) = st.waiting_queues.get_mut(&(handle as u64)) {
        q.end_switch_edit();
    }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingCancel(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) {
    let mut st = lock_ime();
    if let Some(q) = st.waiting_queues.get_mut(&(handle as u64)) {
        q.cancel();
    }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingDrainStep(
    env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    ready: Jboolean,
) -> JbyteArray {
    let encoded = {
        let mut st = lock_ime();
        let step = st
            .waiting_queues
            .get_mut(&(handle as u64))
            .map(|q| q.pop_drain_step(ready != JNI_FALSE))
            .unwrap_or(sebtype_ime_core::waiting_keys::DrainStep::Done { fed_for_rime: 0 });
        encode_drain_step(&step)
    };
    unsafe { to_jbyte_array(env, &encoded) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingEndFeedStep(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) {
    let mut st = lock_ime();
    if let Some(q) = st.waiting_queues.get_mut(&(handle as u64)) {
        q.end_feed_step();
    }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_waitingDestroy(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) {
    let mut st = lock_ime();
    st.waiting_queues.remove(&(handle as u64));
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_multiTapCreate(
    _env: *mut JniEnv,
    _cls: Jclass,
    timeout_ms: Jlong,
) -> Jlong {
    let mut st = lock_ime();
    let h = st.alloc_handle();
    st.multi_taps
        .insert(h, NineKeyMultiTapState::new(timeout_ms));
    h as Jlong
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_multiTapTap(
    env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    digit: Jint,
    upper: Jboolean,
    now_ms: Jlong,
    include_digit: Jboolean,
    target_id: Jlong,
) -> Jstring {
    let Some(ch) = char::from_u32(digit as u32) else {
        return ptr::null_mut();
    };
    let res = {
        let mut st = lock_ime();
        st.multi_taps.get_mut(&(handle as u64)).and_then(|mt| {
            mt.tap(
                ch,
                upper != JNI_FALSE,
                now_ms,
                include_digit != JNI_FALSE,
                target_id as u64,
            )
        })
    };
    let Some((text, replace_prev)) = res else {
        return ptr::null_mut();
    };
    let mut encoded = String::with_capacity(1 + text.len());
    encoded.push(if replace_prev { 'R' } else { 'N' });
    encoded.push_str(&text);
    unsafe { to_jstring(env, &encoded).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_multiTapReset(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) {
    let mut st = lock_ime();
    if let Some(mt) = st.multi_taps.get_mut(&(handle as u64)) {
        mt.reset();
    }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_multiTapDestroy(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) {
    let mut st = lock_ime();
    st.multi_taps.remove(&(handle as u64));
}

// ---- Emoji Catalog, Lookup, Search & Recents ----

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_emojiLoadByName(
    env: *mut JniEnv,
    _cls: Jclass,
    content: Jstring,
) {
    let Some(raw) = (unsafe { from_jstring(env, content) }) else {
        return;
    };
    let index = NameIndex::parse(&raw);
    let mut st = lock_ime();
    st.emoji_by_name = Some(index);
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_emojiByNameLoaded(
    _env: *mut JniEnv,
    _cls: Jclass,
) -> Jboolean {
    let st = lock_ime();
    to_jbool(st.emoji_by_name.is_some())
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_emojiWordCandidates(
    env: *mut JniEnv,
    _cls: Jclass,
    word: Jstring,
) -> JobjectArray {
    let Some(w) = (unsafe { from_jstring(env, word) }) else {
        return ptr::null_mut();
    };
    let encoded: Option<Vec<String>> = {
        let st = lock_ime();
        st.emoji_by_name
            .as_ref()
            .map(|idx| encode_candidates(&idx.candidates_for_word(&w)))
    };
    let Some(list) = encoded else {
        return ptr::null_mut();
    };
    unsafe { to_jstring_array(env, &list) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_emojiParseByNameHandle(
    env: *mut JniEnv,
    _cls: Jclass,
    content: Jstring,
) -> Jlong {
    let Some(raw) = (unsafe { from_jstring(env, content) }) else {
        return 0;
    };
    let index = NameIndex::parse(&raw);
    let mut st = lock_ime();
    let h = st.alloc_handle();
    st.emoji_by_name_handles.insert(h, index);
    h as Jlong
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_emojiHandleWordCandidates(
    env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
    word: Jstring,
) -> JobjectArray {
    let Some(w) = (unsafe { from_jstring(env, word) }) else {
        return ptr::null_mut();
    };
    let list: Vec<String> = {
        let st = lock_ime();
        st.emoji_by_name_handles
            .get(&(handle as u64))
            .map(|idx| encode_candidates(&idx.candidates_for_word(&w)))
            .unwrap_or_default()
    };
    unsafe { to_jstring_array(env, &list) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_emojiIndexDestroy(
    _env: *mut JniEnv,
    _cls: Jclass,
    handle: Jlong,
) {
    let mut st = lock_ime();
    st.emoji_by_name_handles.remove(&(handle as u64));
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_emojiLoadCatalog(
    env: *mut JniEnv,
    _cls: Jclass,
    content: Jstring,
) -> JbyteArray {
    let Some(raw) = (unsafe { from_jstring(env, content) }) else {
        return ptr::null_mut();
    };
    let catalog = EmojiCatalog::parse(&raw);
    let encoded = catalog.encode();
    {
        let mut st = lock_ime();
        st.emoji_catalog = Some(catalog);
    }
    unsafe { to_jbyte_array(env, &encoded) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_emojiSetGlyphSupport(
    env: *mut JniEnv,
    _cls: Jclass,
    mask: JbooleanArray,
) {
    let Some(bits) = (unsafe { from_jboolean_array(env, mask) }) else {
        return;
    };
    let mut st = lock_ime();
    if let Some(cat) = st.emoji_catalog.as_mut() {
        cat.set_glyph_support(bits);
    }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_emojiTrimCatalog(
    _env: *mut JniEnv,
    _cls: Jclass,
) {
    let mut st = lock_ime();
    st.emoji_catalog = None;
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_emojiSearch(
    env: *mut JniEnv,
    _cls: Jclass,
    query: Jstring,
) -> JintArray {
    let Some(q) = (unsafe { from_jstring(env, query) }) else {
        return ptr::null_mut();
    };
    let hits: Vec<i32> = {
        let st = lock_ime();
        st.emoji_catalog
            .as_ref()
            .map(|cat| {
                cat.search_indices(&q)
                    .into_iter()
                    .map(|i| i as i32)
                    .collect()
            })
            .unwrap_or_default()
    };
    unsafe { to_jint_array(env, &hits) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_emojiSearchDirect(
    env: *mut JniEnv,
    _cls: Jclass,
    packed_keys: JbyteArray,
    query: Jstring,
) -> JintArray {
    let Some(bytes) = (unsafe { from_jbyte_array(env, packed_keys) }) else {
        return ptr::null_mut();
    };
    let Some(q) = (unsafe { from_jstring(env, query) }) else {
        return ptr::null_mut();
    };
    let Some(items) = decode_packed_keys(&bytes) else {
        return unsafe { to_jint_array(env, &[]) };
    };
    let hits: Vec<i32> = search_direct(&items, &q)
        .into_iter()
        .map(|i| i as i32)
        .collect();
    unsafe { to_jint_array(env, &hits) }
}

/// JNI entrypoint for `dev.sebb.sebtype.core.NativeIme`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and handle arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_emojiUpdateRecents(
    env: *mut JniEnv,
    _cls: Jclass,
    existing_raw: Jstring,
    emoji: Jstring,
    max: Jint,
) -> Jstring {
    let Some(existing) = (unsafe { from_jstring(env, existing_raw) }) else {
        return ptr::null_mut();
    };
    let Some(used) = (unsafe { from_jstring(env, emoji) }) else {
        return ptr::null_mut();
    };
    let out = update_recents(&existing, &used, max.max(0) as usize);
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

// ---- RegisterNatives helper for NativeIme ----

const fn m(name: &'static CStr, sig: &'static CStr, fn_ptr: *const c_void) -> JniNativeMethod {
    JniNativeMethod {
        name: name.as_ptr(),
        signature: sig.as_ptr(),
        fn_ptr,
    }
}

/// Registers all `dev.sebb.sebtype.core.NativeIme` native methods on the provided `cls`.
/// Called from `NativeIme.<clinit>` on the thread that already holds `NativeIme`'s class lock,
/// avoiding any cross-class initialization dependency with `NativeCore`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and `NativeIme` class `cls`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeIme_initNativeIme(
    env: *mut JniEnv,
    cls: Jclass,
) -> Jboolean {
    if cls.is_null() {
        return JNI_FALSE;
    }
    to_jbool(unsafe { register_native_ime_with_class(env, cls) })
}

/// Registers all `NativeIme` native methods directly on `cls` (acquiring zero global refs).
///
/// # Safety
/// `env` must be a valid `JNIEnv*` with no pending exception and `cls` must be a valid class ref.
pub(crate) unsafe fn register_native_ime_with_class(env: *mut JniEnv, cls: Jclass) -> bool {
    let methods = [
        m(
            c"parseLayout",
            c"(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)[B",
            Java_dev_sebb_sebtype_core_NativeIme_parseLayout as *const c_void,
        ),
        m(
            c"layoutGeometry",
            c"([F[I[I[FFFFFZF)[F",
            Java_dev_sebb_sebtype_core_NativeIme_layoutGeometry as *const c_void,
        ),
        m(
            c"keyTextScale",
            c"(FF)F",
            Java_dev_sebb_sebtype_core_NativeIme_keyTextScale as *const c_void,
        ),
        m(
            c"rowsHeight",
            c"([F)F",
            Java_dev_sebb_sebtype_core_NativeIme_rowsHeight as *const c_void,
        ),
        m(
            c"keysHeight",
            c"([FFF)F",
            Java_dev_sebb_sebtype_core_NativeIme_keysHeight as *const c_void,
        ),
        m(
            c"pageRowHeight",
            c"([FFF)F",
            Java_dev_sebb_sebtype_core_NativeIme_pageRowHeight as *const c_void,
        ),
        m(
            c"keyFace",
            c"(FFFFFF)[F",
            Java_dev_sebb_sebtype_core_NativeIme_keyFace as *const c_void,
        ),
        m(
            c"keycapRoom",
            c"(FFFF)F",
            Java_dev_sebb_sebtype_core_NativeIme_keycapRoom as *const c_void,
        ),
        m(
            c"letterFittedSize",
            c"(FFF)F",
            Java_dev_sebb_sebtype_core_NativeIme_letterFittedSize as *const c_void,
        ),
        m(
            c"keyAt",
            c"([FFFF)I",
            Java_dev_sebb_sebtype_core_NativeIme_keyAt as *const c_void,
        ),
        m(
            c"slides",
            c"(IFFFFIFFF)Z",
            Java_dev_sebb_sebtype_core_NativeIme_slides as *const c_void,
        ),
        m(
            c"slidTo",
            c"([I[FIFFFF)I",
            Java_dev_sebb_sebtype_core_NativeIme_slidTo as *const c_void,
        ),
        m(
            c"panelCells",
            c"(IFFFFFFFFZFF)[F",
            Java_dev_sebb_sebtype_core_NativeIme_panelCells as *const c_void,
        ),
        m(
            c"listRow",
            c"([FFFFFFFF)I",
            Java_dev_sebb_sebtype_core_NativeIme_listRow as *const c_void,
        ),
        m(
            c"globePick",
            c"([II)I",
            Java_dev_sebb_sebtype_core_NativeIme_globePick as *const c_void,
        ),
        m(
            c"rollAction",
            c"(IZ)I",
            Java_dev_sebb_sebtype_core_NativeIme_rollAction as *const c_void,
        ),
        m(
            c"classifyField",
            c"(IIZ)J",
            Java_dev_sebb_sebtype_core_NativeIme_classifyField as *const c_void,
        ),
        m(
            c"capsFlags",
            c"(I)I",
            Java_dev_sebb_sebtype_core_NativeIme_capsFlags as *const c_void,
        ),
        m(
            c"shouldCapitalise",
            c"(Ljava/lang/String;IIZ)Z",
            Java_dev_sebb_sebtype_core_NativeIme_shouldCapitalise as *const c_void,
        ),
        m(
            c"isNonSentencePeriod",
            c"(Ljava/lang/String;IZ)Z",
            Java_dev_sebb_sebtype_core_NativeIme_isNonSentencePeriod as *const c_void,
        ),
        m(
            c"isOnlyCapsPrefix",
            c"(Ljava/lang/String;)Z",
            Java_dev_sebb_sebtype_core_NativeIme_isOnlyCapsPrefix as *const c_void,
        ),
        m(
            c"keysCreate",
            c"()J",
            Java_dev_sebb_sebtype_core_NativeIme_keysCreate as *const c_void,
        ),
        m(
            c"keysAsk",
            c"(J)I",
            Java_dev_sebb_sebtype_core_NativeIme_keysAsk as *const c_void,
        ),
        m(
            c"keysFresh",
            c"(JI)Z",
            Java_dev_sebb_sebtype_core_NativeIme_keysFresh as *const c_void,
        ),
        m(
            c"keysPush",
            c"(J)J",
            Java_dev_sebb_sebtype_core_NativeIme_keysPush as *const c_void,
        ),
        m(
            c"keysDone",
            c"(JJ)V",
            Java_dev_sebb_sebtype_core_NativeIme_keysDone as *const c_void,
        ),
        m(
            c"keysReread",
            c"(J)[J",
            Java_dev_sebb_sebtype_core_NativeIme_keysReread as *const c_void,
        ),
        m(
            c"keysForget",
            c"(J)V",
            Java_dev_sebb_sebtype_core_NativeIme_keysForget as *const c_void,
        ),
        m(
            c"keysDestroy",
            c"(J)V",
            Java_dev_sebb_sebtype_core_NativeIme_keysDestroy as *const c_void,
        ),
        m(
            c"engineTextCreate",
            c"()J",
            Java_dev_sebb_sebtype_core_NativeIme_engineTextCreate as *const c_void,
        ),
        m(
            c"engineTextRead",
            c"(JLjava/lang/String;)V",
            Java_dev_sebb_sebtype_core_NativeIme_engineTextRead as *const c_void,
        ),
        m(
            c"engineTextEnter",
            c"(JLjava/lang/String;)V",
            Java_dev_sebb_sebtype_core_NativeIme_engineTextEnter as *const c_void,
        ),
        m(
            c"engineTextRecord",
            c"(JZIILjava/lang/String;Ljava/lang/String;)V",
            Java_dev_sebb_sebtype_core_NativeIme_engineTextRecord as *const c_void,
        ),
        m(
            c"engineTextTyped",
            c"(JLjava/lang/String;)V",
            Java_dev_sebb_sebtype_core_NativeIme_engineTextTyped as *const c_void,
        ),
        m(
            c"engineTextPreedit",
            c"(J)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeIme_engineTextPreedit as *const c_void,
        ),
        m(
            c"engineTextGet",
            c"(J)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeIme_engineTextGet as *const c_void,
        ),
        m(
            c"engineTextShouldCapitalise",
            c"(JI)Z",
            Java_dev_sebb_sebtype_core_NativeIme_engineTextShouldCapitalise as *const c_void,
        ),
        m(
            c"engineTextDestroy",
            c"(J)V",
            Java_dev_sebb_sebtype_core_NativeIme_engineTextDestroy as *const c_void,
        ),
        m(
            c"withoutEnglishShift",
            c"(Ljava/lang/String;I)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeIme_withoutEnglishShift as *const c_void,
        ),
        m(
            c"englishLetter",
            c"(Ljava/lang/String;IZ)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeIme_englishLetter as *const c_void,
        ),
        m(
            c"endTyping",
            c"(IZZ)I",
            Java_dev_sebb_sebtype_core_NativeIme_endTyping as *const c_void,
        ),
        m(
            c"globeTarget",
            c"([IIZI)I",
            Java_dev_sebb_sebtype_core_NativeIme_globeTarget as *const c_void,
        ),
        m(
            c"lastOther",
            c"(III)I",
            Java_dev_sebb_sebtype_core_NativeIme_lastOther as *const c_void,
        ),
        m(
            c"onLanguage",
            c"(I[I)I",
            Java_dev_sebb_sebtype_core_NativeIme_onLanguage as *const c_void,
        ),
        m(
            c"waitingCreate",
            c"()J",
            Java_dev_sebb_sebtype_core_NativeIme_waitingCreate as *const c_void,
        ),
        m(
            c"waitingIdle",
            c"(J)Z",
            Java_dev_sebb_sebtype_core_NativeIme_waitingIdle as *const c_void,
        ),
        m(
            c"waitingHasKeys",
            c"(J)Z",
            Java_dev_sebb_sebtype_core_NativeIme_waitingHasKeys as *const c_void,
        ),
        m(
            c"waitingHasComposing",
            c"(J)Z",
            Java_dev_sebb_sebtype_core_NativeIme_waitingHasComposing as *const c_void,
        ),
        m(
            c"waitingReading",
            c"(J)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeIme_waitingReading as *const c_void,
        ),
        m(
            c"waitingHold",
            c"(JILjava/lang/String;IIIJZZ)Z",
            Java_dev_sebb_sebtype_core_NativeIme_waitingHold as *const c_void,
        ),
        m(
            c"waitingEnqueueAction",
            c"(JJ)Z",
            Java_dev_sebb_sebtype_core_NativeIme_waitingEnqueueAction as *const c_void,
        ),
        m(
            c"waitingEnqueueSwitch",
            c"(JJ)J",
            Java_dev_sebb_sebtype_core_NativeIme_waitingEnqueueSwitch as *const c_void,
        ),
        m(
            c"waitingBeginSwitchFinish",
            c"(JJ)Z",
            Java_dev_sebb_sebtype_core_NativeIme_waitingBeginSwitchFinish as *const c_void,
        ),
        m(
            c"waitingEndSwitchEdit",
            c"(J)V",
            Java_dev_sebb_sebtype_core_NativeIme_waitingEndSwitchEdit as *const c_void,
        ),
        m(
            c"waitingCancel",
            c"(J)V",
            Java_dev_sebb_sebtype_core_NativeIme_waitingCancel as *const c_void,
        ),
        m(
            c"waitingDrainStep",
            c"(JZ)[B",
            Java_dev_sebb_sebtype_core_NativeIme_waitingDrainStep as *const c_void,
        ),
        m(
            c"waitingEndFeedStep",
            c"(J)V",
            Java_dev_sebb_sebtype_core_NativeIme_waitingEndFeedStep as *const c_void,
        ),
        m(
            c"waitingDestroy",
            c"(J)V",
            Java_dev_sebb_sebtype_core_NativeIme_waitingDestroy as *const c_void,
        ),
        m(
            c"multiTapCreate",
            c"(J)J",
            Java_dev_sebb_sebtype_core_NativeIme_multiTapCreate as *const c_void,
        ),
        m(
            c"multiTapTap",
            c"(JIZJZJ)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeIme_multiTapTap as *const c_void,
        ),
        m(
            c"multiTapReset",
            c"(J)V",
            Java_dev_sebb_sebtype_core_NativeIme_multiTapReset as *const c_void,
        ),
        m(
            c"multiTapDestroy",
            c"(J)V",
            Java_dev_sebb_sebtype_core_NativeIme_multiTapDestroy as *const c_void,
        ),
        m(
            c"emojiLoadByName",
            c"(Ljava/lang/String;)V",
            Java_dev_sebb_sebtype_core_NativeIme_emojiLoadByName as *const c_void,
        ),
        m(
            c"emojiByNameLoaded",
            c"()Z",
            Java_dev_sebb_sebtype_core_NativeIme_emojiByNameLoaded as *const c_void,
        ),
        m(
            c"emojiWordCandidates",
            c"(Ljava/lang/String;)[Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeIme_emojiWordCandidates as *const c_void,
        ),
        m(
            c"emojiParseByNameHandle",
            c"(Ljava/lang/String;)J",
            Java_dev_sebb_sebtype_core_NativeIme_emojiParseByNameHandle as *const c_void,
        ),
        m(
            c"emojiHandleWordCandidates",
            c"(JLjava/lang/String;)[Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeIme_emojiHandleWordCandidates as *const c_void,
        ),
        m(
            c"emojiIndexDestroy",
            c"(J)V",
            Java_dev_sebb_sebtype_core_NativeIme_emojiIndexDestroy as *const c_void,
        ),
        m(
            c"emojiLoadCatalog",
            c"(Ljava/lang/String;)[B",
            Java_dev_sebb_sebtype_core_NativeIme_emojiLoadCatalog as *const c_void,
        ),
        m(
            c"emojiSetGlyphSupport",
            c"([Z)V",
            Java_dev_sebb_sebtype_core_NativeIme_emojiSetGlyphSupport as *const c_void,
        ),
        m(
            c"emojiTrimCatalog",
            c"()V",
            Java_dev_sebb_sebtype_core_NativeIme_emojiTrimCatalog as *const c_void,
        ),
        m(
            c"emojiSearch",
            c"(Ljava/lang/String;)[I",
            Java_dev_sebb_sebtype_core_NativeIme_emojiSearch as *const c_void,
        ),
        m(
            c"emojiSearchDirect",
            c"([BLjava/lang/String;)[I",
            Java_dev_sebb_sebtype_core_NativeIme_emojiSearchDirect as *const c_void,
        ),
        m(
            c"emojiUpdateRecents",
            c"(Ljava/lang/String;Ljava/lang/String;I)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeIme_emojiUpdateRecents as *const c_void,
        ),
    ];

    unsafe {
        let fns = &*(*env).functions;
        (fns.register_natives)(env, cls, methods.as_ptr(), methods.len() as Jint) == JNI_OK
            && !jni_has_exception(env)
    }
}
