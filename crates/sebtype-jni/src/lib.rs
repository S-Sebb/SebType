// SebType Android JNI bridge (libsebtype.so): connects NativeCore.kt to pure-Rust sebtype-core,
// sebtype-pinyin, sebtype-japanese, and sebtype-english (#870 Phase 3C-1).
// One Core per process, serialized under one lock; zero third-party crate dependencies.
// Apache-2.0, SebType.

pub mod jni_sys;
pub mod utf;

use std::cell::Cell;
use std::ffi::{c_void, CStr};
use std::ptr;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use sebtype_core::{
    Core, Engine, Field, Key, KeyRect, Keys, Lang, Layout, PersonalWord, Settings,
};
use sebtype_english::{make_english, EnglishPaths};
use sebtype_japanese::{
    make_japanese, with_japanese_model, JapaneseModelPaths, JapanesePaths,
};
use sebtype_pinyin::{make_pinyin, with_chinese_model, ChineseModelPaths, PinyinPaths};

use crate::jni_sys::{
    JavaVm, Jboolean, Jclass, Jint, JintArray, Jlong, JmethodId, JniEnv, JniNativeMethod, Jobject,
    JobjectArray, Jsize, Jstring, JValue, JNI_ERR, JNI_FALSE, JNI_OK, JNI_TRUE, JNI_VERSION_1_6,
};
use crate::utf::{preedit_cursor_utf16, utf16_to_string, utf8_eq_utf16, with_utf16};

/// Initial candidate window while bar is collapsed (more fetched lazily on scroll/expand).
const INITIAL_CANDIDATES: i32 = 32;
/// Full candidate pool for scrolling & expanded CandidateGrid.
const MAX_CANDIDATES: i32 = 128;

// ---- Cached JVM handles (populated once in JNI_OnLoad) ----

struct VmHandles {
    vm: *mut JavaVm,
    native_core: Jclass,
    string_class: Jclass,
    native_state_class: Jclass,
    native_state_init: JmethodId,
    english_ready: JmethodId,
    chinese_ready: JmethodId,
    japanese_ready: JmethodId,
}

// SAFETY: JavaVM*, JNI global refs, and jmethodIDs are process-global and thread-safe in JNI.
unsafe impl Send for VmHandles {}
unsafe impl Sync for VmHandles {}

static VM: OnceLock<VmHandles> = OnceLock::new();

#[inline]
fn vm_handles() -> &'static VmHandles {
    VM.get().expect("JNI_OnLoad must run before native calls")
}

struct AttachedEnv(Cell<*mut JniEnv>);

impl Drop for AttachedEnv {
    fn drop(&mut self) {
        let env = self.0.get();
        if !env.is_null() {
            if let Some(h) = VM.get() {
                unsafe {
                    let fns = &*(*h.vm).functions;
                    let _ = (fns.detach_current_thread)(h.vm);
                }
            }
        }
    }
}

thread_local! {
    // Only populated when *this* helper attached the thread, so ART cleanly detaches it on thread exit.
    static ATTACHED: AttachedEnv = AttachedEnv(Cell::new(ptr::null_mut()));
}

fn call_from_worker(method: fn(&VmHandles) -> JmethodId) {
    let Some(h) = VM.get() else {
        return;
    };
    let env = ATTACHED.with(|slot| {
        let cached = slot.0.get();
        if !cached.is_null() {
            return cached;
        }
        unsafe {
            let vfns = &*(*h.vm).functions;
            let mut existing: *mut c_void = ptr::null_mut();
            if (vfns.get_env)(h.vm, &mut existing, JNI_VERSION_1_6) == JNI_OK
                && !existing.is_null()
            {
                // Already attached by caller/ART — do NOT register for detach.
                return existing as *mut JniEnv;
            }
            let mut attached: *mut JniEnv = ptr::null_mut();
            if (vfns.attach_current_thread)(h.vm, &mut attached, ptr::null_mut()) != JNI_OK
                || attached.is_null()
            {
                return ptr::null_mut();
            }
            slot.0.set(attached);
            attached
        }
    });
    if env.is_null() {
        return;
    }
    unsafe {
        let fns = &*(*env).functions;
        (fns.call_static_void_method_a)(env, h.native_core, method(h), ptr::null());
        if (fns.exception_check)(env) != JNI_FALSE {
            (fns.exception_clear)(env);
        }
    }
}

fn on_english_ready() {
    call_from_worker(|h| h.english_ready);
}

fn on_chinese_ready() {
    call_from_worker(|h| h.chinese_ready);
}

fn on_japanese_ready() {
    call_from_worker(|h| h.japanese_ready);
}

// ---- Android platform helpers (stderr -> logcat, mallopt M_PURGE) ----

