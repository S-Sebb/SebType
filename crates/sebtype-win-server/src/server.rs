//! SebType Windows input method server (`sebtype-server.exe`), linking `sebtype-core`,
//! `sebtype-pinyin`, `sebtype-wubi`, `sebtype-japanese`, and `sebtype-lm` directly.

#![cfg(windows)]

use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use sebtype_core::{modifier, Chore, Core, Engine, Field, Lang, Settings, EXPANDED_FETCH_COUNT};
use sebtype_japanese::{make_japanese, with_japanese_model, JapaneseModelPaths, JapanesePaths};
use sebtype_lm::{Model, ZhLm};
use sebtype_pinyin::{
    make_pinyin, make_pinyin_from_dict, with_chinese_model, ChineseModelPaths, PinyinDict,
    PinyinPaths,
};
use sebtype_wubi::{make_wubi, WubiPaths};

use crate::gate::CoreGate;
use crate::pipe::{self, PipeHandle};
use crate::protocol::{encode_reply, Composer, Op, Reply, Request};
use crate::rime_migrate;
use crate::server_context::{
    apply_client_scope, apply_request_context, apply_request_field,
    clear_client_scope_on_focus_out, clear_stale_context_on_switch, follow_language,
    handle_latin_request, handle_menu_request, handle_state_request, is_shell_host_exe,
    is_taskbar_window_class, resolve_legacy_wubi_lang, resolve_other_composer,
    should_clear_on_take_over,
};
use crate::win32::*;

const SERVER_MUTEX_NAME: &str = r"Local\SebType.Server";
const WINDOW_CLASS_NAME: &str = "SebTypeServerHiddenWindow";

static SERVER_GATE: OnceLock<Arc<CoreGate<ServerState>>> = OnceLock::new();

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default()
}

fn path_to_utf8(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn settings_path() -> PathBuf {
    known_folder(&FOLDERID_ROAMING_APP_DATA)
        .join("SebType")
        .join("sebtype.conf")
}

fn chinese_user_dir() -> PathBuf {
    known_folder(&FOLDERID_ROAMING_APP_DATA)
        .join("SebType")
        .join("chinese")
}

fn japanese_user_dir() -> PathBuf {
    known_folder(&FOLDERID_ROAMING_APP_DATA)
        .join("SebType")
        .join("japanese")
}

fn legacy_rime_dir() -> PathBuf {
    known_folder(&FOLDERID_ROAMING_APP_DATA).join("Rime")
}

fn has_mozc_user_data(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    const MARKERS: [&str; 7] = [
        "mozc_learned.txt",
        "mozc_learned.forgotten",
        "mozc_learned",
        "mozc_learned.own",
        "user_dictionary.db",
        "config1.db",
        "history.db",
    ];
    MARKERS.iter().any(|name| dir.join(name).exists())
}

fn legacy_mozc_dir() -> PathBuf {
    let low = known_folder(&FOLDERID_LOCAL_APP_DATA_LOW).join("Mozc");
    if has_mozc_user_data(&low) {
        return low;
    }
    let local = known_folder(&FOLDERID_LOCAL_APP_DATA).join("Mozc");
    if has_mozc_user_data(&local) {
        return local;
    }
    low
}

/// `%TEMP%\rime.sebtype`: `server.log` (path kept for compatibility with test scripts and bug reports).
fn log_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("rime.sebtype");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Appends one timestamped line to `server.log`.
fn note(line: &str) {
    static LOG_LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = SystemTime::default();
    // SAFETY: `t` is a valid writable `SystemTime` struct; `GetCurrentProcessId` has no preconditions.
    let pid = unsafe {
        GetLocalTime(&mut t);
        GetCurrentProcessId()
    };
    let stamp = format!(
        "{:02}-{:02} {:02}:{:02}:{:02}.{:03} {} ",
        t.month, t.day, t.hour, t.minute, t.second, t.milliseconds, pid
    );
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir().join("server.log"))
    {
        let _ = writeln!(f, "{stamp}{line}");
    }
}

/// Which program started this one, for `server.log`.
fn parent_process_desc() -> String {
    // SAFETY: `GetCurrentProcessId` and `CreateToolhelp32Snapshot` have no pointer preconditions;
    // `OwnedHandle` closes the snapshot on every exit path.
    let (self_pid, snap) = unsafe {
        let pid = GetCurrentProcessId();
        let Some(snap) = OwnedHandle::from_raw(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0))
        else {
            return "? 0".to_owned();
        };
        (pid, snap)
    };
    let mut e = ProcessEntry32W {
        dw_size: std::mem::size_of::<ProcessEntry32W>() as DWORD,
        cnt_usage: 0,
        th32_process_id: 0,
        th32_default_heap_id: 0,
        th32_module_id: 0,
        cnt_threads: 0,
        th32_parent_process_id: 0,
        pc_pri_class_base: 0,
        dw_flags: 0,
        sz_exe_file: [0u16; 260],
    };
    let mut ppid: DWORD = 0;
    // SAFETY: `snap.raw()` is a live process snapshot and `e.dw_size` is initialized.
    unsafe {
        let mut ok = Process32FirstW(snap.raw(), &mut e) != 0;
        while ok && ppid == 0 {
            if e.th32_process_id == self_pid {
                ppid = e.th32_parent_process_id;
            } else {
                ok = Process32NextW(snap.raw(), &mut e) != 0;
            }
        }
    }
    let mut name = "?".to_owned();
    if ppid != 0 {
        e.dw_size = std::mem::size_of::<ProcessEntry32W>() as DWORD;
        // SAFETY: `snap.raw()` is still live and `e.dw_size` is set for a second enumeration pass.
        unsafe {
            let mut ok2 = Process32FirstW(snap.raw(), &mut e) != 0;
            while ok2 {
                if e.th32_process_id == ppid {
                    name = from_wide_nul(&e.sz_exe_file);
                    break;
                }
                ok2 = Process32NextW(snap.raw(), &mut e) != 0;
            }
        }
    }
    format!("{name} {ppid}")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FileStamp {
    exists: bool,
    mtime: u64,
    size: u64,
}

fn conf_stamp() -> FileStamp {
    match fs::metadata(settings_path()) {
        Ok(m) => FileStamp {
            exists: true,
            mtime: m.last_write_time(),
            size: m.file_size(),
        },
        Err(_) => FileStamp::default(),
    }
}

