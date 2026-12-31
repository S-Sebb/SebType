//! Exception-safe JNI marshaling helpers converting between Java primitives/objects
//! and SebType Rust types (`NativeState`, `PersonalWord`, `Layout`, enums, UTF-16 strings).

use std::ptr;

use sebtype_core::{Candidate, Core, Field, KeyRect, Keys, Lang, Layout, PersonalWord};

use crate::env::{try_base_vm_handles, BaseVmHandles, LocalRef};
use crate::jni_sys::{
    JValue, Jboolean, JbooleanArray, Jbyte, JbyteArray, Jclass, Jfloat, JfloatArray, Jint,
    JintArray, Jlong, JlongArray, JniEnv, Jobject, JobjectArray, Jsize, Jstring, JNI_FALSE,
    JNI_TRUE,
};
use crate::state::{INITIAL_CANDIDATES, MAX_CANDIDATES};
use crate::utf::{preedit_cursor_utf16, utf16_to_string, utf8_eq_utf16, with_utf16};

#[inline]
pub(crate) const fn decode_lang(id: Jint) -> Lang {
    match id {
        1 => Lang::Chinese,
        2 => Lang::Japanese,
        3 => Lang::Wubi,
        _ => Lang::English,
    }
}

#[inline]
pub(crate) const fn decode_field(id: Jint) -> Field {
    match id {
        1 => Field::Plain,
        2 => Field::Number,
        3 => Field::Phone,
        4 => Field::Password,
        _ => Field::Text,
    }
}

#[inline]
pub(crate) const fn decode_keys(id: Jint) -> Keys {
    match id {
        1 => Keys::Letters,
        2 => Keys::Symbols,
        3 => Keys::NineKey,
        _ => Keys::Kana,
    }
}

/// Returns `true` if a Java exception is currently pending on `env`.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` for the current thread.
#[inline]
pub(crate) unsafe fn jni_has_exception(env: *mut JniEnv) -> bool {
    // SAFETY: Caller guarantees `env` is a valid `JNIEnv*` with a valid vtable pointer.
    unsafe {
        let fns = &*(*env).functions;
        (fns.exception_check)(env) != JNI_FALSE
    }
}

/// Converts a JNI string to a Rust `String`. Returns `None` if a Java exception became pending
/// (e.g. `OutOfMemoryError` from `GetStringChars`), preserving the pending exception for the JVM.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` for the current thread and `s` must be null or a valid `jstring`.
pub(crate) unsafe fn from_jstring(env: *mut JniEnv, s: Jstring) -> Option<String> {
    if s.is_null() {
        return Some(String::new());
    }
    // SAFETY: `env` and non-null `s` are valid JNI handles per caller contract; `chars` is always
    // released before returning if non-null.
    unsafe {
        let fns = &*(*env).functions;
        let len = (fns.get_string_length)(env, s);
        if jni_has_exception(env) {
            return None;
        }
        if len <= 0 {
            return Some(String::new());
        }
        let chars = (fns.get_string_chars)(env, s, ptr::null_mut());
        if chars.is_null() || jni_has_exception(env) {
            if !chars.is_null() {
                (fns.release_string_chars)(env, s, chars);
            }
            return None;
        }
        let slice = std::slice::from_raw_parts(chars, len as usize);
        let out = utf16_to_string(slice);
        (fns.release_string_chars)(env, s, chars);
        Some(out)
    }
}

/// Borrows a JNI string's UTF-16 code units without allocating or converting to UTF-8,
/// invoking `f` and always calling `ReleaseStringChars`. Returns `None` on pending exception.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` for the current thread and `s` must be null or a valid `jstring`.
pub(crate) unsafe fn with_jstring_utf16<R>(
    env: *mut JniEnv,
    s: Jstring,
    f: impl FnOnce(&[u16]) -> R,
) -> Option<R> {
    if s.is_null() {
        return Some(f(&[]));
    }
    // SAFETY: `env` and non-null `s` are valid JNI handles per caller contract; `chars` is always
    // released before returning if non-null.
    unsafe {
        let fns = &*(*env).functions;
        let len = (fns.get_string_length)(env, s);
        if jni_has_exception(env) {
            return None;
        }
        if len <= 0 {
            return Some(f(&[]));
        }
        let chars = (fns.get_string_chars)(env, s, ptr::null_mut());
        if chars.is_null() || jni_has_exception(env) {
            if !chars.is_null() {
                (fns.release_string_chars)(env, s, chars);
            }
            return None;
        }
        let slice = std::slice::from_raw_parts(chars, len as usize);
        let out = f(slice);
        (fns.release_string_chars)(env, s, chars);
        Some(out)
    }
}