#[cfg(target_os = "android")]
mod platform {
    use std::ffi::{c_char, c_int, c_void, CString};
    use std::fs::File;
    use std::io::{BufRead, BufReader};
    use std::os::fd::FromRawFd;
    use std::sync::{Once, OnceLock};
    use std::thread;

    const ANDROID_LOG_ERROR: c_int = 6;
    const STDERR_FILENO: c_int = 2;
    const M_PURGE: c_int = -101;

    #[cfg(target_pointer_width = "64")]
    const RTLD_DEFAULT: *mut c_void = std::ptr::null_mut();
    #[cfg(target_pointer_width = "32")]
    const RTLD_DEFAULT: *mut c_void = 0xffff_ffffusize as *mut c_void;

    #[link(name = "log")]
    extern "C" {
        fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    extern "C" {
        fn pipe(fds: *mut c_int) -> c_int;
        fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
        fn close(fd: c_int) -> c_int;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    /// Redirects native `stderr` to Android logcat (`E/SebType`) once per process.
    pub fn stderr_to_log() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let mut fds = [0 as c_int; 2];
            if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
                return;
            }
            unsafe {
                dup2(fds[1], STDERR_FILENO);
                close(fds[1]);
            }
            let read_fd = fds[0];
            let _ = thread::Builder::new()
                .name("sebtype-stderr".to_owned())
                .spawn(move || {
                    let file = unsafe { File::from_raw_fd(read_fd) };
                    let mut reader = BufReader::new(file);
                    let mut buf = Vec::with_capacity(256);
                    loop {
                        buf.clear();
                        match reader.read_until(b'\n', &mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                while matches!(buf.last(), Some(b'\n' | b'\r')) {
                                    buf.pop();
                                }
                                // Replace any interior NULs so CString never fails.
                                for b in &mut buf {
                                    if *b == 0 {
                                        *b = b' ';
                                    }
                                }
                                if let Ok(cstr) = CString::new(buf.as_slice()) {
                                    unsafe {
                                        __android_log_write(
                                            ANDROID_LOG_ERROR,
                                            c"SebType".as_ptr(),
                                            cstr.as_ptr(),
                                        );
                                    }
                                }
                            }
                        }
                    }
                });
        });
    }

    /// Calls Bionic's `mallopt(M_PURGE, 0)` dynamically via `dlsym` for API 24+ compatibility.
    pub fn purge_allocator() {
        type MalloptFn = unsafe extern "C" fn(c_int, c_int) -> c_int;
        static FN: OnceLock<Option<MalloptFn>> = OnceLock::new();
        let f = *FN.get_or_init(|| unsafe {
            let sym = dlsym(RTLD_DEFAULT, c"mallopt".as_ptr());
            if sym.is_null() {
                None
            } else {
                Some(std::mem::transmute::<*mut c_void, MalloptFn>(sym))
            }
        });
        if let Some(mallopt) = f {
            unsafe {
                let _ = mallopt(M_PURGE, 0);
            }
        }
    }
}

#[cfg(not(target_os = "android"))]
mod platform {
    pub fn stderr_to_log() {}
    pub fn purge_allocator() {}
}

// ---- Process-global Core & engine path configuration ----

#[derive(Clone, Default)]
struct ChineseModelConfig {
    model: String,
    offset: i64,
    length: i64,
    threads: usize,
}

#[derive(Clone, Default)]
struct EnginePaths {
    pinyin: PinyinPaths,
    japanese: JapanesePaths,
    english: EnglishPaths,
    chinese_model: ChineseModelConfig,
    japanese_model: JapaneseModelPaths,
}

struct PhoneOptions {
    autocorrect: bool,
    double_space_period: bool,
    english_words: Vec<PersonalWord>,
}

impl Default for PhoneOptions {
    fn default() -> Self {
        let d = Settings::default();
        Self {
            autocorrect: d.autocorrect,
            double_space_period: d.double_space_period,
            english_words: Vec::new(),
        }
    }
}

struct BridgeState {
    core: Option<Core>,
    paths: Arc<Mutex<EnginePaths>>,
    phone_options: PhoneOptions,
}

impl BridgeState {
    fn new() -> Self {
        Self {
            core: None,
            paths: Arc::new(Mutex::new(EnginePaths::default())),
            phone_options: PhoneOptions::default(),
        }
    }

    fn for_phone(&self, mut s: Settings) -> Settings {
        s.commit_on_switch = false;
        s.autocorrect = self.phone_options.autocorrect;
        s.double_space_period = self.phone_options.double_space_period;
        s.english_words = self.phone_options.english_words.clone();
        s
    }
}

static STATE: OnceLock<Mutex<BridgeState>> = OnceLock::new();