fn has_migrated_japanese() -> bool {
    let ja_dir = japanese_user_dir();
    ja_dir.join(".mozc-migrated").exists()
        || ja_dir.join("ja_migrated.stamp").exists()
        || !has_mozc_user_data(&legacy_mozc_dir())
}

fn read_settings() -> Settings {
    let raw = fs::read(settings_path())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default();
    let mut out = Settings::parse(&raw);
    if out.traditional.is_none() {
        out.traditional = Some(false);
    }
    if out.full_width_punctuation.is_none() {
        out.full_width_punctuation = Some(true);
    }
    if out.emoji.is_none() {
        out.emoji = Some(true);
    }
    if has_migrated_japanese() && out.half_width_space.is_none() {
        out.half_width_space = Some(false);
    }
    out
}

fn chinese_model_path() -> String {
    static MODEL: OnceLock<String> = OnceLock::new();
    MODEL
        .get_or_init(|| {
            let p = exe_dir().join("chinese.sblm");
            if p.exists() {
                path_to_utf8(&p)
            } else {
                String::new()
            }
        })
        .clone()
}

fn japanese_model_path() -> String {
    static MODEL: OnceLock<String> = OnceLock::new();
    MODEL
        .get_or_init(|| {
            let p = exe_dir().join("japanese.sblm");
            if p.exists() {
                path_to_utf8(&p)
            } else {
                String::new()
            }
        })
        .clone()
}

fn ensure_japanese_migrated() {
    let ja_dir = japanese_user_dir();
    let mozc_dir = legacy_mozc_dir();
    if !has_mozc_user_data(&mozc_dir)
        || ja_dir.join("ja_migrated.stamp").exists()
        || ja_dir.join(".mozc-migrated").exists()
    {
        return;
    }
    let _ = make_japanese(&JapanesePaths {
        dict_file: String::new(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: path_to_utf8(&ja_dir),
        legacy_mozc_dir: path_to_utf8(&mozc_dir),
        touch: false,
    });
    if ja_dir.join("ja_migrated.stamp").exists() {
        note(&format!(
            "日本語: migrated legacy Mozc data from {}",
            path_to_utf8(&mozc_dir)
        ));
    } else {
        note("日本語: legacy Mozc migration incomplete (stamp not written; will retry)");
    }
}

fn ensure_rime_migrated() -> bool {
    let conf = settings_path();
    let r =
        rime_migrate::migrate_from_rime(&legacy_rime_dir(), &chinese_user_dir(), Some(&conf), 0);
    if !r.ran {
        return true;
    }
    if !r.ok {
        note("中文: legacy Rime migration failed (stamp not written; will retry)");
        return false;
    }
    if r.learned_count > 0
        || r.tombstone_count > 0
        || r.my_words_count > 0
        || r.synced_devices_count > 0
        || r.migrated_page_size > 0
    {
        let page_suffix = if r.migrated_page_size > 0 {
            format!(", page_size={}", r.migrated_page_size)
        } else {
            String::new()
        };
        note(&format!(
            "中文: migrated {} learned words, {} tombstones, {} My words, {} synced device(s){} from Rime",
            r.learned_count, r.tombstone_count, r.my_words_count, r.synced_devices_count, page_suffix
        ));
    }
    true
}

/// Async-loaded `sebtype_lm::ZhLm` wrapper for Wubi 86 ambiguous-code tie-breaking (#738).
struct WubiLmState {
    mu: Mutex<Option<ZhLm>>,
    cancelled: AtomicBool,
}

struct WubiLm {
    st: Arc<WubiLmState>,
}

impl WubiLm {
    fn new(model: Arc<Model>, threads: usize) -> Self {
        let st = Arc::new(WubiLmState {
            mu: Mutex::new(None),
            cancelled: AtomicBool::new(false),
        });
        let bg = Arc::clone(&st);
        thread::spawn(move || match ZhLm::from_model(model, threads, false) {
            Ok(m) => {
                if bg.cancelled.load(Ordering::Acquire) {
                    return;
                }
                let mut guard = bg.mu.lock().unwrap_or_else(|e| e.into_inner());
                if !bg.cancelled.load(Ordering::Acquire) {
                    *guard = Some(m);
                }
            }
            Err(e) => note(&format!("中文 (五笔): Wubi zh_lm load failed: {e}")),
        });
        Self { st }
    }

    fn score(&self, context: &str, texts: &[String]) -> Vec<f32> {
        let Ok(mut guard) = self.st.mu.try_lock() else {
            return Vec::new();
        };
        let Some(ref mut model) = *guard else {
            return Vec::new();
        };
        model.plain(context, texts).unwrap_or_default()
    }
}

impl Drop for WubiLm {
    fn drop(&mut self) {
        self.st.cancelled.store(true, Ordering::Release);
        let mut guard = self.st.mu.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }
}

/// Shared mutable metadata and lazily-loaded Chinese assets accessed both by `ServerState` and
/// `Core::when_idle` chores (lock order is strictly `ServerState` -> `SharedConfig`).
#[derive(Clone)]
struct SharedConfig {
    inner: Arc<Mutex<SharedConfigInner>>,
    zh_dict: Arc<Mutex<Option<Arc<PinyinDict>>>>,
    zh_model: Arc<Mutex<Option<Arc<Model>>>>,
}

struct SharedConfigInner {
    last_conf_stamp: FileStamp,
}

impl SharedConfig {
    fn new(stamp: FileStamp) -> Self {
        Self {
            inner: Arc::new(Mutex::new(SharedConfigInner {
                last_conf_stamp: stamp,
            })),
            zh_dict: Arc::new(Mutex::new(None)),
            zh_model: Arc::new(Mutex::new(None)),
        }
    }

    fn shared_zh_dict(&self) -> Option<Arc<PinyinDict>> {
        let mut slot = self.zh_dict.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref dict) = *slot {
            return Some(Arc::clone(dict));
        }
        let path = path_to_utf8(&exe_dir().join("zh.dict"));
        if path.is_empty() {
            return None;
        }
        let mut dict = PinyinDict::new();
        if dict.open_file(&path, 0, 0) {
            let arc = Arc::new(dict);
            *slot = Some(Arc::clone(&arc));
            Some(arc)
        } else {
            None
        }
    }

    fn shared_zh_model(&self) -> Option<Arc<Model>> {
        let mut slot = self.zh_model.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref model) = *slot {
            return Some(Arc::clone(model));
        }
        let path = chinese_model_path();
        if path.is_empty() {
            return None;
        }
        let mut model = Model::new();
        if model.open_file(&path, 0, 0) {
            let arc = Arc::new(model);
            *slot = Some(Arc::clone(&arc));
            Some(arc)
        } else {
            None
        }
    }
}