/// Zero-allocation exact UTF-16 equality check; returns `None` if a Java exception became pending.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` for the current thread and `js` must be null or a valid `jstring`.
pub(crate) unsafe fn jstring_matches(
    env: *mut JniEnv,
    js: Jstring,
    expected: &str,
) -> Option<bool> {
    if js.is_null() {
        return Some(false);
    }
    // SAFETY: `env` and non-null `js` are valid JNI handles per caller contract; `chars` is
    // always released before returning if non-null.
    unsafe {
        let fns = &*(*env).functions;
        let len = (fns.get_string_length)(env, js);
        if jni_has_exception(env) {
            return None;
        }
        if len < 0 {
            return Some(false);
        }
        if len == 0 {
            return Some(expected.is_empty());
        }
        let chars = (fns.get_string_chars)(env, js, ptr::null_mut());
        if chars.is_null() || jni_has_exception(env) {
            if !chars.is_null() {
                (fns.release_string_chars)(env, js, chars);
            }
            return None;
        }
        let slice = std::slice::from_raw_parts(chars, len as usize);
        let eq = utf8_eq_utf16(expected, slice);
        (fns.release_string_chars)(env, js, chars);
        Some(eq)
    }
}

/// Allocates a Java `String` wrapped in a [`LocalRef`] guard. Returns `None` on OOM / pending
/// exception, preserving the exception and leaking no local refs.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` for the current thread with no pending exception.
pub(crate) unsafe fn to_jstring_ref(env: *mut JniEnv, s: &str) -> Option<LocalRef> {
    // SAFETY: `env` is valid and `with_utf16` passes a valid UTF-16 slice pointer and length.
    unsafe {
        let fns = &*(*env).functions;
        let js = with_utf16(s, |u16s| {
            (fns.new_string)(env, u16s.as_ptr(), u16s.len() as Jsize)
        });
        let local = LocalRef::from_raw(env, js)?;
        if jni_has_exception(env) {
            return None;
        }
        Some(local)
    }
}

/// Allocates a raw Java `String` for returning directly across JNI. Returns `None` on OOM / pending
/// exception, preserving the exception.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` for the current thread with no pending exception.
pub(crate) unsafe fn to_jstring(env: *mut JniEnv, s: &str) -> Option<Jstring> {
    // SAFETY: Delegated to `to_jstring_ref` under the same preconditions.
    unsafe { to_jstring_ref(env, s).map(LocalRef::into_raw) }
}

/// Allocates and fills a `String[]` wrapped in a [`LocalRef`], bailing out immediately on null or
/// pending exception with zero local-ref leaks and no subsequent throwing JNI calls.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` for the current thread and `string_class` must be a valid
/// `java/lang/String` class reference.
pub(crate) unsafe fn to_jstring_array_ref<'a, I>(
    env: *mut JniEnv,
    len: usize,
    items: I,
    string_class: Jclass,
) -> Option<LocalRef>
where
    I: IntoIterator<Item = &'a str>,
{
    // SAFETY: `env` and `string_class` are valid JNI handles; `LocalRef` guarantees any
    // intermediate local refs are released on early exit.
    unsafe {
        let fns = &*(*env).functions;
        let raw_out = (fns.new_object_array)(env, len as Jsize, string_class, ptr::null_mut());
        let out = LocalRef::from_raw(env, raw_out)?;
        if jni_has_exception(env) {
            return None;
        }
        for (i, item) in items.into_iter().take(len).enumerate() {
            let js = to_jstring_ref(env, item)?;
            (fns.set_object_array_element)(env, out.as_raw(), i as Jsize, js.as_raw());
            drop(js);
            if jni_has_exception(env) {
                return None;
            }
        }
        Some(out)
    }
}

/// Allocates and fills a raw `String[]` for returning across JNI.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` and `string_class` a valid `java/lang/String` class reference.
pub(crate) unsafe fn to_jstring_array_with_class<'a, I>(
    env: *mut JniEnv,
    len: usize,
    items: I,
    string_class: Jclass,
) -> JobjectArray
where
    I: IntoIterator<Item = &'a str>,
{
    // SAFETY: Delegated to `to_jstring_array_ref` under the same preconditions.
    unsafe {
        to_jstring_array_ref(env, len, items, string_class)
            .map_or(ptr::null_mut(), LocalRef::into_raw)
    }
}