#[inline]
fn lock_state() -> std::sync::MutexGuard<'static, BridgeState> {
    STATE
        .get_or_init(|| Mutex::new(BridgeState::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn hw_model_threads() -> usize {
    if thread::available_parallelism().map_or(1, |n| n.get()) > 1 {
        2
    } else {
        1
    }
}

fn make_engine(paths: &Arc<Mutex<EnginePaths>>, lang: Lang) -> Option<Box<dyn Engine>> {
    let snap = paths.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match lang {
        Lang::Chinese => {
            if snap.pinyin.dict_file.is_empty() {
                return None;
            }
            let base = make_pinyin(&snap.pinyin);
            if snap.chinese_model.model.is_empty() {
                Some(base)
            } else {
                let mut cfg = ChineseModelPaths::default();
                cfg.model = snap.chinese_model.model;
                cfg.model_offset = snap.chinese_model.offset;
                cfg.model_length = snap.chinese_model.length;
                cfg.threads = snap.chinese_model.threads.max(1);
                cfg.readings.clear();
                cfg.next_words = true;
                cfg.field_text = true;
                cfg.polling = true;
                Some(with_chinese_model(base, cfg, Some(Box::new(on_chinese_ready))))
            }
        }
        Lang::Japanese => {
            if snap.japanese.dict_file.is_empty() {
                return None;
            }
            let base = make_japanese(&snap.japanese);
            if snap.japanese_model.model.is_empty() {
                Some(base)
            } else {
                Some(with_japanese_model(
                    base,
                    snap.japanese_model,
                    Some(Arc::new(on_japanese_ready)),
                ))
            }
        }
        Lang::English => {
            if snap.english.dictionary.is_empty() {
                return None;
            }
            Some(make_english(snap.english, Some(Arc::new(on_english_ready))))
        }
    }
}

#[inline]
const fn decode_lang(id: Jint) -> Lang {
    match id {
        1 => Lang::Chinese,
        2 => Lang::Japanese,
        _ => Lang::English,
    }
}

#[inline]
const fn decode_field(id: Jint) -> Field {
    match id {
        1 => Field::Plain,
        2 => Field::Number,
        3 => Field::Phone,
        4 => Field::Password,
        _ => Field::Text,
    }
}

#[inline]
const fn decode_keys(id: Jint) -> Keys {
    match id {
        1 => Keys::Letters,
        2 => Keys::Symbols,
        3 => Keys::NineKey,
        _ => Keys::Kana,
    }
}

// ---- JNI marshaling & pending-exception safety helpers ----

#[inline]
unsafe fn jni_has_exception(env: *mut JniEnv) -> bool {
    let fns = &*(*env).functions;
    (fns.exception_check)(env) != JNI_FALSE
}

#[inline]
unsafe fn delete_local_ref_opt(env: *mut JniEnv, obj: Jobject) {
    if !obj.is_null() {
        let fns = &*(*env).functions;
        (fns.delete_local_ref)(env, obj);
    }
}

#[inline]
unsafe fn delete_global_ref_opt(env: *mut JniEnv, obj: Jobject) {
    if !obj.is_null() {
        let fns = &*(*env).functions;
        (fns.delete_global_ref)(env, obj);
    }
}

/// Converts a JNI string to a Rust `String`. Returns `None` if a Java exception became pending
/// (e.g. `OutOfMemoryError` from `GetStringChars`), preserving the pending exception for the JVM.
unsafe fn from_jstring(env: *mut JniEnv, s: Jstring) -> Option<String> {
    if s.is_null() {
        return Some(String::new());
    }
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

/// Zero-allocation exact UTF-16 equality check; returns `None` if a Java exception became pending.
unsafe fn jstring_matches(env: *mut JniEnv, js: Jstring, expected: &str) -> Option<bool> {
    if js.is_null() {
        return Some(false);
    }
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

/// Allocates a Java `String`. Returns `None` on OOM / pending exception, preserving the exception.
unsafe fn to_jstring(env: *mut JniEnv, s: &str) -> Option<Jstring> {
    let fns = &*(*env).functions;
    let js = with_utf16(s, |u16s| {
        (fns.new_string)(env, u16s.as_ptr(), u16s.len() as Jsize)
    });
    if js.is_null() || jni_has_exception(env) {
        delete_local_ref_opt(env, js);
        return None;
    }
    Some(js)
}

/// Allocates and fills a `String[]`, bailing out immediately on null or pending exception with zero
/// local-ref leaks and no subsequent throwing JNI calls.
unsafe fn to_jstring_array_with_class<'a, I>(
    env: *mut JniEnv,
    len: usize,
    items: I,
    string_class: Jclass,
) -> JobjectArray
where
    I: IntoIterator<Item = &'a str>,
{
    let fns = &*(*env).functions;
    let out = (fns.new_object_array)(env, len as Jsize, string_class, ptr::null_mut());
    if out.is_null() || jni_has_exception(env) {
        delete_local_ref_opt(env, out);
        return ptr::null_mut();
    }
    for (i, item) in items.into_iter().take(len).enumerate() {
        let Some(js) = to_jstring(env, item) else {
            delete_local_ref_opt(env, out);
            return ptr::null_mut();
        };
        (fns.set_object_array_element)(env, out, i as Jsize, js);
        (fns.delete_local_ref)(env, js);
        if jni_has_exception(env) {
            delete_local_ref_opt(env, out);
            return ptr::null_mut();
        }
    }
    out
}

unsafe fn to_jstring_array(env: *mut JniEnv, list: &[String]) -> JobjectArray {
    to_jstring_array_with_class(
        env,
        list.len(),
        list.iter().map(String::as_str),
        vm_handles().string_class,
    )
}

/// Extracts parallel `(words, frequencies, shortcuts)` arrays safely, clamping to each array's
/// actual length before indexing and bailing out immediately if any JNI exception becomes pending.
unsafe fn extract_english_options(
    env: *mut JniEnv,
    words: JobjectArray,
    frequencies: JintArray,
    shortcuts: JobjectArray,
) -> Option<Vec<PersonalWord>> {
    if words.is_null() {
        return Some(Vec::new());
    }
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
        (fns.get_int_array_region)(env, frequencies, 0, copy_freqs as Jsize, freqs.as_mut_ptr());
        if jni_has_exception(env) {
            return None;
        }
    }

    let mut list = Vec::with_capacity(n);
    for i in 0..n {
        let w_obj = (fns.get_object_array_element)(env, words, i as Jsize);
        if jni_has_exception(env) {
            delete_local_ref_opt(env, w_obj);
            return None;
        }
        let word = match from_jstring(env, w_obj) {
            Some(w) => {
                delete_local_ref_opt(env, w_obj);
                w
            }
            None => {
                delete_local_ref_opt(env, w_obj);
                return None;
            }
        };

        let shortcut = if i < sc_len {
            let sc_obj = (fns.get_object_array_element)(env, shortcuts, i as Jsize);
            if jni_has_exception(env) {
                delete_local_ref_opt(env, sc_obj);
                return None;
            }
            match from_jstring(env, sc_obj) {
                Some(sc) => {
                    delete_local_ref_opt(env, sc_obj);
                    sc
                }
                None => {
                    delete_local_ref_opt(env, sc_obj);
                    return None;
                }
            }
        } else {
            String::new()
        };

        list.push(PersonalWord {
            word,
            frequency: freqs[i],
            shortcut,
        });
    }
    Some(list)
}

unsafe fn build_state_with_handles(
    env: *mut JniEnv,
    core: &mut Core,
    taken: bool,
    h: &VmHandles,
) -> Jobject {
    let fns = &*(*env).functions;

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

    let jsegments = to_jstring_array_with_class(
        env,
        seg_count,
        preedit.segments.iter().map(|s| s.text.as_str()),
        h.string_class,
    );
    if jsegments.is_null() {
        return ptr::null_mut();
    }

    let jhighlighted = (fns.new_boolean_array)(env, seg_count as Jsize);
    if jhighlighted.is_null() || jni_has_exception(env) {
        delete_local_ref_opt(env, jhighlighted);
        delete_local_ref_opt(env, jsegments);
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
        for (i, seg) in preedit.segments.iter().enumerate() {
            hl_slice[i] = if seg.highlight { JNI_TRUE } else { JNI_FALSE };
        }
        (fns.set_boolean_array_region)(
            env,
            jhighlighted,
            0,
            seg_count as Jsize,
            hl_slice.as_ptr(),
        );
        if jni_has_exception(env) {
            delete_local_ref_opt(env, jhighlighted);
            delete_local_ref_opt(env, jsegments);
            return ptr::null_mut();
        }
    }

    let jcands = to_jstring_array_with_class(
        env,
        cand_count,
        all_cands.iter().take(cand_count).map(|c| c.text.as_str()),
        h.string_class,
    );
    if jcands.is_null() {
        delete_local_ref_opt(env, jhighlighted);
        delete_local_ref_opt(env, jsegments);
        return ptr::null_mut();
    }

    let Some(jcommit) = to_jstring(env, &commit) else {
        delete_local_ref_opt(env, jcands);
        delete_local_ref_opt(env, jhighlighted);
        delete_local_ref_opt(env, jsegments);
        return ptr::null_mut();
    };

    let jprefixes = to_jstring_array_with_class(
        env,
        prefixes.len(),
        prefixes.iter().map(String::as_str),
        h.string_class,
    );
    if jprefixes.is_null() {
        delete_local_ref_opt(env, jcommit);
        delete_local_ref_opt(env, jcands);
        delete_local_ref_opt(env, jhighlighted);
        delete_local_ref_opt(env, jsegments);
        return ptr::null_mut();
    }

    let args: [JValue; 16] = [
        JValue::bool(taken),
        JValue::obj(jcommit),
        JValue::int(edit.delete_before),
        JValue::int(edit.delete_after),
        JValue::int(edit.cursor),
        JValue::bool(edit.recompose),
        JValue::int(edit.compose_before),
        JValue::int(edit.compose_after),
        JValue::obj(jsegments),
        JValue::obj(jhighlighted),
        JValue::int(cursor),
        JValue::obj(jcands),
        JValue::int(selected),
        JValue::int(list_held),
        JValue::obj(jprefixes),
        JValue::bool(has_more),
    ];

    let obj = (fns.new_object_a)(env, h.native_state_class, h.native_state_init, args.as_ptr());

    delete_local_ref_opt(env, jprefixes);
    delete_local_ref_opt(env, jcommit);
    delete_local_ref_opt(env, jcands);
    delete_local_ref_opt(env, jhighlighted);
    delete_local_ref_opt(env, jsegments);

    if obj.is_null() || jni_has_exception(env) {
        delete_local_ref_opt(env, obj);
        return ptr::null_mut();
    }
    obj
}

unsafe fn build_state(env: *mut JniEnv, core: &mut Core, taken: bool) -> Jobject {
    build_state_with_handles(env, core, taken, vm_handles())
}

// ---- Exported JNI methods (registered in JNI_OnLoad AND exported by standard JNI symbol name) ----

#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_configure(
    env: *mut JniEnv,
    _cls: Jclass,
    chinese_user: Jstring,
    japanese_user: Jstring,
    legacy_mozc_dir: Jstring,
    conf: Jstring,
) {
    let Some(zh_user) = from_jstring(env, chinese_user) else {
        return;
    };
    let Some(ja_user) = from_jstring(env, japanese_user) else {
        return;
    };
    let Some(mozc_dir) = from_jstring(env, legacy_mozc_dir) else {
        return;
    };
    let Some(conf_str) = from_jstring(env, conf) else {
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
    let settings = st.for_phone(Settings::parse(&conf_str));
    st.core = Some(Core::with_default_clock(
        Box::new(move |l| make_engine(&paths_ref, l)),
        settings,
    ));
}

#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setChineseDict(
    env: *mut JniEnv,
    _cls: Jclass,
    file: Jstring,
    offset: Jlong,
    length: Jlong,
) {
    let Some(f) = from_jstring(env, file) else {
        return;
    };
    let mut st = lock_state();
    let changed = {
        let mut p = st.paths.lock().unwrap_or_else(|e| e.into_inner());
        if p.pinyin.dict_file == f && p.pinyin.dict_offset == offset && p.pinyin.dict_length == length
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
        if let Some(core) = st.core.as_mut() {
            core.stop(Lang::Chinese);
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setJapaneseDict(
    env: *mut JniEnv,
    _cls: Jclass,
    file: Jstring,
    offset: Jlong,
    length: Jlong,
) {
    let Some(f) = from_jstring(env, file) else {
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

#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setJapaneseModel(
    env: *mut JniEnv,
    _cls: Jclass,
    file: Jstring,
    offset: Jlong,
    length: Jlong,
) {
    let Some(m) = from_jstring(env, file) else {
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
    let Some(dict) = from_jstring(env, dictionary) else {
        return;
    };
    let Some(mdl) = from_jstring(env, model) else {
        return;
    };
    let Some(udir) = from_jstring(env, user_dir) else {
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

#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setChineseModel(
    env: *mut JniEnv,
    _cls: Jclass,
    file: Jstring,
    offset: Jlong,
    length: Jlong,
) {
    let Some(m) = from_jstring(env, file) else {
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
        if let Some(core) = st.core.as_mut() {
            core.stop(Lang::Chinese);
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setSettings(
    env: *mut JniEnv,
    _cls: Jclass,
    conf: Jstring,
) {
    let Some(conf_str) = from_jstring(env, conf) else {
        return;
    };
    let mut st = lock_state();
    let next = st.for_phone(Settings::parse(&conf_str));
    if let Some(core) = st.core.as_mut() {
        core.set_settings(next);
    }
}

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
    let Some(list) = extract_english_options(env, words, frequencies, shortcuts) else {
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
    to_jstring(env, &s).unwrap_or(ptr::null_mut())
}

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

#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setScope(
    env: *mut JniEnv,
    _cls: Jclass,
    scope: Jstring,
    named: Jboolean,
) {
    let Some(s) = from_jstring(env, scope) else {
        return;
    };
    let mut st = lock_state();
    if let Some(core) = st.core.as_mut() {
        core.set_scope(&s, named != JNI_FALSE);
    }
}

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
    build_state(env, core, taken)
}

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
    build_state(env, core, taken)
}

#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setLayout(
    env: *mut JniEnv,
    _cls: Jclass,
    width: Jint,
    height: Jint,
    keys: JintArray,
) {
    let fns = &*(*env).functions;
    let n = if keys.is_null() {
        0
    } else {
        let len = (fns.get_array_length)(env, keys);
        if jni_has_exception(env) {
            return;
        }
        len.max(0) as usize
    };
    let mut raw = vec![0 as Jint; n];
    if n > 0 {
        (fns.get_int_array_region)(env, keys, 0, n as Jsize, raw.as_mut_ptr());
        if jni_has_exception(env) {
            return;
        }
    }
    let mut rects = Vec::with_capacity(n / 5);
    let mut i = 0;
    while i + 4 < raw.len() {
        rects.push(KeyRect {
            code: raw[i] as u32,
            x: raw[i + 1],
            y: raw[i + 2],
            width: raw[i + 3],
            height: raw[i + 4],
        });
        i += 5;
    }
    let layout = Layout {
        width,
        height,
        keys: rects,
    };
    let mut st = lock_state();
    if let Some(core) = st.core.as_mut() {
        core.set_layout(layout);
    }
}

#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_setContext(
    env: *mut JniEnv,
    _cls: Jclass,
    before: Jstring,
    after: Jstring,
    selection: Jboolean,
) {
    let Some(b) = from_jstring(env, before) else {
        return;
    };
    let Some(a) = from_jstring(env, after) else {
        return;
    };
    let mut st = lock_state();
    if let Some(core) = st.core.as_mut() {
        core.set_context(&b, &a, selection != JNI_FALSE);
    }
}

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
        build_state(env, core, true)
    } else {
        ptr::null_mut()
    }
}

#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_type(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
) -> Jobject {
    let Some(s) = from_jstring(env, text) else {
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
    build_state(env, core, true)
}

#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_tryTyping(
    env: *mut JniEnv,
    _cls: Jclass,
    l: Jint,
    text: Jstring,
) -> JobjectArray {
    let Some(s) = from_jstring(env, text) else {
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
    to_jstring_array(env, &texts)
}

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
        if index < 0 || (index as usize) >= list.len() {
            return ptr::null_mut();
        }
        match jstring_matches(env, expected, &list[index as usize].text) {
            Some(true) => {}
            Some(false) | None => return ptr::null_mut(),
        }
    }
    core.select_candidate(index);
    build_state(env, core, true)
}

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
        if index < 0 || (index as usize) >= prefixes.len() {
            return ptr::null_mut();
        }
        match jstring_matches(env, expected, &prefixes[index as usize]) {
            Some(true) => {}
            Some(false) | None => return ptr::null_mut(),
        }
    }
    let taken = core.select_syllable_prefix(index);
    build_state(env, core, taken)
}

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
    build_state(env, core, true)
}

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
    build_state(env, core, undone)
}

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
    build_state(env, core, true)
}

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
    build_state(env, core, true)
}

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
    build_state(env, core, true)
}