fn lm_threads() -> usize {
    let cpus = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    if cpus >= 4 {
        2
    } else {
        1
    }
}

fn make_engine(lang: Lang, shared: &SharedConfig) -> Option<Box<dyn Engine>> {
    if lang == Lang::Chinese {
        ensure_rime_migrated();
        let zh_dir = path_to_utf8(&chinese_user_dir());
        let pinyin = match shared.shared_zh_dict() {
            Some(dict) => make_pinyin_from_dict(dict, &zh_dir, false),
            None => make_pinyin(&PinyinPaths {
                dict_file: String::new(),
                dict_offset: 0,
                dict_length: 0,
                user_dir: zh_dir,
                touch: false,
            }),
        };
        let shared_model = shared.shared_zh_model();
        note(if shared_model.is_none() {
            "中文 (拼音): Pinyin alone (no chinese.sblm)"
        } else {
            "中文 (拼音): with its model"
        });
        let Some(shared_model) = shared_model else {
            return Some(pinyin);
        };
        let paths = ChineseModelPaths {
            shared_model: Some(shared_model),
            threads: lm_threads(),
            polling: false,
            next_words: false,
            field_text: false,
            ..ChineseModelPaths::default()
        };
        return Some(with_chinese_model(pinyin, paths, None));
    }

    if lang == Lang::Wubi {
        ensure_rime_migrated();
        let zh_dir = path_to_utf8(&chinese_user_dir());
        let wb_dict = path_to_utf8(&exe_dir().join("wb86.dict"));
        let mut py_opt = shared
            .shared_zh_dict()
            .map(|dict| make_pinyin_from_dict(dict, &zh_dir, false));
        if !py_opt.as_mut().is_some_and(|e| e.available()) {
            py_opt = None;
        }
        let lm_score = shared.shared_zh_model().map(|model| {
            let lm = WubiLm::new(model, lm_threads());
            Box::new(move |ctx: &str, texts: &[String]| lm.score(ctx, texts))
                as sebtype_wubi::LmScorer
        });
        note(if lm_score.is_none() {
            "中文 (五笔): Wubi 86 alone (no chinese.sblm)"
        } else {
            "中文 (五笔): Wubi 86 with Pinyin fallback and zh_lm"
        });
        return Some(make_wubi(WubiPaths {
            dict_file: wb_dict,
            dict_offset: 0,
            dict_length: 0,
            user_dir: zh_dir,
            pinyin_fallback: py_opt,
            lm_score,
        }));
    }

    if lang == Lang::Japanese {
        let ja_dir = path_to_utf8(&japanese_user_dir());
        let ja_dict = path_to_utf8(&exe_dir().join("ja.dict"));
        let legacy_mozc = path_to_utf8(&legacy_mozc_dir());
        let model = japanese_model_path();
        let threads = lm_threads() as i32;
        let ja = make_japanese(&JapanesePaths {
            dict_file: ja_dict,
            dict_offset: 0,
            dict_length: 0,
            user_dir: ja_dir,
            legacy_mozc_dir: legacy_mozc,
            touch: false,
        });
        note(if model.is_empty() {
            "日本語: KanaKanjiEngine alone (no japanese.sblm)"
        } else {
            "日本語: with its model"
        });
        if model.is_empty() {
            return Some(ja as Box<dyn Engine>);
        }
        let mp = JapaneseModelPaths {
            model,
            threads,
            next_words: false,
            field_text: false,
            polling: false,
            ..JapaneseModelPaths::default()
        };
        return Some(with_japanese_model(ja, mp, None) as Box<dyn Engine>);
    }

    None
}

fn reload_settings_core(core: &mut Core, shared: &SharedConfig, force: bool) {
    let stamp = conf_stamp();
    let changed = {
        let inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        force || stamp != inner.last_conf_stamp
    };
    if changed {
        let next = read_settings();
        {
            let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.last_conf_stamp = stamp;
        }
        core.set_settings(next);
    }
}

fn deploy_core(core: &mut Core, shared: &SharedConfig) -> bool {
    let migrated = ensure_rime_migrated();
    if core.running(Lang::Japanese).is_none() {
        ensure_japanese_migrated();
    }
    reload_settings_core(core, shared, true);
    for l in [Lang::Chinese, Lang::Wubi] {
        if core.settings().languages.contains(&l) {
            let _ = core.engine(l);
        }
    }
    if let Some(ja) = core.running(Lang::Japanese) {
        ja.save();
    }
    core.for_each_engine(|e| e.deploy());
    migrated
}

fn reload_japanese(core: &mut Core) {
    if let Some(ja) = core.running(Lang::Japanese) {
        ja.save();
        ja.reload();
    }
}

struct ServerState {
    core: Core,
    composer: Composer,
    focused_client: u32,
    focused_scope_pid: u32,
    context_owner_pid: u32,
    shared: SharedConfig,
}

impl ServerState {
    fn state(&mut self, taken: bool, mut commit: String) -> Reply {
        commit.push_str(&self.core.take_commit());
        let delete_before = self.core.take_edit().delete_before;
        // Read updating/list_coming BEFORE preedit/page so a list arriving mid-read still triggers refresh.
        let lang = self.core.language();
        let (updating, list_coming) = self
            .core
            .running(lang)
            .map_or((false, false), |e| (e.updating(), e.list_coming()));
        let preedit = self.core.preedit();
        let page = self.core.page();
        let aux = self.core.aux();
        let highlighted = self.core.highlighted();
        let page_size = self.core.page_size();
        let lang = self.core.language();
        let icon = self.core.icon();
        let menu = self.core.menu();
        let notice = self.core.take_notice(true);
        let mut busy = self.core.chores_wait();
        self.core.for_each_engine(|e| {
            busy = busy || e.busy();
        });
        Reply {
            taken,
            commit,
            delete_before,
            updating,
            list_coming,
            preedit,
            page,
            aux,
            highlighted,
            page_size,
            lang,
            icon,
            menu,
            notice,
            busy,
            ..Reply::default()
        }
    }

    fn idle(&mut self, lang: Lang) -> Reply {
        Reply {
            lang,
            icon: self.core.icon_for(lang),
            ..Reply::default()
        }
    }