/// Allocates and fills a raw `String[]` using the cached `java/lang/String` global ref.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` for the current thread.
pub(crate) unsafe fn to_jstring_array(env: *mut JniEnv, list: &[String]) -> JobjectArray {
    let Some(handles) = try_base_vm_handles() else {
        return ptr::null_mut();
    };
    // SAFETY: `handles.string_class` is a live global ref to `java/lang/String`.
    unsafe {
        to_jstring_array_with_class(
            env,
            list.len(),
            list.iter().map(String::as_str),
            handles.string_class,
        )
    }
}

/// Extracts parallel `(words, frequencies, shortcuts)` arrays safely, clamping to each array's
/// actual length before indexing and bailing out immediately if any JNI exception becomes pending.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` and each non-null array must match its declared JNI array type.
pub(crate) unsafe fn extract_english_options(
    env: *mut JniEnv,
    words: JobjectArray,
    frequencies: JintArray,
    shortcuts: JobjectArray,
) -> Option<Vec<PersonalWord>> {
    if words.is_null() {
        return Some(Vec::new());
    }
    // SAFETY: `env` and all non-null array arguments are valid JNI references per caller contract;
    // every array access is bounds-clamped to its actual `GetArrayLength`.
    unsafe {
        let fns = &*(*env).functions;
        let words_len = (fns.get_array_length)(env, words);
        if jni_has_exception(env) {
            return None;
        }
        let n = words_len.max(0) as usize;
        if n == 0 {
            return Some(Vec::new());
        }

        let freq_len = if frequencies.is_null() {
            0
        } else {
            let l = (fns.get_array_length)(env, frequencies);
            if jni_has_exception(env) {
                return None;
            }
            l.max(0) as usize
        };
        let sc_len = if shortcuts.is_null() {
            0
        } else {
            let l = (fns.get_array_length)(env, shortcuts);
            if jni_has_exception(env) {
                return None;
            }
            l.max(0) as usize
        };

        let mut freqs = vec![0 as Jint; n];
        let copy_freqs = n.min(freq_len);
        if copy_freqs > 0 {
            (fns.get_int_array_region)(
                env,
                frequencies,
                0,
                copy_freqs as Jsize,
                freqs.as_mut_ptr(),
            );
            if jni_has_exception(env) {
                return None;
            }
        }

        let mut list = Vec::with_capacity(n);
        for (i, &frequency) in freqs.iter().enumerate() {
            let w_raw = (fns.get_object_array_element)(env, words, i as Jsize);
            let w_ref = LocalRef::from_raw(env, w_raw);
            if jni_has_exception(env) {
                return None;
            }
            let word = from_jstring(
                env,
                w_ref.as_ref().map_or(ptr::null_mut(), LocalRef::as_raw),
            )?;
            drop(w_ref);

            let shortcut = if i < sc_len {
                let sc_raw = (fns.get_object_array_element)(env, shortcuts, i as Jsize);
                let sc_ref = LocalRef::from_raw(env, sc_raw);
                if jni_has_exception(env) {
                    return None;
                }
                from_jstring(
                    env,
                    sc_ref.as_ref().map_or(ptr::null_mut(), LocalRef::as_raw),
                )?
            } else {
                String::new()
            };

            list.push(PersonalWord {
                word,
                frequency,
                shortcut,
            });
        }
        Some(list)
    }
}

/// Extracts a packed `[code, x, y, width, height, ...]` integer key geometry array into a [`Layout`].
/// Returns `None` if a Java exception became pending.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` and `keys` must be null or a valid `jintArray`.
pub(crate) unsafe fn extract_layout(
    env: *mut JniEnv,
    width: Jint,
    height: Jint,
    keys: JintArray,
) -> Option<Layout> {
    // SAFETY: `env` and non-null `keys` are valid JNI handles; `raw` is sized to exact array len.
    let raw = unsafe {
        let fns = &*(*env).functions;
        let n = if keys.is_null() {
            0
        } else {
            let len = (fns.get_array_length)(env, keys);
            if jni_has_exception(env) {
                return None;
            }
            len.max(0) as usize
        };
        let mut raw = vec![0 as Jint; n];
        if n > 0 {
            (fns.get_int_array_region)(env, keys, 0, n as Jsize, raw.as_mut_ptr());
            if jni_has_exception(env) {
                return None;
            }
        }
        raw
    };

    let rects = raw
        .as_chunks::<5>()
        .0
        .iter()
        .map(|chunk| KeyRect {
            code: chunk[0] as u32,
            x: chunk[1],
            y: chunk[2],
            width: chunk[3],
            height: chunk[4],
        })
        .collect();

    Some(Layout {
        width,
        height,
        keys: rects,
    })
}