#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_state(
    env: *mut JniEnv,
    _cls: Jclass,
) -> Jobject {
    let mut st = lock_state();
    let Some(core) = st.core.as_mut() else {
        return ptr::null_mut();
    };
    build_state(env, core, true)
}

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
    build_state(env, core, true)
}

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
    build_state(env, core, true)
}

#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeCore_moreCandidates(
    env: *mut JniEnv,
    _cls: Jclass,
    l: Jint,
) -> JobjectArray {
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
    to_jstring_array_with_class(
        env,
        all.len(),
        all.iter().map(|c| c.text.as_str()),
        vm_handles().string_class,
    )
}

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
    to_jstring(env, &msg).unwrap_or(ptr::null_mut())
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

unsafe fn init_vm_handles(
    java_vm: *mut JavaVm,
    env: *mut JniEnv,
    methods: &[JniNativeMethod],
) -> Option<VmHandles> {
    let fns = &*(*env).functions;

    let mut str_cls: Jclass = ptr::null_mut();
    let mut state_cls: Jclass = ptr::null_mut();
    let mut native_core: Jclass = ptr::null_mut();
    let mut string_class: Jclass = ptr::null_mut();
    let mut native_state_class: Jclass = ptr::null_mut();

    let cleanup = |env: *mut JniEnv,
                   cls: Jclass,
                   str_cls: Jclass,
                   state_cls: Jclass,
                   native_core: Jclass,
                   string_class: Jclass,
                   native_state_class: Jclass| {
        delete_local_ref_opt(env, state_cls);
        delete_local_ref_opt(env, str_cls);
        delete_local_ref_opt(env, cls);
        delete_global_ref_opt(env, native_state_class);
        delete_global_ref_opt(env, string_class);
        delete_global_ref_opt(env, native_core);
    };

    let cls = (fns.find_class)(env, c"dev/sebb/sebtype/core/NativeCore".as_ptr());
    if cls.is_null() || jni_has_exception(env) {
        cleanup(env, cls, str_cls, state_cls, native_core, string_class, native_state_class);
        return None;
    }
    if (fns.register_natives)(env, cls, methods.as_ptr(), methods.len() as Jint) != JNI_OK
        || jni_has_exception(env)
    {
        cleanup(env, cls, str_cls, state_cls, native_core, string_class, native_state_class);
        return None;
    }
    native_core = (fns.new_global_ref)(env, cls);
    if native_core.is_null() || jni_has_exception(env) {
        cleanup(env, cls, str_cls, state_cls, native_core, string_class, native_state_class);
        return None;
    }

    str_cls = (fns.find_class)(env, c"java/lang/String".as_ptr());
    if str_cls.is_null() || jni_has_exception(env) {
        cleanup(env, cls, str_cls, state_cls, native_core, string_class, native_state_class);
        return None;
    }
    string_class = (fns.new_global_ref)(env, str_cls);
    if string_class.is_null() || jni_has_exception(env) {
        cleanup(env, cls, str_cls, state_cls, native_core, string_class, native_state_class);
        return None;
    }

    state_cls = (fns.find_class)(env, c"dev/sebb/sebtype/core/NativeState".as_ptr());
    if state_cls.is_null() || jni_has_exception(env) {
        cleanup(env, cls, str_cls, state_cls, native_core, string_class, native_state_class);
        return None;
    }
    native_state_class = (fns.new_global_ref)(env, state_cls);
    if native_state_class.is_null() || jni_has_exception(env) {
        cleanup(env, cls, str_cls, state_cls, native_core, string_class, native_state_class);
        return None;
    }

    let native_state_init = (fns.get_method_id)(
        env,
        state_cls,
        c"<init>".as_ptr(),
        c"(ZLjava/lang/String;IIIZII[Ljava/lang/String;[ZI[Ljava/lang/String;II[Ljava/lang/String;Z)V"
            .as_ptr(),
    );
    if native_state_init.is_null() || jni_has_exception(env) {
        cleanup(env, cls, str_cls, state_cls, native_core, string_class, native_state_class);
        return None;
    }

    let english_ready =
        (fns.get_static_method_id)(env, cls, c"englishReady".as_ptr(), c"()V".as_ptr());
    if english_ready.is_null() || jni_has_exception(env) {
        cleanup(env, cls, str_cls, state_cls, native_core, string_class, native_state_class);
        return None;
    }

    let chinese_ready =
        (fns.get_static_method_id)(env, cls, c"chineseReady".as_ptr(), c"()V".as_ptr());
    if chinese_ready.is_null() || jni_has_exception(env) {
        cleanup(env, cls, str_cls, state_cls, native_core, string_class, native_state_class);
        return None;
    }

    let japanese_ready =
        (fns.get_static_method_id)(env, cls, c"japaneseReady".as_ptr(), c"()V".as_ptr());
    if japanese_ready.is_null() || jni_has_exception(env) {
        cleanup(env, cls, str_cls, state_cls, native_core, string_class, native_state_class);
        return None;
    }

    delete_local_ref_opt(env, state_cls);
    delete_local_ref_opt(env, str_cls);
    delete_local_ref_opt(env, cls);

    Some(VmHandles {
        vm: java_vm,
        native_core,
        string_class,
        native_state_class,
        native_state_init,
        english_ready,
        chinese_ready,
        japanese_ready,
    })
}