    fn follow_field(&mut self, password: bool, learning: bool) {
        if !apply_request_field(&mut self.core, password, learning) {
            return;
        }
        note(if password {
            "field: password, learns nothing"
        } else if learning {
            "field: learns"
        } else {
            "field: private, learns nothing"
        });
    }

    fn follow(&mut self, lang: Lang) -> bool {
        follow_language(&mut self.core, lang)
    }

    fn reload_settings(&mut self, force: bool) {
        reload_settings_core(&mut self.core, &self.shared, force);
    }

    fn deploy(&mut self) -> bool {
        deploy_core(&mut self.core, &self.shared)
    }
}

fn client_pid(q: &Request, pipe: PipeHandle) -> u32 {
    if q.client != 0 {
        q.client
    } else {
        pipe::authenticated_pipe_pid(pipe)
    }
}

fn is_taskbar_window(hwnd: HWND) -> bool {
    let mut cls = [0u16; 64];
    // SAFETY: `cls` is a writable UTF-16 buffer of length `cls.len()`.
    let n = unsafe { GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32) };
    if n > 0 {
        let name = String::from_utf16_lossy(&cls[..n as usize]);
        if is_taskbar_window_class(&name) {
            return true;
        }
    }
    let mut pid: DWORD = 0;
    // SAFETY: `pid` is a valid writable `DWORD` out-parameter.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == 0 {
        return false;
    }
    // SAFETY: `OpenProcess` returns a process handle wrapped in `OwnedHandle` so it always closes.
    let Some(proc) =
        (unsafe { OwnedHandle::from_raw(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)) })
    else {
        return false;
    };
    let mut path_buf = [0u16; 260];
    let mut len: DWORD = path_buf.len() as DWORD;
    // SAFETY: `proc.raw()` is a live process handle and `path_buf` has capacity `len`.
    if unsafe { QueryFullProcessImageNameW(proc.raw(), 0, path_buf.as_mut_ptr(), &mut len) } != 0
        && len > 0
    {
        let full = String::from_utf16_lossy(&path_buf[..len as usize]);
        let base = full.rsplit('\\').next().unwrap_or(&full);
        return is_shell_host_exe(base);
    }
    false
}

unsafe extern "system" fn on_foreground_window(
    _hook: HWINEVENTHOOK,
    _event: DWORD,
    hwnd: HWND,
    _id_object: LONG,
    _id_child: LONG,
    _event_thread: DWORD,
    _event_time: DWORD,
) {
    if hwnd.is_null() || is_taskbar_window(hwnd) {
        return;
    }
    let mut fg_pid: DWORD = 0;
    GetWindowThreadProcessId(hwnd, &mut fg_pid);
    if fg_pid == 0 {
        return;
    }
    let Some(gate) = SERVER_GATE.get() else {
        return;
    };
    let mut st = gate.lock();
    if st.focused_client != 0 && fg_pid != st.focused_client {
        st.core.end_latin(Lang::Chinese);
        st.core.end_latin(Lang::Wubi);
        st.core.end_latin(Lang::Japanese);
        st.focused_client = fg_pid;
    }
    if st.focused_scope_pid != 0 && fg_pid != st.focused_scope_pid {
        st.core.set_scope("", false);
        st.focused_scope_pid = 0;
    }
    let mut owner = st.context_owner_pid;
    clear_stale_context_on_switch(&mut st.core, fg_pid, &mut owner, false);
    st.context_owner_pid = owner;
}