/// Both snapshots use the same slice for all three arrays, including the initial 32-item cap.
/// # Safety
/// The current thread owns `env` and `h` contains valid JVM handles.
unsafe fn candidate_arrays(
    env: *mut JniEnv,
    candidates: &[Candidate],
    h: &BaseVmHandles,
) -> Option<[LocalRef; 3]> {
    // SAFETY: valid handles per caller, with each local guarded before the next JNI call.
    unsafe {
        let n = candidates.len();
        let labels = to_jstring_array_ref(
            env,
            n,
            candidates.iter().map(|c| c.text.as_str()),
            h.string_class,
        )?;
        let comments = to_jstring_array_ref(
            env,
            n,
            candidates.iter().map(|c| c.comment.as_str()),
            h.string_class,
        )?;
        let fns = &*(*env).functions;
        let learned = LocalRef::from_raw(env, (fns.new_boolean_array)(env, n as Jsize))?;
        if jni_has_exception(env) {
            return None;
        }
        if n > 0 {
            let mut stack = [JNI_FALSE; MAX_CANDIDATES as usize];
            let mut heap;
            let flags = if n <= stack.len() {
                &mut stack[..n]
            } else {
                heap = vec![JNI_FALSE; n];
                &mut heap[..]
            };
            for (flag, candidate) in flags.iter_mut().zip(candidates) {
                *flag = Jboolean::from(candidate.learned);
            }
            (fns.set_boolean_array_region)(env, learned.as_raw(), 0, n as Jsize, flags.as_ptr());
            if jni_has_exception(env) {
                return None;
            }
        }
        Some([labels, comments, learned])
    }
}

/// # Safety
/// The current thread owns `env` and `h` contains valid JVM handles.
pub(crate) unsafe fn build_candidate_page(
    env: *mut JniEnv,
    candidates: &[Candidate],
    h: &BaseVmHandles,
) -> Jobject {
    // SAFETY: constructor and arguments match NativeCandidatePage; arrays remain live until return.
    unsafe {
        let Some(arrays) = candidate_arrays(env, candidates, h) else {
            return ptr::null_mut();
        };
        let args = arrays.each_ref().map(|a| JValue::obj(a.as_raw()));
        let raw = ((*(*env).functions).new_object_a)(env, h.page_class, h.page_init, args.as_ptr());
        let result = LocalRef::from_raw(env, raw);
        if jni_has_exception(env) {
            return ptr::null_mut();
        }
        result.map_or(ptr::null_mut(), LocalRef::into_raw)
    }
}