#[no_mangle]
pub unsafe extern "C" fn JNI_OnLoad(java_vm: *mut JavaVm, _reserved: *mut c_void) -> Jint {
    if java_vm.is_null() {
        return JNI_ERR;
    }
    platform::stderr_to_log();

    let vfns = &*(*java_vm).functions;
    let mut env_void: *mut c_void = ptr::null_mut();
    if (vfns.get_env)(java_vm, &mut env_void, JNI_VERSION_1_6) != JNI_OK || env_void.is_null() {
        return JNI_ERR;
    }
    let env = env_void as *mut JniEnv;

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
            c"moreCandidates",
            c"(I)[Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeCore_moreCandidates as *const c_void,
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

    let Some(handles) = init_vm_handles(java_vm, env, &methods) else {
        return JNI_ERR;
    };
    let _ = VM.set(handles);
    JNI_VERSION_1_6
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jni_sys::{Jarray, JbooleanArray, Jchar, JniNativeInterface};
    use std::cell::RefCell;
    use std::ffi::c_char;

    #[test]
    fn enum_decoders_match_native_core_constants() {
        assert_eq!(decode_lang(0), Lang::English);
        assert_eq!(decode_lang(1), Lang::Chinese);
        assert_eq!(decode_lang(2), Lang::Japanese);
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
        IntArray(Vec<Jint>),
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
        fail_static_method_name: Option<&'static str>,
        new_object_calls: usize,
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
        let name_str = CStr::from_ptr(name).to_str().unwrap_or("");
        MOCK.with(|m| {
            let mut st = m.borrow_mut();
            st.assert_no_pending("FindClass");
            match name_str {
                "dev/sebb/sebtype/core/NativeCore"
                | "java/lang/String"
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
            st.live_globals = st.live_globals.checked_sub(1).expect("double DeleteGlobalRef");
        })
    }

    unsafe extern "C" fn mock_delete_local_ref(_env: *mut JniEnv, obj: Jobject) {
        MOCK.with(|m| {
            let mut st = m.borrow_mut();
            assert!(!obj.is_null());
            st.live_locals = st.live_locals.checked_sub(1).expect("double DeleteLocalRef");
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
            0x101 as JmethodId
        })
    }

    unsafe extern "C" fn mock_get_static_method_id(
        _env: *mut JniEnv,
        _cls: Jclass,
        name: *const c_char,
        _sig: *const c_char,
    ) -> JmethodId {
        let name_str = CStr::from_ptr(name).to_str().unwrap_or("");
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
        let slice = if len > 0 {
            std::slice::from_raw_parts(chars, len as usize)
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
            let st = m.borrow();
            st.assert_no_pending("GetStringLength");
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
            let st = m.borrow();
            st.assert_no_pending("GetStringChars");
            let idx = MockJniState::idx(s);
            match st.objects[idx].as_ref().unwrap() {
                MockObj::Str(u) => Box::into_raw(u.clone().into_boxed_slice()) as *const Jchar,
                _ => panic!("not a string"),
            }
        })
    }

    unsafe extern "C" fn mock_release_string_chars(
        _env: *mut JniEnv,
        s: Jstring,
        chars: *const Jchar,
    ) {
        let len = MOCK.with(|m| {
            let st = m.borrow();
            let idx = MockJniState::idx(s);
            match st.objects[idx].as_ref().unwrap() {
                MockObj::Str(u) => u.len(),
                _ => panic!("not a string"),
            }
        });
        let slice = std::ptr::slice_from_raw_parts_mut(chars as *mut Jchar, len);
        drop(Box::from_raw(slice));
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
                MockObj::IntArray(v) => v.len() as Jsize,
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
                    ptr::copy_nonoverlapping(src.as_ptr(), buf, len as usize);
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
                    let slice = std::slice::from_raw_parts(buf, len as usize);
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
            _pad6: [ptr::null(); 79],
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
            _pad10: [ptr::null(); 27],
            get_int_array_region: mock_get_int_array_region,
            _pad11: [ptr::null(); 3],
            set_boolean_array_region: mock_set_boolean_array_region,
            _pad12: [ptr::null(); 7],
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

        let res = unsafe { extract_english_options(&mut env, words, freqs, shortcuts) };
        assert!(res.is_none());
        MOCK.with(|m| {
            let st = m.borrow();
            assert!(st.pending_exception, "pending Java exception must be preserved");
            assert_eq!(st.get_obj_elem_calls, 3, "must not make further JNI calls after exception");
            assert_eq!(st.live_locals, 0, "all temporary local refs must be released");
        });
    }

    #[test]
    fn build_state_and_jstring_array_bail_on_oom_without_calling_further_jni() {
        reset_mock();
        let vtable = make_mock_vtable();
        let mut env = JniEnv { functions: &vtable };

        // 1. to_jstring_array_with_class bails on 2nd NewString failure and releases array ref.
        MOCK.with(|m| m.borrow_mut().fail_new_string_on_call = Some(2));
        let arr = unsafe {
            to_jstring_array_with_class(
                &mut env,
                3,
                ["a", "b", "c"].into_iter(),
                0x10 as Jclass,
            )
        };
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
        let handles = VmHandles {
            vm: ptr::null_mut(),
            native_core: 0x1 as Jclass,
            string_class: 0x2 as Jclass,
            native_state_class: 0x3 as Jclass,
            native_state_init: 0x4 as JmethodId,
            english_ready: 0x5 as JmethodId,
            chinese_ready: 0x6 as JmethodId,
            japanese_ready: 0x7 as JmethodId,
        };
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
    fn init_vm_handles_bails_and_frees_refs_on_missing_callback_method() {
        reset_mock();
        let vtable = make_mock_vtable();
        let mut env = JniEnv { functions: &vtable };

        MOCK.with(|m| m.borrow_mut().fail_static_method_name = Some("englishReady"));
        let res = unsafe { init_vm_handles(ptr::null_mut(), &mut env, &[]) };
        assert!(res.is_none());
        MOCK.with(|m| {
            let st = m.borrow();
            assert!(st.pending_exception, "NoSuchMethodError must stay pending");
            assert_eq!(st.live_locals, 0, "local refs must be cleaned up on failure");
            assert_eq!(st.live_globals, 0, "global refs must be cleaned up on failure");
        });
    }
}