unsafe extern "system" fn hidden_wnd_proc(
    hwnd: HWND,
    msg: UINT,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    match msg {
        WM_QUERYENDSESSION => 1,
        WM_ENDSESSION => {
            if w_param != 0 {
                if let Some(gate) = SERVER_GATE.get() {
                    let mut st = gate.lock();
                    note("endsession: saving engines");
                    st.core.for_each_engine(|e| e.save());
                    TerminateProcess(GetCurrentProcess(), 0);
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }
}

struct SlowLogGuard {
    op: u32,
    lang: u32,
    asked: Instant,
    started: Instant,
}

impl Drop for SlowLogGuard {
    fn drop(&mut self) {
        let total = self.asked.elapsed();
        if total > Duration::from_millis(1000) {
            let waited = self.started.saturating_duration_since(self.asked);
            let took = self.started.elapsed();
            note(&format!(
                "op {} lang {}: waited {} ms, took {} ms",
                self.op,
                self.lang,
                waited.as_millis(),
                took.as_millis()
            ));
        }
    }
}

fn handle(gate: &CoreGate<ServerState>, q: &Request, pipe: PipeHandle) -> Reply {
    let asked = Instant::now();
    let Some(mut guard) = gate.enter(q) else {
        return Reply {
            pending: true,
            ..Reply::default()
        };
    };
    let st = &mut *guard;
    let started = Instant::now();
    if pipe::client_gone(pipe) {
        note(&format!(
            "op {}: dropped, the app stopped waiting after {} ms",
            q.op.to_u32(),
            started.saturating_duration_since(asked).as_millis()
        ));
        return Reply::default();
    }
    let raw_lang = q.lang;
    let mut req = q.clone();
    req.lang = resolve_legacy_wubi_lang(st.core.settings(), raw_lang);

    let _slow = SlowLogGuard {
        op: req.op.to_u32(),
        lang: crate::protocol::lang_to_u32(req.lang),
        asked,
        started,
    };

    if st.composer.ignores(&req) {
        return st.idle(req.lang);
    }
    if should_clear_on_take_over(&mut st.core, &st.composer, &req) {
        st.core.clear();
    }
    let reset = st.composer.resets(&req);
    let pid = client_pid(&req, pipe);
    let auth_pid = pipe::authenticated_pipe_pid(pipe);
    let mut taken = false;
    let mut commit = String::new();
    let mut extra_forget_error = String::new();
    let mut deploy_error = String::new();

    match req.op {
        Op::Key => {
            st.follow(req.lang);
            st.follow_field(req.password, req.learning);
            if pid != 0 {
                if st.focused_client != 0 && pid != st.focused_client {
                    st.core.end_latin(req.lang);
                }
                st.focused_client = pid;
            }
            apply_client_scope(&mut st.core, auth_pid);
            st.focused_scope_pid = auth_pid;
            let lang = st.core.language();
            let composing = st.core.running(lang).is_some_and(|e| e.composing());
            let will_set = st.core.field() != Field::Password
                && !composing
                && (req.has_before || !req.before.is_empty());
            let mut owner = st.context_owner_pid;
            clear_stale_context_on_switch(&mut st.core, auth_pid, &mut owner, will_set);
            st.context_owner_pid = owner;
            apply_request_context(&mut st.core, &req);
            if st.core.field() != Field::Password {
                taken = st.core.key(&req.key);
            }
        }
        Op::Select => st.core.select(req.index),
        Op::Page => st.core.change_page(req.next),
        Op::SelectAt => st.core.select_expanded_candidate(req.index),
        Op::HighlightAt => st.core.highlight_candidate(req.index),
        Op::Candidates => {
            if !reset {
                return Reply::default();
            }
            let mut r = Reply::default();
            let lang = st.core.language();
            if let Some(e) = st.core.running(lang) {
                r.updating = e.updating();
                r.list_coming = e.list_coming();
            }
            r.preedit = st.core.preedit();
            r.aux = st.core.aux();
            r.lang = st.core.language();
            r.icon = st.core.icon();
            r.highlighted = st.core.highlighted();
            r.page_size = st.core.page_size();
            let max_count = if req.count > 0 {
                req.count.min(512)
            } else {
                EXPANDED_FETCH_COUNT
            };
            let (items, has_more) = st.core.candidate_window(req.index, max_count);
            r.page.items = items;
            r.has_more = has_more;
            r.page.has_prev = req.index > 0;
            r.page.has_next = r.has_more;
            r.refreshed = true;
            return r;
        }
        Op::FocusOut => {
            if !reset {
                if clear_client_scope_on_focus_out(
                    &mut st.core,
                    auth_pid,
                    st.focused_scope_pid,
                    false,
                ) {
                    st.focused_scope_pid = 0;
                }
                let mut r = st.idle(req.lang);
                r.pending = true;
                return r;
            }
            st.core.focus_out();
            if clear_client_scope_on_focus_out(&mut st.core, auth_pid, st.focused_scope_pid, true) {
                st.focused_scope_pid = 0;
            }
        }
        Op::FocusIn => {
            {
                let ServerState { core, composer, .. } = &mut *st;
                resolve_other_composer(core, composer, &req);
            }
            st.reload_settings(false);
            req.lang = resolve_legacy_wubi_lang(st.core.settings(), raw_lang);
            st.follow_field(req.password, req.learning);
            st.core.cancel_shift();
            if st.follow(req.lang) {
                st.composer.drop_owner();
            }
            st.core.set_caps_lock((req.key.mods & modifier::LOCK) != 0);
            if pid != 0 {
                if st.focused_client != 0 && pid != st.focused_client {
                    st.core.end_latin(req.lang);
                }
                st.focused_client = pid;
            }
            apply_client_scope(&mut st.core, auth_pid);
            st.focused_scope_pid = auth_pid;
            let lang = st.core.language();
            let will_set = st.core.field() != Field::Password
                && req.has_before
                && st.core.running(lang).is_some_and(|e| !e.composing());
            let mut owner = st.context_owner_pid;
            clear_stale_context_on_switch(&mut st.core, auth_pid, &mut owner, will_set);
            st.context_owner_pid = owner;
            apply_request_context(&mut st.core, &req);
            st.core.take_notice(true);
        }
        Op::Language => {
            {
                let ServerState { core, composer, .. } = &mut *st;
                resolve_other_composer(core, composer, &req);
            }
            st.reload_settings(false);
            req.lang = resolve_legacy_wubi_lang(st.core.settings(), raw_lang);
            st.core.cancel_shift();
            if pid != 0 {
                st.focused_client = pid;
            }
            apply_client_scope(&mut st.core, auth_pid);
            st.focused_scope_pid = auth_pid;
            if st.core.language() != req.lang {
                if !st.composer.mine(&req) {
                    st.core.clear();
                    st.composer.drop_owner();
                }
                st.core.select_language(req.lang);
            }
            st.core.set_caps_lock((req.key.mods & modifier::LOCK) != 0);
            st.core.end_latin(req.lang);
            let lang = st.core.language();
            let will_set = st.core.field() != Field::Password
                && req.has_before
                && st.core.running(lang).is_some_and(|e| !e.composing());
            let mut owner = st.context_owner_pid;
            clear_stale_context_on_switch(&mut st.core, auth_pid, &mut owner, will_set);
            st.context_owner_pid = owner;
            apply_request_context(&mut st.core, &req);
            st.core.take_notice(true);
        }
        Op::Menu => {
            if pid != 0 {
                st.focused_client = pid;
            }
            apply_client_scope(&mut st.core, auth_pid);
            st.focused_scope_pid = auth_pid;
            let ServerState { core, composer, .. } = &mut *st;
            handle_menu_request(core, composer, &req);
        }
        Op::Latin => {
            if pid != 0 {
                st.focused_client = pid;
            }
            apply_client_scope(&mut st.core, auth_pid);
            st.focused_scope_pid = auth_pid;
            let ServerState { core, composer, .. } = &mut *st;
            commit = handle_latin_request(core, composer, &req);
        }
        Op::State => {
            let ServerState { core, composer, .. } = &mut *st;
            handle_state_request(core, composer, &req);
        }
        Op::Ready => return st.idle(req.lang),
        Op::Reset => {
            if reset {
                st.core.clear();
            } else {
                note("reset: kept, another app has typed since");
            }
        }
        Op::Refresh => {
            if !reset {
                return Reply::default();
            }
            let mut r = st.state(false, String::new());
            r.refreshed = true;
            return r;
        }
        Op::Deploy => {
            if !st.deploy() {
                deploy_error = "legacy Rime migration failed".to_owned();
            }
        }
        Op::Mozc => reload_japanese(&mut st.core),
        Op::DeployWhenIdle => {
            let cfg = st.shared.clone();
            st.core.when_idle(Chore::Deploy, move |core| {
                deploy_core(core, &cfg);
            });
        }
        Op::MozcWhenIdle => {
            st.core.when_idle(Chore::ReloadJapanese, |core| {
                reload_japanese(core);
            });
        }
        Op::Sync => {
            st.core.when_idle(Chore::Save, |core| {
                for l in [Lang::Chinese, Lang::Wubi] {
                    if core.settings().languages.contains(&l) {
                        let _ = core.engine(l);
                    }
                }
                core.for_each_engine(|e| e.save());
                let zh_dir = chinese_user_dir();
                if core.running(Lang::Chinese).is_none() && zh_dir.join("zh_learned.wal").exists() {
                    make_pinyin(&PinyinPaths {
                        user_dir: path_to_utf8(&zh_dir),
                        ..PinyinPaths::default()
                    })
                    .save();
                }
                if core.running(Lang::Wubi).is_none() && zh_dir.join("wb86_learned.wal").exists() {
                    make_wubi(WubiPaths {
                        user_dir: path_to_utf8(&zh_dir),
                        ..WubiPaths::default()
                    })
                    .save();
                }
                if core.running(Lang::Japanese).is_none() {
                    let ja_dir = japanese_user_dir();
                    if ja_dir.join("ja_learned.wal").exists() {
                        let mut ja = make_japanese(&JapanesePaths {
                            dict_file: String::new(),
                            dict_offset: 0,
                            dict_length: 0,
                            user_dir: path_to_utf8(&ja_dir),
                            legacy_mozc_dir: path_to_utf8(&legacy_mozc_dir()),
                            touch: false,
                        });
                        ja.save();
                    }
                }
            });
        }
        Op::Quit => {}
        Op::Forget => {
            if req.lang == Lang::Japanese && st.core.running(Lang::Japanese).is_none() {
                st.core.clear_recent_context();
                let mut ja = make_japanese(&JapanesePaths {
                    dict_file: String::new(),
                    dict_offset: 0,
                    dict_length: 0,
                    user_dir: path_to_utf8(&japanese_user_dir()),
                    legacy_mozc_dir: path_to_utf8(&legacy_mozc_dir()),
                    touch: false,
                });
                ja.forget();
                extra_forget_error = ja.forget_error();
            } else if req.lang == Lang::Chinese && st.core.running(Lang::Chinese).is_none() {
                st.core.clear_recent_context();
                let mut py = make_pinyin(&PinyinPaths {
                    user_dir: path_to_utf8(&chinese_user_dir()),
                    ..PinyinPaths::default()
                });
                py.forget();
                extra_forget_error = py.forget_error();
                if let Some(wb) = st.core.running(Lang::Wubi) {
                    wb.reload();
                }
            } else if req.lang == Lang::Wubi && st.core.running(Lang::Wubi).is_none() {
                st.core.clear_recent_context();
                let mut wb = make_wubi(WubiPaths {
                    user_dir: path_to_utf8(&chinese_user_dir()),
                    ..WubiPaths::default()
                });
                wb.forget();
                extra_forget_error = wb.forget_error();
            } else {
                st.core.forget_lang(req.lang);
            }
        }
        Op::Settings => st.reload_settings(true),
        Op::Unknown(_) => {}
    }

    let mut r = st.state(taken, commit);
    r.settings = req.op == Op::Settings;
    r.forgets = req.op == Op::Forget;
    if let Some(e) = st.core.running(req.lang) {
        r.lang_busy = e.busy();
        r.forget_error = e.forget_error();
    }
    if r.forget_error.is_empty() && !extra_forget_error.is_empty() {
        r.forget_error = extra_forget_error;
    }
    if !deploy_error.is_empty() {
        r.forget_error = deploy_error;
    }
    r
}

fn serve(gate: Arc<CoreGate<ServerState>>, pipe: PipeHandle) {
    let mut quit_by = 0u32;
    let auth_pid = pipe::authenticated_pipe_pid(pipe);
    let mut quit = false;
    pipe::serve_connection(pipe, |q, out| {
        let mut r = handle(&gate, q, pipe);
        r.keeps = q.op != Op::Quit;
        *out = encode_reply(&r);
        let warm = if matches!(q.op, Op::Language | Op::FocusIn) {
            r.lang
        } else {
            Lang::English
        };
        gate.later(false, warm);
        quit = q.op == Op::Quit;
        quit_by = q.client;
        !quit
    });
    if !quit {
        if auth_pid != 0 {
            let mut guard = gate.lock();
            let st = &mut *guard;
            if clear_client_scope_on_focus_out(&mut st.core, auth_pid, st.focused_scope_pid, false)
            {
                st.focused_scope_pid = 0;
            }
        }
        return;
    }
    let mut st = gate.lock();
    if quit_by != 0 {
        note(&format!("quit, asked by app {quit_by}"));
    } else {
        note("quit, asked by /quit");
    }
    st.core.for_each_engine(|e| e.save());
    // Not ExitProcess: DLL detach and static destructors after worker threads are gone can hang
    // and keep mapped dictionaries locked so Setup cannot replace them (#190).
    // SAFETY: Engines have just been saved; immediately terminating the server process is intentional.
    unsafe { TerminateProcess(GetCurrentProcess(), 0) };
}

fn spawn_message_window_and_event_hook() {
    thread::spawn(|| {
        // SAFETY: Standard Win32 hidden top-level message window and out-of-context foreground hook
        // running on its own dedicated message-pump thread for the process lifetime.
        unsafe {
            let hinst = GetModuleHandleW(ptr::null());
            let cls_w = to_wide_str(WINDOW_CLASS_NAME);
            let title_w = to_wide_str("SebType Server");
            let wc = WndClassW {
                style: 0,
                lpfn_wnd_proc: Some(hidden_wnd_proc),
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: hinst,
                h_icon: ptr::null_mut(),
                h_cursor: ptr::null_mut(),
                hbr_background: ptr::null_mut(),
                lpsz_menu_name: ptr::null(),
                lpsz_class_name: cls_w.as_ptr(),
            };
            RegisterClassW(&wc);
            // Top-level invisible window (NOT HWND_MESSAGE) so Windows delivers WM_QUERYENDSESSION /
            // WM_ENDSESSION cleanly on logoff/shutdown.
            let _hwnd = CreateWindowExW(
                0,
                cls_w.as_ptr(),
                title_w.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null_mut(),
            );
            let _hook = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                ptr::null_mut(),
                on_foreground_window,
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            let mut msg = Msg::default();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
}

/// RAII guard for a Win32 mutex held by the current thread; calls `ReleaseMutex` before closing.
struct OwnedMutex(OwnedHandle);

impl Drop for OwnedMutex {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a live Win32 mutex currently owned by this thread.
        unsafe {
            ReleaseMutex(self.0.raw());
        }
    }
}

fn run_server() -> i32 {
    let mut token: HANDLE = ptr::null_mut();
    let mut elevated = TokenElevation::default();
    let mut session: DWORD = 0;
    let mut n: DWORD = 0;
    // SAFETY: Queries elevation and session ID on the current process token, closing the token handle.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0 {
            if let Some(tok) = OwnedHandle::from_raw(token) {
                GetTokenInformation(
                    tok.raw(),
                    TOKEN_ELEVATION,
                    &mut elevated as *mut _ as *mut c_void,
                    std::mem::size_of::<TokenElevation>() as DWORD,
                    &mut n,
                );
                GetTokenInformation(
                    tok.raw(),
                    TOKEN_SESSION_ID,
                    &mut session as *mut _ as *mut c_void,
                    std::mem::size_of::<DWORD>() as DWORD,
                    &mut n,
                );
            }
        }
    }
    let origin = format!(
        "{}session {}, by {}",
        if elevated.token_is_elevated != 0 {
            "elevated, "
        } else {
            ""
        },
        session,
        parent_process_desc()
    );

    let mutex_w = to_wide_str(SERVER_MUTEX_NAME);
    // SAFETY: `mutex_w` is NUL-terminated UTF-16; `OwnedHandle` closes the mutex on exit.
    let (single_opt, mutex_err) = unsafe {
        let raw = CreateMutexW(ptr::null(), 1, mutex_w.as_ptr());
        let err = GetLastError();
        (OwnedHandle::from_raw(raw), err)
    };
    let Some(_single) = single_opt.filter(|_| mutex_err != ERROR_ALREADY_EXISTS) else {
        note(&format!(
            "second server ({origin}): left, the mutex {}",
            if mutex_err == ERROR_ALREADY_EXISTS {
                "is taken".to_owned()
            } else {
                format!("failed, error {mutex_err}")
            }
        ));
        return 0;
    };

    // SAFETY: `GetCommandLineW` returns a process-lifetime NUL-terminated UTF-16 command line.
    let cmdline = unsafe { from_wide_ptr(GetCommandLineW()) };
    note(&format!("server started ({origin}): {cmdline}"));
    ensure_rime_migrated();

    let initial = read_settings();
    let stamp = conf_stamp();
    let shared = SharedConfig::new(stamp);
    let factory_shared = shared.clone();
    let mut core = Core::with_default_clock(
        Box::new(move |lang| make_engine(lang, &factory_shared)),
        initial,
    );
    // SAFETY: `GetUserDefaultUILanguage` has no preconditions.
    let ui_primary = unsafe { GetUserDefaultUILanguage() } & 0x03ff;
    core.set_ui_language(match ui_primary {
        LANG_CHINESE => Lang::Chinese,
        LANG_JAPANESE => Lang::Japanese,
        _ => Lang::English,
    });

    let state = Arc::new(Mutex::new(ServerState {
        core,
        composer: Composer::default(),
        focused_client: 0,
        focused_scope_pid: 0,
        context_owner_pid: 0,
        shared,
    }));
    let gate = Arc::new(CoreGate::new(state, |st, suggest, warm| {
        if suggest {
            let lang = st.core.language();
            if let Some(e) = st.core.running(lang) {
                e.update();
            }
        }
        if warm != Lang::English {
            if let Some(e) = st.core.running(warm) {
                e.warm();
            }
        }
    }));
    let _ = SERVER_GATE.set(Arc::clone(&gate));

    // Background maintenance thread: periodic settings reload & idle chores (#373, #738).
    let maint_gate = Arc::clone(&gate);
    thread::spawn(move || loop {
        thread::sleep(Duration::from_millis(1000));
        let mut st = maint_gate.lock();
        st.reload_settings(false);
        st.core.run_chores();
    });

    // Hidden top-level window (WM_QUERYENDSESSION/WM_ENDSESSION) + foreground app hook (#778, #872).
    spawn_message_window_and_event_hook();

    let name_w = pipe::pipe_name();
    let next_instance = || {
        let p = pipe::create_pipe_instance(&name_w, true);
        if !p.is_valid() {
            // SAFETY: Reads thread-local Win32 last-error code after failed `CreateNamedPipeW`.
            note(&format!("no pipe, error {}", unsafe { GetLastError() }));
        }
        p
    };

    let mut pipe = next_instance();
    while pipe.is_valid() {
        // SAFETY: `pipe` was validated with `is_valid()`.
        let connected = unsafe {
            ConnectNamedPipe(pipe.0, ptr::null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED
        };
        let next = next_instance();
        if connected {
            let conn_gate = Arc::clone(&gate);
            thread::spawn(move || serve(conn_gate, pipe));
        } else {
            // SAFETY: `pipe` failed to connect and is not handed off to a worker thread.
            unsafe { CloseHandle(pipe.0) };
        }
        pipe = next;
    }
    1
}

fn parse_cmdline_args() -> Vec<String> {
    let mut argc = 0i32;
    // SAFETY: `CommandLineToArgvW` allocates an `argc`-element UTF-16 pointer array freed with `LocalFree`.
    unsafe {
        let argv = CommandLineToArgvW(GetCommandLineW(), &mut argc);
        if argv.is_null() || argc <= 0 {
            return Vec::new();
        }
        let mut args = Vec::with_capacity(argc as usize);
        for i in 0..(argc as usize) {
            let p = *argv.add(i);
            args.push(from_wide_ptr(p));
        }
        LocalFree(argv as *mut c_void);
        args
    }
}

/// Runs an offline CLI maintenance operation directly in-process while holding the server mutex.
fn run_offline_cli_op(q: &Request, arg: &str, _mutex: OwnedMutex) -> Result<(), (i32, String)> {
    if matches!(q.op, Op::Settings | Op::MozcWhenIdle) {
        return Ok(());
    }
    let work_start = Instant::now();
    if q.op == Op::Forget && q.lang == Lang::Japanese {
        let mut ja = make_japanese(&JapanesePaths {
            user_dir: path_to_utf8(&japanese_user_dir()),
            legacy_mozc_dir: path_to_utf8(&legacy_mozc_dir()),
            ..JapanesePaths::default()
        });
        ja.forget();
        let err_str = ja.forget_error();
        drop(ja);
        note(&format!(
            "{arg} in this process: {} s",
            work_start.elapsed().as_secs()
        ));
        return if err_str.is_empty() {
            Ok(())
        } else {
            Err((6, err_str))
        };
    }

    if !ensure_rime_migrated() {
        return Err((6, "legacy Rime migration failed".to_owned()));
    }
    let zh_dir_path = chinese_user_dir();
    let zh_dir = path_to_utf8(&zh_dir_path);
    let mut err_str = String::new();
    if q.op == Op::Forget {
        let forget_lang = resolve_legacy_wubi_lang(&read_settings(), q.lang);
        if forget_lang == Lang::Wubi {
            let mut wb = make_wubi(WubiPaths {
                user_dir: zh_dir,
                ..WubiPaths::default()
            });
            wb.forget();
            err_str = wb.forget_error();
        } else {
            let mut py = make_pinyin(&PinyinPaths {
                user_dir: zh_dir,
                ..PinyinPaths::default()
            });
            py.forget();
            err_str = py.forget_error();
        }
    } else if q.op == Op::Sync {
        if zh_dir_path.join("zh_learned.wal").exists() {
            make_pinyin(&PinyinPaths {
                user_dir: zh_dir.clone(),
                ..PinyinPaths::default()
            })
            .save();
        }
        if zh_dir_path.join("wb86_learned.wal").exists() {
            make_wubi(WubiPaths {
                user_dir: zh_dir,
                ..WubiPaths::default()
            })
            .save();
        }
        let ja_dir_path = japanese_user_dir();
        if ja_dir_path.join("ja_learned.wal").exists() {
            make_japanese(&JapanesePaths {
                user_dir: path_to_utf8(&ja_dir_path),
                legacy_mozc_dir: path_to_utf8(&legacy_mozc_dir()),
                ..JapanesePaths::default()
            })
            .save();
        }
    } else if q.op == Op::Deploy {
        ensure_japanese_migrated();
    }
    note(&format!(
        "{arg} in this process: {} s",
        work_start.elapsed().as_secs()
    ));
    if err_str.is_empty() {
        Ok(())
    } else {
        Err((6, err_str))
    }
}

pub fn main_entry() -> i32 {
    let args = parse_cmdline_args();
    let arg = args.get(1).map(|s| s.as_str()).unwrap_or("");
    let queue = args
        .get(2)
        .is_some_and(|s| s.eq_ignore_ascii_case("/queue"));

    let mut q = Request::default();
    if arg.eq_ignore_ascii_case("/deploy") {
        q.op = Op::Deploy;
    } else if arg.eq_ignore_ascii_case("/sync") {
        q.op = Op::Sync;
    } else if arg.eq_ignore_ascii_case("/quit") {
        q.op = Op::Quit;
    } else if arg.eq_ignore_ascii_case("/mozc") {
        q.op = Op::Mozc;
    } else if arg.eq_ignore_ascii_case("/deploy-when-idle") {
        q.op = Op::DeployWhenIdle;
    } else if arg.eq_ignore_ascii_case("/mozc-when-idle") {
        q.op = Op::MozcWhenIdle;
    } else if arg.eq_ignore_ascii_case("/forget:zh") {
        q.op = Op::Forget;
        q.lang = Lang::Chinese;
    } else if arg.eq_ignore_ascii_case("/forget:wb") {
        q.op = Op::Forget;
        q.lang = Lang::Wubi;
    } else if arg.eq_ignore_ascii_case("/forget:ja") {
        q.op = Op::Forget;
        q.lang = Lang::Japanese;
    } else if arg.eq_ignore_ascii_case("/settings") {
        q.op = Op::Settings;
    } else {
        return run_server();
    }

    if matches!(q.op, Op::Quit | Op::Mozc) {
        let _ = pipe::call(&q, 5000, 5000);
        return 0;
    }

    let failed = |code: i32, what: &str, err: u32| -> i32 {
        note(&format!("{arg}: {what} (error {err}), exit {code}"));
        code
    };

    if pipe::call(&Request::new(Op::State), 5000, 5000).is_err() {
        let mutex_w = to_wide_str(SERVER_MUTEX_NAME);
        // SAFETY: `mutex_w` is NUL-terminated UTF-16; `OwnedHandle` guarantees `CloseHandle`.
        let (single, initial_err) = unsafe {
            let raw = CreateMutexW(ptr::null(), 1, mutex_w.as_ptr());
            let err = GetLastError();
            (OwnedHandle::from_raw(raw), err)
        };
        let Some(single) = single else {
            return failed(2, "no mutex", initial_err);
        };
        let mut mine = initial_err != ERROR_ALREADY_EXISTS;
        let wait_start = Instant::now();
        while !mine {
            if pipe::call(&Request::new(Op::State), 0, 5000).is_ok() {
                break;
            }
            // SAFETY: `single.raw()` is a live Win32 mutex handle.
            let waited = unsafe { WaitForSingleObject(single.raw(), 200) };
            mine = waited == WAIT_OBJECT_0 || waited == WAIT_ABANDONED;
            if !mine && wait_start.elapsed() > Duration::from_secs(300) {
                // SAFETY: Reads thread-local Win32 last-error code.
                let err = unsafe { GetLastError() };
                return failed(3, "the server didn't answer", err);
            }
        }
        if mine {
            let guard = OwnedMutex(single);
            return match run_offline_cli_op(&q, arg, guard) {
                Ok(()) => 0,
                Err((code, msg)) => failed(code, &msg, 0),
            };
        }
    }

    let mut r = match pipe::call(&q, 5000, 60000) {
        Ok(reply) => reply,
        Err(err) => return failed(4, "the server didn't take the request", err),
    };
    if q.op == Op::Forget && !r.forgets {
        return failed(7, "the server can't forget (one before #375 still runs)", 0);
    }
    if q.op == Op::Settings {
        return if r.settings {
            0
        } else {
            failed(
                7,
                "the server can't read sebtype.conf again (one before #374 still runs)",
                0,
            )
        };
    }
    if q.op == Op::MozcWhenIdle || queue {
        return 0;
    }
    let deploy_error = if q.op == Op::Deploy {
        r.forget_error.clone()
    } else {
        String::new()
    };
    let busy_start = Instant::now();
    while if q.op == Op::Forget {
        r.lang_busy
    } else {
        r.busy
    } {
        if busy_start.elapsed() > Duration::from_secs(300) {
            return failed(5, "still busy after 5 minutes", 0);
        }
        thread::sleep(Duration::from_millis(200));
        let mut poll = Request::new(Op::State);
        poll.lang = q.lang;
        r = match pipe::call(&poll, 5000, 5000) {
            Ok(reply) => reply,
            Err(err) => return failed(3, "the server didn't answer", err),
        };
    }
    if !deploy_error.is_empty() {
        return failed(6, &deploy_error, 0);
    }
    if q.op == Op::Forget && !r.forget_error.is_empty() {
        return failed(6, &r.forget_error, 0);
    }
    0
}