/// Builds a `dev.sebb.sebtype.core.NativeState` object from the current [`Core`] snapshot.
/// Returns null on OOM / pending Java exception, leaving all intermediate local refs released.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` for the current thread and `h` must contain valid JNI global
/// class refs and constructor ID for `NativeState`.
pub(crate) unsafe fn build_state_with_handles(
    env: *mut JniEnv,
    core: &mut Core,
    taken: bool,
    h: &BaseVmHandles,
) -> Jobject {
    let commit = core.take_commit();
    let edit = core.take_edit();
    let preedit = core.preedit();
    let seg_count = preedit.segments.len();
    let cursor = preedit_cursor_utf16(&preedit.segments, preedit.cursor);

    let all_cands = core.candidates(INITIAL_CANDIDATES + 1);
    let has_more = (all_cands.len() as i32) > INITIAL_CANDIDATES;
    let cand_count = all_cands.len().min(INITIAL_CANDIDATES as usize);
    let prefixes = core.syllable_prefixes();
    let lang = core.language();
    let list_held = core
        .running(lang)
        .map(|e| e.list_held().as_millis().min(i32::MAX as u128) as i32)
        .unwrap_or(0);
    let selected = core.highlighted();

    // SAFETY: `env` and `h` handles are valid per caller contract. All intermediate JNI objects
    // are held in `LocalRef` guards so any failure path releases them without leaking.
    unsafe {
        let fns = &*(*env).functions;

        let Some(jsegments) = to_jstring_array_ref(
            env,
            seg_count,
            preedit.segments.iter().map(|s| s.text.as_str()),
            h.string_class,
        ) else {
            return ptr::null_mut();
        };

        let raw_hl = (fns.new_boolean_array)(env, seg_count as Jsize);
        let Some(jhighlighted) = LocalRef::from_raw(env, raw_hl) else {
            return ptr::null_mut();
        };
        if jni_has_exception(env) {
            return ptr::null_mut();
        }
        if seg_count > 0 {
            let mut hl_stack = [JNI_FALSE; 32];
            let mut hl_heap: Vec<Jboolean> = Vec::new();
            let hl_slice: &mut [Jboolean] = if seg_count <= hl_stack.len() {
                &mut hl_stack[..seg_count]
            } else {
                hl_heap.resize(seg_count, JNI_FALSE);
                &mut hl_heap
            };
            for (dst, seg) in hl_slice.iter_mut().zip(&preedit.segments) {
                *dst = if seg.highlight { JNI_TRUE } else { JNI_FALSE };
            }
            (fns.set_boolean_array_region)(
                env,
                jhighlighted.as_raw(),
                0,
                seg_count as Jsize,
                hl_slice.as_ptr(),
            );
            if jni_has_exception(env) {
                return ptr::null_mut();
            }
        }

        let Some([jcands, comments, learned]) = candidate_arrays(env, &all_cands[..cand_count], h)
        else {
            return ptr::null_mut();
        };

        let Some(jcommit) = to_jstring_ref(env, &commit) else {
            return ptr::null_mut();
        };

        let Some(jprefixes) = to_jstring_array_ref(
            env,
            prefixes.len(),
            prefixes.iter().map(String::as_str),
            h.string_class,
        ) else {
            return ptr::null_mut();
        };

        let args: [JValue; 18] = [
            JValue::bool(taken),
            JValue::obj(jcommit.as_raw()),
            JValue::int(edit.delete_before),
            JValue::int(edit.delete_after),
            JValue::int(edit.cursor),
            JValue::bool(edit.recompose),
            JValue::int(edit.compose_before),
            JValue::int(edit.compose_after),
            JValue::obj(jsegments.as_raw()),
            JValue::obj(jhighlighted.as_raw()),
            JValue::int(cursor),
            JValue::obj(jcands.as_raw()),
            JValue::int(selected),
            JValue::int(list_held),
            JValue::obj(jprefixes.as_raw()),
            JValue::bool(has_more),
            JValue::obj(comments.as_raw()),
            JValue::obj(learned.as_raw()),
        ];

        let raw_obj = (fns.new_object_a)(
            env,
            h.native_state_class,
            h.native_state_init,
            args.as_ptr(),
        );
        // Drop intermediate local refs explicitly before checking the returned object.
        drop(jprefixes);
        drop(jcommit);
        drop(learned);
        drop(comments);
        drop(jcands);
        drop(jhighlighted);
        drop(jsegments);

        let Some(obj) = LocalRef::from_raw(env, raw_obj) else {
            return ptr::null_mut();
        };
        if jni_has_exception(env) {
            return ptr::null_mut();
        }
        obj.into_raw()
    }
}

/// Builds a `NativeState` object using the process-global cached [`BaseVmHandles`].
///
/// # Safety
/// `env` must be a valid `JNIEnv*` for the current thread.
pub(crate) unsafe fn build_state(env: *mut JniEnv, core: &mut Core, taken: bool) -> Jobject {
    let Some(handles) = try_base_vm_handles() else {
        return ptr::null_mut();
    };
    // SAFETY: `handles` holds valid process-global class refs and constructor IDs.
    unsafe { build_state_with_handles(env, core, taken, handles) }
}

/// Reads a Java `int[]` into a stack buffer of size `N` (falling back to heap only if `len > N`)
/// and passes the borrowed slice to `f`, avoiding heap allocations on IME touch/layout hot paths.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` and `arr` must be null or a valid `jintArray`.
pub(crate) unsafe fn with_jint_array<const N: usize, R>(
    env: *mut JniEnv,
    arr: JintArray,
    f: impl FnOnce(&[i32]) -> R,
) -> Option<R> {
    if arr.is_null() {
        return Some(f(&[]));
    }
    // SAFETY: `env` and non-null `arr` are valid JNI references per caller contract; `stack` (for
    // `n <= N`) or `heap` (for `n > N`) is sized to at least `n` elements before `GetIntArrayRegion`.
    unsafe {
        let fns = &*(*env).functions;
        let len = (fns.get_array_length)(env, arr);
        if jni_has_exception(env) {
            return None;
        }
        let n = len.max(0) as usize;
        if n == 0 {
            return Some(f(&[]));
        }
        if n <= N {
            let mut stack = [0 as Jint; N];
            (fns.get_int_array_region)(env, arr, 0, n as Jsize, stack.as_mut_ptr());
            if jni_has_exception(env) {
                return None;
            }
            Some(f(&stack[..n]))
        } else {
            let mut heap = vec![0 as Jint; n];
            (fns.get_int_array_region)(env, arr, 0, n as Jsize, heap.as_mut_ptr());
            if jni_has_exception(env) {
                return None;
            }
            Some(f(&heap))
        }
    }
}

/// Reads a Java `float[]` into a stack buffer of size `N` (falling back to heap only if `len > N`)
/// and passes the borrowed slice to `f`, avoiding heap allocations on IME touch/layout hot paths.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` and `arr` must be null or a valid `jfloatArray`.
pub(crate) unsafe fn with_jfloat_array<const N: usize, R>(
    env: *mut JniEnv,
    arr: JfloatArray,
    f: impl FnOnce(&[f32]) -> R,
) -> Option<R> {
    if arr.is_null() {
        return Some(f(&[]));
    }
    // SAFETY: `env` and non-null `arr` are valid JNI references per caller contract; `stack` (for
    // `n <= N`) or `heap` (for `n > N`) is sized to at least `n` elements before `GetFloatArrayRegion`.
    unsafe {
        let fns = &*(*env).functions;
        let len = (fns.get_array_length)(env, arr);
        if jni_has_exception(env) {
            return None;
        }
        let n = len.max(0) as usize;
        if n == 0 {
            return Some(f(&[]));
        }
        if n <= N {
            let mut stack = [0.0 as Jfloat; N];
            (fns.get_float_array_region)(env, arr, 0, n as Jsize, stack.as_mut_ptr());
            if jni_has_exception(env) {
                return None;
            }
            Some(f(&stack[..n]))
        } else {
            let mut heap = vec![0.0 as Jfloat; n];
            (fns.get_float_array_region)(env, arr, 0, n as Jsize, heap.as_mut_ptr());
            if jni_has_exception(env) {
                return None;
            }
            Some(f(&heap))
        }
    }
}

/// Reads a Java `byte[]` into a `Vec<u8>`. Returns `None` if a Java exception became pending.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` and `arr` must be null or a valid `jbyteArray`.
pub(crate) unsafe fn from_jbyte_array(env: *mut JniEnv, arr: JbyteArray) -> Option<Vec<u8>> {
    if arr.is_null() {
        return Some(Vec::new());
    }
    // SAFETY: `env` and non-null `arr` are valid JNI handles; `out` is sized to exact array len.
    unsafe {
        let fns = &*(*env).functions;
        let len = (fns.get_array_length)(env, arr);
        if jni_has_exception(env) {
            return None;
        }
        let n = len.max(0) as usize;
        let mut out = vec![0u8; n];
        if n > 0 {
            (fns.get_byte_array_region)(env, arr, 0, n as Jsize, out.as_mut_ptr() as *mut Jbyte);
            if jni_has_exception(env) {
                return None;
            }
        }
        Some(out)
    }
}

/// Allocates a Java `byte[]` from a Rust byte slice. Returns null on OOM / pending exception.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` with no pending exception.
pub(crate) unsafe fn to_jbyte_array(env: *mut JniEnv, data: &[u8]) -> JbyteArray {
    // SAFETY: `env` is a valid `JNIEnv*` and `LocalRef` releases `raw` on any early error exit.
    unsafe {
        let fns = &*(*env).functions;
        let raw = (fns.new_byte_array)(env, data.len() as Jsize);
        let Some(local) = LocalRef::from_raw(env, raw) else {
            return ptr::null_mut();
        };
        if jni_has_exception(env) {
            return ptr::null_mut();
        }
        if !data.is_empty() {
            (fns.set_byte_array_region)(
                env,
                local.as_raw(),
                0,
                data.len() as Jsize,
                data.as_ptr() as *const Jbyte,
            );
            if jni_has_exception(env) {
                return ptr::null_mut();
            }
        }
        local.into_raw()
    }
}

/// Reads a Java `boolean[]` into a `Vec<bool>`. Returns `None` if a Java exception became pending.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` and `arr` must be null or a valid `jbooleanArray`.
pub(crate) unsafe fn from_jboolean_array(
    env: *mut JniEnv,
    arr: JbooleanArray,
) -> Option<Vec<bool>> {
    if arr.is_null() {
        return Some(Vec::new());
    }
    // SAFETY: `env` and non-null `arr` are valid JNI handles; `raw` is sized to exact array len.
    unsafe {
        let fns = &*(*env).functions;
        let len = (fns.get_array_length)(env, arr);
        if jni_has_exception(env) {
            return None;
        }
        let n = len.max(0) as usize;
        let mut raw = vec![JNI_FALSE; n];
        if n > 0 {
            (fns.get_boolean_array_region)(env, arr, 0, n as Jsize, raw.as_mut_ptr());
            if jni_has_exception(env) {
                return None;
            }
        }
        Some(raw.into_iter().map(|b| b != JNI_FALSE).collect())
    }
}

/// Allocates a Java `int[]` from a Rust `i32` slice. Returns null on OOM / pending exception.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` with no pending exception.
pub(crate) unsafe fn to_jint_array(env: *mut JniEnv, data: &[i32]) -> JintArray {
    // SAFETY: `env` is a valid `JNIEnv*` and `LocalRef` releases `raw` on any early error exit.
    unsafe {
        let fns = &*(*env).functions;
        let raw = (fns.new_int_array)(env, data.len() as Jsize);
        let Some(local) = LocalRef::from_raw(env, raw) else {
            return ptr::null_mut();
        };
        if jni_has_exception(env) {
            return ptr::null_mut();
        }
        if !data.is_empty() {
            (fns.set_int_array_region)(env, local.as_raw(), 0, data.len() as Jsize, data.as_ptr());
            if jni_has_exception(env) {
                return ptr::null_mut();
            }
        }
        local.into_raw()
    }
}

/// Allocates a Java `long[]` from a Rust `i64` slice. Returns null on OOM / pending exception.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` with no pending exception.
pub(crate) unsafe fn to_jlong_array(env: *mut JniEnv, data: &[i64]) -> JlongArray {
    // SAFETY: `env` is a valid `JNIEnv*` and `LocalRef` releases `raw` on any early error exit.
    unsafe {
        let fns = &*(*env).functions;
        let raw = (fns.new_long_array)(env, data.len() as Jsize);
        let Some(local) = LocalRef::from_raw(env, raw) else {
            return ptr::null_mut();
        };
        if jni_has_exception(env) {
            return ptr::null_mut();
        }
        if !data.is_empty() {
            (fns.set_long_array_region)(
                env,
                local.as_raw(),
                0,
                data.len() as Jsize,
                data.as_ptr() as *const Jlong,
            );
            if jni_has_exception(env) {
                return ptr::null_mut();
            }
        }
        local.into_raw()
    }
}

/// Allocates a Java `float[]` from a Rust `f32` slice. Returns null on OOM / pending exception.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` with no pending exception.
pub(crate) unsafe fn to_jfloat_array(env: *mut JniEnv, data: &[f32]) -> JfloatArray {
    // SAFETY: `env` is a valid `JNIEnv*` and `LocalRef` releases `raw` on any early error exit.
    unsafe {
        let fns = &*(*env).functions;
        let raw = (fns.new_float_array)(env, data.len() as Jsize);
        let Some(local) = LocalRef::from_raw(env, raw) else {
            return ptr::null_mut();
        };
        if jni_has_exception(env) {
            return ptr::null_mut();
        }
        if !data.is_empty() {
            (fns.set_float_array_region)(
                env,
                local.as_raw(),
                0,
                data.len() as Jsize,
                data.as_ptr(),
            );
            if jni_has_exception(env) {
                return ptr::null_mut();
            }
        }
        local.into_raw()
    }
}
