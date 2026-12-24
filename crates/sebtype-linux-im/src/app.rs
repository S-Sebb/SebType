// SebType standalone Linux daemon host adapter over sebtype_core::Core. Apache-2.0, SebType.
use std::cell::RefCell;
use std::env;
use std::ffi::c_void;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(has_system_libs)]
use sebtype_core::LIST_WAIT;
use sebtype_core::{
    is_chinese, lang_id, system_language, types_text, Chore, Core, Engine, Key, Lang, MenuItem,
    Page, Preedit, RecentContext, Settings,
};
use sebtype_japanese::{
    make_japanese, with_japanese_model, JapaneseModelBase, JapaneseModelPaths, JapanesePaths,
};
use sebtype_lm::{Model, ZhLm};
use sebtype_pinyin::{
    make_pinyin, make_pinyin_from_dict, with_chinese_model, ChineseModelPaths, PinyinDict,
    PinyinPaths,
};
use sebtype_wubi::{make_wubi, WubiPaths};

use crate::ffi::libc_sys;
#[cfg(has_system_libs)]
use crate::ffi::systemd::{
    self, sd_event, sd_event_add_defer, sd_event_add_io, sd_event_add_time, sd_event_exit,
    sd_event_now, sd_event_source, sd_event_source_get_enabled, sd_event_source_set_enabled,
    sd_event_source_set_time, SD_EVENT_OFF, SD_EVENT_ONESHOT,
};
use crate::ui::popup_controller::PopupController;

pub const MAX_SURROUNDING_BEFORE_BYTES: usize = 1000;
pub const MAX_SURROUNDING_AFTER_BYTES: usize = 64;

#[cfg(has_system_libs)]
pub type EventLoopPtr = *mut sd_event;
#[cfg(not(has_system_libs))]
pub type EventLoopPtr = *mut c_void;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SurroundingContext {
    pub before: String,
    pub after: String,
    pub selection: bool,
}

fn is_utf8_continuation(b: u8) -> bool {
    (b & 0xc0) == 0x80
}

fn utf8_head(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut n = max_bytes;
    while n > 0 && is_utf8_continuation(bytes[n]) {
        n -= 1;
    }
    s[..n].to_string()
}

/// Extracts UTF-8-safe (before, after, selection) from surrounding text using UTF-8 byte offsets.
pub fn extract_surrounding_context(
    text: &str,
    cursor_bytes: u32,
    anchor_bytes: u32,
    max_before_bytes: usize,
    max_after_bytes: usize,
) -> SurroundingContext {
    let bytes = text.as_bytes();
    let cursor = (cursor_bytes as usize).min(bytes.len());
    let anchor = (anchor_bytes as usize).min(bytes.len());
    let mut start = cursor.min(anchor);
    let mut end = cursor.max(anchor);
    while start > 0 && start < bytes.len() && is_utf8_continuation(bytes[start]) {
        start -= 1;
    }
    while end < bytes.len() && is_utf8_continuation(bytes[end]) {
        end += 1;
    }

    SurroundingContext {
        before: RecentContext::utf8_tail(&text[..start], max_before_bytes),
        after: utf8_head(&text[end..], max_after_bytes),
        selection: cursor != anchor,
    }
}

#[derive(Debug, Clone)]
pub struct AppOptions {
    pub headless: bool,
    pub kwin_managed: bool,
    pub config_dir: String,
    pub data_dir: String,
    pub version: String,
    pub allow_legacy_migration: bool,
}

impl Default for AppOptions {
    fn default() -> Self {
        Self {
            headless: false,
            kwin_managed: false,
            config_dir: String::new(),
            data_dir: String::new(),
            version: "0.0.0".to_string(),
            allow_legacy_migration: true,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct PanelUpdate {
    pub delete_before: i32,
    pub commit: String,
    pub preedit: Preedit,
    pub unfinished: String,
    pub aux: String,
    pub page: Page,
    pub notice: String,
    pub preedit_in_panel: bool,
    pub hold_panel: bool,
}

pub trait FrontendSink {
    fn wants_preedit_in_panel(&self, lang: Lang, pinyin_row_setting: bool) -> bool {
        is_chinese(lang) && pinyin_row_setting
    }
    fn apply_update(&self, update: &PanelUpdate);
    fn hide_notice(&self) {}
}

fn env_or(name: &str, fallback: String) -> String {
    match env::var(name) {
        Ok(v) if !v.is_empty() => v,
        _ => fallback,
    }
}

fn xdg_config_home() -> PathBuf {
    PathBuf::from(env_or(
        "XDG_CONFIG_HOME",
        format!("{}/.config", env_or("HOME", String::new())),
    ))
}

fn xdg_data_home() -> PathBuf {
    PathBuf::from(env_or(
        "XDG_DATA_HOME",
        format!("{}/.local/share", env_or("HOME", String::new())),
    ))
}

fn legacy_mozc_profile() -> PathBuf {
    let old = PathBuf::from(env_or("HOME", String::new())).join(".mozc");
    if old.is_dir() {
        old
    } else {
        xdg_config_home().join("mozc")
    }
}

fn split_paths(colon_list: &str) -> Vec<PathBuf> {
    colon_list
        .split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
}

struct WubiLmShared {
    ready: AtomicBool,
    model: Mutex<Option<ZhLm>>,
}

struct WubiLmHandle {
    shared: Arc<WubiLmShared>,
    loader: Option<thread::JoinHandle<()>>,
}

impl Drop for WubiLmHandle {
    fn drop(&mut self) {
        if let Some(handle) = self.loader.take() {
            let _ = handle.join();
        }
    }
}

fn make_wubi_with_lm(
    dict_file: String,
    user_dir: String,
    pinyin_fallback: Option<Box<dyn Engine>>,
    shared_model: Option<Arc<Model>>,
    lm_threads: usize,
    lm_polling: bool,
) -> Box<dyn Engine> {
    let lm_score = if let Some(shared_model) = shared_model {
        let shared = Arc::new(WubiLmShared {
            ready: AtomicBool::new(false),
            model: Mutex::new(None),
        });
        let bg = Arc::clone(&shared);
        let threads = lm_threads.max(1);
        let loader = thread::Builder::new()
            .name("sebtype-wubi-lm".into())
            .spawn(move || {
                match ZhLm::from_model(shared_model, threads, lm_polling) {
                    Ok(model) => {
                        if let Ok(mut slot) = bg.model.lock() {
                            *slot = Some(model);
                        }
                    }
                    Err(e) => {
                        let _ =
                            writeln!(std::io::stderr(), "sebtype-im: Wubi zh_lm load failed: {e}");
                    }
                }
                bg.ready.store(true, Ordering::Release);
            })
            .ok();
        if loader.is_none() {
            shared.ready.store(true, Ordering::Release);
        }
        let handle = WubiLmHandle { shared, loader };
        Some(
            Box::new(move |context: &str, texts: &[String]| -> Vec<f32> {
                if context.is_empty() || texts.len() < 2 {
                    return Vec::new();
                }
                if !handle.shared.ready.load(Ordering::Acquire) {
                    return Vec::new();
                }
                let Ok(mut guard) = handle.shared.model.lock() else {
                    return Vec::new();
                };
                let Some(model) = guard.as_mut() else {
                    return Vec::new();
                };
                match model.plain(context, texts) {
                    Ok(scores) => scores,
                    Err(e) => {
                        let _ = writeln!(
                            std::io::stderr(),
                            "sebtype-im: Wubi zh_lm score failed: {e}"
                        );
                        Vec::new()
                    }
                }
            }) as sebtype_wubi::LmScorer,
        )
    } else {
        None
    };

    make_wubi(WubiPaths {
        dict_file,
        dict_offset: 0,
        dict_length: 0,
        user_dir,
        pinyin_fallback,
        lm_score,
    })
}

const POST_CHORE_DEPLOY: u8 = 1 << 0;
const POST_CHORE_RELOAD_JA: u8 = 1 << 1;

struct AppSharedConfig {
    options: AppOptions,
    legacy_migration_tried: AtomicBool,
    lm_event_fd: AtomicI32,
    ready_mask: AtomicU32,
    zh_dict: OnceLock<Option<Arc<PinyinDict>>>,
    zh_model: OnceLock<Option<Arc<Model>>>,
}

impl AppSharedConfig {
    fn config_dir(&self) -> PathBuf {
        if !self.options.config_dir.is_empty() {
            PathBuf::from(&self.options.config_dir)
        } else {
            xdg_config_home().join("sebtype")
        }
    }

    fn settings_path(&self) -> PathBuf {
        self.config_dir().join("sebtype.conf")
    }

    fn user_data_dir(&self) -> PathBuf {
        if !self.options.data_dir.is_empty() {
            PathBuf::from(&self.options.data_dir)
        } else {
            xdg_data_home().join("sebtype")
        }
    }

    fn zh_user_dir(&self) -> PathBuf {
        self.user_data_dir().join("chinese")
    }

    fn ja_user_dir(&self) -> PathBuf {
        self.user_data_dir().join("japanese")
    }

    fn locate_asset(&self, relative_name: &str) -> String {
        let check = |candidate: PathBuf| -> Option<String> {
            if !candidate.as_os_str().is_empty() && candidate.exists() {
                return Some(candidate.to_string_lossy().into_owned());
            }
            None
        };

        if !self.options.data_dir.is_empty() {
            let base = PathBuf::from(&self.options.data_dir);
            if let Some(p) = check(base.join(relative_name)) {
                return p;
            }
            if let Some(p) = check(base.join("sebtype").join(relative_name)) {
                return p;
            }
        }
        let xdg_dirs = env_or("XDG_DATA_DIRS", "/usr/local/share:/usr/share".to_string());
        for dir in split_paths(&xdg_dirs) {
            if let Some(p) = check(dir.join("sebtype").join(relative_name)) {
                return p;
            }
        }
        if let Some(p) = check(PathBuf::from("/usr/share/sebtype").join(relative_name)) {
            return p;
        }
        String::new()
    }

    fn has_migrated_japanese(&self) -> bool {
        if !self.options.allow_legacy_migration {
            return true;
        }
        self.ja_user_dir().join(".mozc-migrated").exists() || !legacy_mozc_profile().is_dir()
    }

    fn maybe_migrate_legacy(&self) {
        if !self.options.allow_legacy_migration {
            return;
        }
        if self.legacy_migration_tried.swap(true, Ordering::AcqRel) {
            return;
        }

        let zh_dir = self.zh_user_dir();
        let rime_dir = xdg_data_home().join("fcitx5").join("rime");
        let need_rime = !zh_dir.join(".rime-migrated").exists()
            && rime_dir.is_dir()
            && (rime_dir.join("rime_ice.userdb").exists()
                || rime_dir.join("custom_phrase.txt").exists()
                || rime_dir.join("rime_ice.custom.yaml").exists()
                || rime_dir.join("sync").exists()
                || rime_dir.join("installation.yaml").exists());

        let ja_dir = self.ja_user_dir();
        let mozc_dir = legacy_mozc_profile();
        let need_mozc = !ja_dir.join(".mozc-migrated").exists()
            && mozc_dir.is_dir()
            && (mozc_dir.join("user_dictionary.db").exists()
                || mozc_dir.join("config1.db").exists()
                || mozc_dir.join("mozc_learned.txt").exists()
                || mozc_dir.join("mozc_learned.forgotten").exists()
                || mozc_dir.join("mozc_learned").is_dir()
                || mozc_dir.join("mozc_learned.own").exists());

        if !need_rime && !need_mozc {
            return;
        }

        #[cfg(target_os = "linux")]
        {
            use std::ffi::CString;
            let sys_bin = PathBuf::from("/usr/libexec/sebtype/sebtype-configurator");
            let user_bin = xdg_data_home()
                .join("sebtype")
                .join("configurator")
                .join("sebtype-configurator");
            let is_exec = |p: &Path| -> bool {
                CString::new(p.to_string_lossy().as_bytes())
                    // SAFETY: `c` is a NUL-terminated path passed to POSIX `access(2)`.
                    .map(|c| unsafe { libc_sys::access(c.as_ptr(), libc_sys::X_OK) == 0 })
                    .unwrap_or(false)
            };
            let bin = if is_exec(&sys_bin) {
                sys_bin
            } else if is_exec(&user_bin) {
                user_bin
            } else {
                return;
            };

            let Ok(exe_c) = CString::new(bin.to_string_lossy().as_bytes()) else {
                return;
            };
            let flag_c = CString::new("--migrate-stores").unwrap();
            let argv = [exe_c.as_ptr(), flag_c.as_ptr(), std::ptr::null()];

            // SAFETY: Standard `fork` + async-signal-safe `sigprocmask`/`dup2`/`execv`/`_exit`
            // sequence before worker threads start; `exe_c` and `argv` are valid C strings.
            let pid = unsafe { libc_sys::fork() };
            if pid == 0 {
                // SAFETY: Child runs only async-signal-safe syscalls before `execv`/`_exit`.
                unsafe {
                    let mut empty = libc_sys::sigset_t { val: [0; 16] };
                    libc_sys::sigemptyset(&mut empty);
                    libc_sys::sigprocmask(libc_sys::SIG_SETMASK, &empty, std::ptr::null_mut());
                    let devnull = libc_sys::open(c"/dev/null".as_ptr(), libc_sys::O_RDWR);
                    if devnull >= 0 {
                        libc_sys::dup2(devnull, libc_sys::STDIN_FILENO);
                        libc_sys::dup2(devnull, libc_sys::STDOUT_FILENO);
                        libc_sys::close(devnull);
                    }
                    libc_sys::execv(exe_c.as_ptr(), argv.as_ptr());
                    libc_sys::_exit(127);
                }
            } else if pid > 0 {
                let mut status: i32 = 0;
                let mut exited = false;
                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    // SAFETY: `pid` is our forked child and `status` is a valid writable `i32`.
                    let r = unsafe { libc_sys::waitpid(pid, &mut status, libc_sys::WNOHANG) };
                    if r == pid {
                        exited = true;
                        break;
                    }
                    if r < 0 {
                        if libc_sys::last_errno() == libc_sys::EINTR {
                            continue;
                        }
                        break;
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                if !exited {
                    eprintln!("sebtype-im: legacy store migration timed out after 10 s; terminating child");
                    // SAFETY: `pid` is our still-unreaped child process; terminate and reap it.
                    unsafe {
                        libc_sys::kill(pid, libc_sys::SIGTERM);
                        let kill_deadline = Instant::now() + Duration::from_millis(500);
                        while libc_sys::waitpid(pid, &mut status, libc_sys::WNOHANG) == 0
                            && Instant::now() < kill_deadline
                        {
                            thread::sleep(Duration::from_millis(25));
                        }
                        if libc_sys::waitpid(pid, &mut status, libc_sys::WNOHANG) == 0 {
                            libc_sys::kill(pid, libc_sys::SIGKILL);
                            while libc_sys::waitpid(pid, &mut status, 0) < 0
                                && libc_sys::last_errno() == libc_sys::EINTR
                            {
                            }
                        }
                    }
                } else {
                    let normal_zero = (status & 0x7f) == 0 && ((status >> 8) & 0xff) == 0;
                    if !normal_zero {
                        eprintln!("sebtype-im: legacy store migration exited with status {status}");
                    }
                }
            }
        }
    }

    fn shared_zh_dict(&self) -> Option<Arc<PinyinDict>> {
        self.zh_dict
            .get_or_init(|| {
                let path = self.locate_asset("zh.dict");
                if path.is_empty() {
                    return None;
                }
                let mut dict = PinyinDict::new();
                if dict.open_file(&path, 0, 0) {
                    Some(Arc::new(dict))
                } else {
                    None
                }
            })
            .clone()
    }

    fn shared_zh_model(&self) -> Option<Arc<Model>> {
        self.zh_model
            .get_or_init(|| {
                let path = self.locate_asset("chinese.sblm");
                if path.is_empty() {
                    return None;
                }
                let mut model = Model::new();
                if model.open_file(&path, 0, 0) {
                    Some(Arc::new(model))
                } else {
                    None
                }
            })
            .clone()
    }

    fn notify_model_ready(&self, lang: Lang) {
        let bit = match lang {
            Lang::Chinese => 1u32,
            Lang::Japanese => 2u32,
            Lang::Wubi => 4u32,
            Lang::English => 0u32,
        };
        self.ready_mask.fetch_or(bit, Ordering::Release);
        #[cfg(target_os = "linux")]
        {
            let fd = self.lm_event_fd.load(Ordering::Acquire);
            if fd >= 0 {
                let one: u64 = 1;
                // SAFETY: `fd` is our live eventfd and `one` is an 8-byte counter value.
                unsafe {
                    let _ = libc_sys::write(
                        fd,
                        (&one as *const u64) as *const c_void,
                        std::mem::size_of::<u64>(),
                    );
                }
            }
        }
    }

    fn chinese_threads() -> usize {
        let cpus = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        if cpus >= 16 {
            4
        } else if cpus >= 4 {
            2
        } else {
            1
        }
    }

    fn make_engine(self: &Arc<Self>, lang: Lang) -> Option<Box<dyn Engine>> {
        if lang == Lang::English {
            return None;
        }

        if lang == Lang::Chinese {
            let zh_dir = self.zh_user_dir();
            let _ = fs::create_dir_all(&zh_dir);
            self.maybe_migrate_legacy();
            let zh_dir_str = zh_dir.to_string_lossy().into_owned();
            let pinyin = match self.shared_zh_dict() {
                Some(dict) => make_pinyin_from_dict(dict, &zh_dir_str, false),
                None => make_pinyin(&PinyinPaths {
                    dict_file: String::new(),
                    dict_offset: 0,
                    dict_length: 0,
                    user_dir: zh_dir_str,
                    touch: false,
                }),
            };
            let Some(shared_model) = self.shared_zh_model() else {
                return Some(pinyin);
            };
            let shared = Arc::clone(self);
            let paths = ChineseModelPaths {
                shared_model: Some(shared_model),
                threads: Self::chinese_threads(),
                polling: false,
                next_words: false,
                field_text: false,
                readings: String::new(),
                ..ChineseModelPaths::default()
            };
            return Some(with_chinese_model(
                pinyin,
                paths,
                Some(Box::new(move || shared.notify_model_ready(Lang::Chinese))),
            ));
        }

        if lang == Lang::Wubi {
            let zh_dir = self.zh_user_dir();
            let _ = fs::create_dir_all(&zh_dir);
            self.maybe_migrate_legacy();
            let zh_dir_str = zh_dir.to_string_lossy().into_owned();
            let wb_dict = self.locate_asset("wb86.dict");
            let pinyin_fallback = self
                .shared_zh_dict()
                .map(|dict| make_pinyin_from_dict(dict, &zh_dir_str, false));
            return Some(make_wubi_with_lm(
                wb_dict,
                zh_dir_str,
                pinyin_fallback,
                self.shared_zh_model(),
                Self::chinese_threads(),
                false,
            ));
        }

        let ja_dir = self.ja_user_dir();
        let _ = fs::create_dir_all(&ja_dir);
        self.maybe_migrate_legacy();
        let ja = make_japanese(&JapanesePaths {
            dict_file: self.locate_asset("ja.dict"),
            dict_offset: 0,
            dict_length: 0,
            user_dir: ja_dir.to_string_lossy().into_owned(),
            legacy_mozc_dir: if self.options.allow_legacy_migration {
                legacy_mozc_profile().to_string_lossy().into_owned()
            } else {
                String::new()
            },
            touch: false,
        });

        let ja_model = self.locate_asset("japanese.sblm");
        if ja_model.is_empty() {
            return Some(ja);
        }
        let shared = Arc::clone(self);
        let paths = JapaneseModelPaths {
            model: ja_model,
            threads: 2,
            next_words: false,
            field_text: false,
            polling: false,
            ..JapaneseModelPaths::default()
        };
        Some(with_japanese_model(
            JapaneseModelBase::Native(ja),
            paths,
            Some(Arc::new(move || shared.notify_model_ready(Lang::Japanese))),
        ))
    }
}

struct AppState {
    active_frontend: Option<Weak<dyn FrontendSink>>,
    popup_controller: Option<Rc<PopupController>>,
    ui_language: Lang,
    active_app_id: String,
    last_icon: String,
    last_lang: Lang,
    last_alternate: bool,
    shut_down: bool,
    waiting: bool,
    wait_over: bool,
    #[cfg(has_system_libs)]
    lm_event_source: *mut sd_event_source,
    #[cfg(has_system_libs)]
    wait_timer: *mut sd_event_source,
    #[cfg(has_system_libs)]
    poll_timer: *mut sd_event_source,
    #[cfg(has_system_libs)]
    chores_timer: *mut sd_event_source,
    #[cfg(has_system_libs)]
    quit_defer: *mut sd_event_source,
}

type DebugInfoListener = Rc<dyn Fn(&mut String)>;

#[derive(Default)]
struct AppListeners {
    status: Vec<Rc<dyn Fn()>>,
    config_reload: Vec<Rc<dyn Fn()>>,
    restart: Vec<Rc<dyn Fn()>>,
    debug_info: Vec<DebugInfoListener>,
}

pub struct SebTypeApp {
    event: EventLoopPtr,
    shared: Arc<AppSharedConfig>,
    core: RefCell<Option<Core>>,
    state: RefCell<AppState>,
    listeners: RefCell<AppListeners>,
    post_chore_flags: Arc<AtomicU8>,
}

impl SebTypeApp {
    // `event` is a null-checked `sd_event*` handle owned by the daemon's main loop.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn new(event: EventLoopPtr, mut options: AppOptions) -> Rc<Self> {
        if !options.config_dir.is_empty() || !options.data_dir.is_empty() {
            options.allow_legacy_migration = false;
        }

        // SAFETY: `eventfd(2)` creates an owned non-blocking CLOEXEC fd closed in `Drop`.
        #[cfg(target_os = "linux")]
        let lm_fd = unsafe { libc_sys::eventfd(0, libc_sys::EFD_NONBLOCK | libc_sys::EFD_CLOEXEC) };
        #[cfg(not(target_os = "linux"))]
        let lm_fd = -1;

        let shared = Arc::new(AppSharedConfig {
            options,
            legacy_migration_tried: AtomicBool::new(false),
            lm_event_fd: AtomicI32::new(lm_fd),
            ready_mask: AtomicU32::new(0),
            zh_dict: OnceLock::new(),
            zh_model: OnceLock::new(),
        });

        shared.maybe_migrate_legacy();
        let initial = Self::read_settings_from(&shared, shared.has_migrated_japanese());

        let factory_shared = Arc::clone(&shared);
        let mut core = Core::with_default_clock(
            Box::new(move |lang| factory_shared.make_engine(lang)),
            initial,
        );
        let ui_language = system_language();
        core.set_ui_language(ui_language);
        let last_icon = core.icon();
        let last_lang = core.language();
        let last_alternate = core.alternate();

        let app = Rc::new(Self {
            event,
            shared,
            core: RefCell::new(Some(core)),
            state: RefCell::new(AppState {
                active_frontend: None,
                popup_controller: None,
                ui_language,
                active_app_id: String::new(),
                last_icon,
                last_lang,
                last_alternate,
                shut_down: false,
                waiting: false,
                wait_over: false,
                #[cfg(has_system_libs)]
                lm_event_source: std::ptr::null_mut(),
                #[cfg(has_system_libs)]
                wait_timer: std::ptr::null_mut(),
                #[cfg(has_system_libs)]
                poll_timer: std::ptr::null_mut(),
                #[cfg(has_system_libs)]
                chores_timer: std::ptr::null_mut(),
                #[cfg(has_system_libs)]
                quit_defer: std::ptr::null_mut(),
            }),
            listeners: RefCell::new(AppListeners::default()),
            post_chore_flags: Arc::new(AtomicU8::new(0)),
        });

        #[cfg(has_system_libs)]
        if lm_fd >= 0 && !event.is_null() {
            let mut src = std::ptr::null_mut();
            // SAFETY: `event` is live, `lm_fd` is owned by `app`, and `Drop` unrefs `lm_event_source`.
            unsafe {
                sd_event_add_io(
                    event,
                    &mut src,
                    lm_fd,
                    libc_sys::EPOLLIN,
                    Some(Self::on_lm_event_fd),
                    Rc::as_ptr(&app) as *mut c_void,
                );
            }
            app.state.borrow_mut().lm_event_source = src;
        }

        app
    }

    pub fn with_core<R>(&self, f: impl FnOnce(&Core) -> R) -> R {
        let guard = self.core.borrow();
        f(guard.as_ref().expect("Core already dropped"))
    }

    pub fn with_core_mut<R>(&self, f: impl FnOnce(&mut Core) -> R) -> R {
        let mut guard = self.core.borrow_mut();
        f(guard.as_mut().expect("Core already dropped"))
    }

    pub fn ui_language(&self) -> Lang {
        self.state.borrow().ui_language
    }

    pub fn event_loop(&self) -> EventLoopPtr {
        self.event
    }

    pub fn options(&self) -> &AppOptions {
        &self.shared.options
    }

    pub fn set_popup_controller(&self, popup: Option<Rc<PopupController>>) {
        self.state.borrow_mut().popup_controller = popup;
    }

    pub fn popup_controller(&self) -> Option<Rc<PopupController>> {
        self.state.borrow().popup_controller.clone()
    }

    pub fn config_dir(&self) -> PathBuf {
        self.shared.config_dir()
    }

    pub fn settings_path(&self) -> PathBuf {
        self.shared.settings_path()
    }

    pub fn user_data_dir(&self) -> PathBuf {
        self.shared.user_data_dir()
    }

    pub fn zh_user_dir(&self) -> PathBuf {
        self.shared.zh_user_dir()
    }

    pub fn ja_user_dir(&self) -> PathBuf {
        self.shared.ja_user_dir()
    }

    pub fn tray_icon_dir(&self) -> PathBuf {
        let p = self.locate_asset("tray");
        if !p.is_empty() {
            PathBuf::from(p)
        } else {
            PathBuf::from("/usr/share/sebtype/tray")
        }
    }

    pub fn locate_asset(&self, relative_name: &str) -> String {
        self.shared.locate_asset(relative_name)
    }

    pub fn active_app_id(&self) -> String {
        self.state.borrow().active_app_id.clone()
    }

    pub fn focus_app(&self, app: &str, preserve_shift: bool) {
        if let Some(popup) = self.popup_controller() {
            popup.collapse(true);
        }
        self.state.borrow_mut().active_app_id = app.to_string();
        self.with_core_mut(|c| c.focus_app(app, preserve_shift));
        self.update_status();
    }

    pub fn rebind_app(&self, app: &str) {
        self.state.borrow_mut().active_app_id = app.to_string();
        self.with_core_mut(|c| c.rebind_app(app));
        self.update_status();
    }

    pub fn forget_app(&self, app: &str) {
        {
            let mut st = self.state.borrow_mut();
            if st.active_app_id == app {
                st.active_app_id.clear();
            }
        }
        self.with_core_mut(|c| c.forget_app(app));
    }

    pub fn set_active_frontend(&self, sink: &Rc<dyn FrontendSink>) {
        self.state.borrow_mut().active_frontend = Some(Rc::downgrade(sink));
    }

    pub fn clear_active_frontend(&self, sink: &Rc<dyn FrontendSink>) {
        let matched = {
            let mut st = self.state.borrow_mut();
            let same = st
                .active_frontend
                .as_ref()
                .and_then(|w| w.upgrade())
                .map(|cur| Rc::ptr_eq(&cur, sink))
                .unwrap_or(false);
            if same {
                st.active_frontend = None;
                true
            } else {
                false
            }
        };
        if matched {
            self.disarm_wait_timer();
        }
    }

    pub fn active_frontend(&self) -> Option<Rc<dyn FrontendSink>> {
        self.state
            .borrow()
            .active_frontend
            .as_ref()
            .and_then(|w| w.upgrade())
    }

    pub fn process_key(&self, key: &Key, sink: Option<&Rc<dyn FrontendSink>>) -> bool {
        let target = sink.cloned().or_else(|| self.active_frontend());
        if let Some(t) = &target {
            if types_text(key) {
                t.hide_notice();
            }
        }
        if let Some(popup) = self.popup_controller() {
            if popup.handle_key(key) {
                return true;
            }
        }
        let taken = self.with_core_mut(|c| c.key(key));
        self.update(target.as_ref(), false);
        taken
    }

    pub fn update(&self, sink: Option<&Rc<dyn FrontendSink>>, show_current: bool) {
        let target = sink.cloned().or_else(|| self.active_frontend());
        let (notice, delete_before, commit, list_coming, lang, pinyin_row) =
            self.with_core_mut(|c| {
                if show_current {
                    c.announce();
                }
                let notice = c.take_notice(true);
                let delete_before = c.take_edit().delete_before;
                let commit = c.take_commit();
                let lang = c.language();
                let pinyin_row = c.settings().pinyin_row;
                let list_coming = c.running(lang).map(|e| e.list_coming()).unwrap_or(false);
                (notice, delete_before, commit, list_coming, lang, pinyin_row)
            });

        let immediate = delete_before != 0 || !commit.is_empty() || !notice.is_empty();
        let wait_over = self.state.borrow().wait_over;

        if !immediate && list_coming && !wait_over {
            let need_arm = {
                let mut st = self.state.borrow_mut();
                if !st.waiting {
                    st.waiting = true;
                    true
                } else {
                    false
                }
            };
            if need_arm {
                self.arm_wait_timer();
            }
            if let Some(t) = &target {
                if !t.wants_preedit_in_panel(lang, pinyin_row) {
                    let (preedit, unfinished) =
                        self.with_core_mut(|c| (c.preedit(), c.unfinished()));
                    let u = PanelUpdate {
                        preedit,
                        unfinished,
                        preedit_in_panel: false,
                        hold_panel: true,
                        ..PanelUpdate::default()
                    };
                    t.apply_update(&u);
                }
            }
            self.update_status();
            return;
        }

        self.disarm_wait_timer();
        if let Some(t) = &target {
            let (preedit, unfinished, aux, page) =
                self.with_core_mut(|c| (c.preedit(), c.unfinished(), c.aux(), c.page()));
            let u = PanelUpdate {
                delete_before,
                commit,
                preedit,
                unfinished,
                aux,
                page,
                notice,
                preedit_in_panel: t.wants_preedit_in_panel(lang, pinyin_row),
                hold_panel: false,
            };
            t.apply_update(&u);
        }
        self.update_status();
    }

    pub fn update_status(&self) {
        let (icon, lang, alt) = self.with_core_mut(|c| (c.icon(), c.language(), c.alternate()));
        let changed = {
            let mut st = self.state.borrow_mut();
            if icon != st.last_icon || lang != st.last_lang || alt != st.last_alternate {
                st.last_icon = icon.clone();
                st.last_lang = lang;
                st.last_alternate = alt;
                true
            } else {
                false
            }
        };
        if changed {
            self.notify_status_listeners();
        }

        #[cfg(has_system_libs)]
        {
            if icon.ends_with("-wait") {
                let poll = self.state.borrow().poll_timer;
                let mut enabled = SD_EVENT_OFF;
                if !poll.is_null() {
                    // SAFETY: `poll` is a live `sd_event_source*`.
                    unsafe {
                        sd_event_source_get_enabled(poll, &mut enabled);
                    }
                }
                if enabled == SD_EVENT_OFF {
                    self.arm_poll_timer();
                }
            } else {
                let poll = self.state.borrow().poll_timer;
                if !poll.is_null() {
                    // SAFETY: `poll` is a live `sd_event_source*`.
                    unsafe {
                        sd_event_source_set_enabled(poll, SD_EVENT_OFF);
                    }
                }
            }
        }
    }

    pub fn select_language(&self, lang: Lang) {
        if let Some(popup) = self.popup_controller() {
            popup.collapse(true);
        }
        self.with_core_mut(|c| c.select_language(lang));
        self.update(None, false);
    }

    pub fn select_language_id(&self, id: &str) {
        self.select_language(Self::lang_from_id(id));
    }

    pub fn toggle_language(&self) {
        if let Some(popup) = self.popup_controller() {
            popup.collapse(true);
        }
        self.with_core_mut(|c| c.toggle_language());
        self.update(None, false);
    }

    pub fn cycle_language(&self, steps: i32) {
        if steps == 0 {
            return;
        }
        let next_lang = self.with_core(|c| {
            let langs = &c.settings().languages;
            if langs.len() <= 1 {
                return None;
            }
            let cur = langs.iter().position(|&l| l == c.language()).unwrap_or(0) as isize;
            let n = langs.len() as isize;
            let next = ((cur + steps as isize) % n + n) % n;
            Some(langs[next as usize])
        });
        if let Some(l) = next_lang {
            self.select_language(l);
        }
    }

    pub fn activate_menu_item(&self, item: &MenuItem) {
        self.with_core_mut(|c| c.activate(item));
        self.update(None, false);
    }

    pub fn forget_id(&self, id: &str) -> String {
        if id != "zh" && id != "wb" && id != "ja" {
            return format!("no language to forget: '{id}' (zh, wb, or ja)");
        }
        self.forget(Self::lang_from_id(id))
    }

    pub fn forget(&self, lang: Lang) -> String {
        let err = self.with_core_mut(|c| {
            let Some(e) = c.engine(lang) else {
                c.clear_recent_context();
                return String::new();
            };
            if lang == Lang::Japanese {
                e.save();
                e.deploy();
            }
            c.forget_lang(lang);
            c.engine(lang)
                .map(|eng| eng.forget_error().to_string())
                .unwrap_or_default()
        });

        self.update(None, false);
        self.update_status();
        err
    }

    pub fn reload_config(&self) {
        let next = Self::read_settings_from(&self.shared, self.shared.has_migrated_japanese());
        self.with_core_mut(|c| {
            c.set_settings(next);
            if let Some(ja) = c.running(Lang::Japanese) {
                ja.save();
                ja.deploy();
            }
        });
        let cbs = self.listeners.borrow().config_reload.clone();
        for cb in cbs {
            cb();
        }
        self.notify_status_listeners();
        self.update(None, false);
    }

    pub fn deploy(&self, idle: bool) {
        if idle {
            let flags = Arc::clone(&self.post_chore_flags);
            self.when_idle(Chore::Deploy, move |c| {
                for l in [Lang::Chinese, Lang::Wubi] {
                    if c.settings().languages.contains(&l) {
                        c.engine(l);
                    }
                }
                if let Some(ja) = c.running(Lang::Japanese) {
                    ja.save();
                }
                c.for_each_engine(|e| e.deploy());
                flags.fetch_or(POST_CHORE_DEPLOY, Ordering::Release);
            });
        } else {
            self.with_core_mut(|c| {
                for l in [Lang::Chinese, Lang::Wubi] {
                    if c.settings().languages.contains(&l) {
                        c.engine(l);
                    }
                }
                if let Some(ja) = c.running(Lang::Japanese) {
                    ja.save();
                }
                c.for_each_engine(|e| e.deploy());
            });
            self.update_status();
        }
    }

    pub fn reload_japanese(&self, idle: bool) {
        if idle {
            let flags = Arc::clone(&self.post_chore_flags);
            self.when_idle(Chore::ReloadJapanese, move |c| {
                if let Some(ja) = c.running(Lang::Japanese) {
                    ja.save();
                    ja.deploy();
                }
                flags.fetch_or(POST_CHORE_RELOAD_JA, Ordering::Release);
            });
        } else {
            self.with_core_mut(|c| {
                if let Some(ja) = c.running(Lang::Japanese) {
                    ja.save();
                    ja.deploy();
                }
            });
            self.update(None, false);
        }
    }

    pub fn save(&self, immediate: bool) {
        if immediate {
            self.with_core_mut(|c| c.for_each_engine(|e| e.save()));
        } else {
            self.when_idle(Chore::Save, |c| c.for_each_engine(|e| e.save()));
        }
    }

    pub fn soft_restart(&self) {
        self.save(true);
        self.with_core_mut(|c| {
            c.stop(Lang::Chinese);
            c.stop(Lang::Wubi);
            c.stop(Lang::Japanese);
        });
        self.disarm_wait_timer();
        self.reload_config();
        let cbs = self.listeners.borrow().restart.clone();
        for cb in cbs {
            cb();
        }
    }

    pub fn request_quit(&self) {
        #[cfg(has_system_libs)]
        {
            if self.event.is_null() {
                return;
            }
            let quit = self.state.borrow().quit_defer;
            if quit.is_null() {
                let mut src = std::ptr::null_mut();
                // SAFETY: `self.event` is live and `Drop` unrefs `quit_defer`.
                unsafe {
                    sd_event_add_defer(
                        self.event,
                        &mut src,
                        Some(Self::on_quit_defer),
                        (self as *const Self) as *mut c_void,
                    );
                }
                self.state.borrow_mut().quit_defer = src;
            } else {
                // SAFETY: `quit` is a live `sd_event_source*`.
                unsafe {
                    sd_event_source_set_enabled(quit, SD_EVENT_ONESHOT);
                }
            }
        }
    }

    pub fn shutdown(&self) {
        {
            let mut st = self.state.borrow_mut();
            if st.shut_down {
                return;
            }
            st.shut_down = true;
        }
        if let Some(core) = self.core.borrow_mut().as_mut() {
            core.for_each_engine(|e| e.save());
        }
    }

    pub fn debug_info(&self) -> String {
        let mut out = String::new();
        let lang = self.with_core(|c| c.language());
        let active_app = self.active_app_id();
        let _ = writeln!(out, "version={}", self.shared.options.version);
        let _ = writeln!(out, "pid={}", libc_sys::getpid_portable());
        let _ = writeln!(
            out,
            "headless={}",
            if self.shared.options.headless {
                "true"
            } else {
                "false"
            }
        );
        let _ = writeln!(
            out,
            "kwin_managed={}",
            if self.shared.options.kwin_managed {
                "true"
            } else {
                "false"
            }
        );
        let _ = writeln!(out, "language={}", lang_id(lang));
        let _ = writeln!(out, "active_app={active_app}");
        let _ = writeln!(out, "config_dir={}", self.config_dir().display());
        let _ = writeln!(out, "user_data_dir={}", self.user_data_dir().display());

        let contributors = self.listeners.borrow().debug_info.clone();
        for cb in contributors {
            cb(&mut out);
        }
        out
    }

    pub fn add_status_listener(&self, cb: Rc<dyn Fn()>) {
        self.listeners.borrow_mut().status.push(cb);
    }

    pub fn add_config_reload_listener(&self, cb: Rc<dyn Fn()>) {
        self.listeners.borrow_mut().config_reload.push(cb);
    }

    pub fn add_restart_listener(&self, cb: Rc<dyn Fn()>) {
        self.listeners.borrow_mut().restart.push(cb);
    }

    pub fn add_debug_info_contributor(&self, cb: Rc<dyn Fn(&mut String)>) {
        self.listeners.borrow_mut().debug_info.push(cb);
    }

    pub fn icon_name(icon: &str) -> String {
        format!("sebtype-{icon}")
    }

    pub fn lang_from_id(id: &str) -> Lang {
        for l in [Lang::English, Lang::Chinese, Lang::Wubi, Lang::Japanese] {
            if id == lang_id(l) {
                return l;
            }
        }
        Lang::English
    }

    fn read_settings_from(shared: &AppSharedConfig, default_japanese: bool) -> Settings {
        let text = fs::read(shared.settings_path())
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let mut s = Settings::parse(&text);
        if s.traditional.is_none() {
            s.traditional = Some(false);
        }
        if s.full_width_punctuation.is_none() {
            s.full_width_punctuation = Some(true);
        }
        if s.emoji.is_none() {
            s.emoji = Some(true);
        }
        if default_japanese && s.half_width_space.is_none() {
            s.half_width_space = Some(false);
        }
        s
    }

    fn notify_status_listeners(&self) {
        let cbs = self.listeners.borrow().status.clone();
        for cb in cbs {
            cb();
        }
    }

    fn when_idle(&self, chore: Chore, work: impl FnOnce(&mut Core) + Send + 'static) {
        self.with_core_mut(|c| c.when_idle(chore, work));
        self.arm_chores_timer(0);
    }

    fn arm_wait_timer(&self) {
        #[cfg(has_system_libs)]
        {
            if self.event.is_null() {
                return;
            }
            let mut now_us: u64 = 0;
            // SAFETY: `self.event` is live; `Drop` unrefs `wait_timer`.
            unsafe {
                sd_event_now(self.event, libc_sys::CLOCK_MONOTONIC, &mut now_us);
            }
            let hold_us = LIST_WAIT.as_micros() as u64;
            let wait_timer = self.state.borrow().wait_timer;
            if wait_timer.is_null() {
                let mut src = std::ptr::null_mut();
                // SAFETY: `self.event` is live and `Drop` unrefs `wait_timer`.
                unsafe {
                    sd_event_add_time(
                        self.event,
                        &mut src,
                        libc_sys::CLOCK_MONOTONIC,
                        now_us + hold_us,
                        1000,
                        Some(Self::on_wait_timeout),
                        (self as *const Self) as *mut c_void,
                    );
                }
                self.state.borrow_mut().wait_timer = src;
            } else {
                // SAFETY: `wait_timer` is a live `sd_event_source*`.
                unsafe {
                    sd_event_source_set_time(wait_timer, now_us + hold_us);
                    sd_event_source_set_enabled(wait_timer, SD_EVENT_ONESHOT);
                }
            }
        }
    }

    fn disarm_wait_timer(&self) {
        let mut st = self.state.borrow_mut();
        st.waiting = false;
        st.wait_over = false;
        #[cfg(has_system_libs)]
        if !st.wait_timer.is_null() {
            // SAFETY: `st.wait_timer` is a live `sd_event_source*`.
            unsafe {
                sd_event_source_set_enabled(st.wait_timer, SD_EVENT_OFF);
            }
        }
    }

    #[cfg(has_system_libs)]
    fn arm_poll_timer(&self) {
        if self.event.is_null() {
            return;
        }
        let mut now_us: u64 = 0;
        // SAFETY: `self.event` is live.
        unsafe {
            sd_event_now(self.event, libc_sys::CLOCK_MONOTONIC, &mut now_us);
        }
        let poll_us: u64 = 500_000;
        let poll_timer = self.state.borrow().poll_timer;
        if poll_timer.is_null() {
            let mut src = std::ptr::null_mut();
            // SAFETY: `self.event` is live and `Drop` unrefs `poll_timer`.
            unsafe {
                sd_event_add_time(
                    self.event,
                    &mut src,
                    libc_sys::CLOCK_MONOTONIC,
                    now_us + poll_us,
                    50_000,
                    Some(Self::on_poll_timeout),
                    (self as *const Self) as *mut c_void,
                );
            }
            self.state.borrow_mut().poll_timer = src;
        } else {
            // SAFETY: `poll_timer` is a live `sd_event_source*`.
            unsafe {
                sd_event_source_set_time(poll_timer, now_us + poll_us);
                sd_event_source_set_enabled(poll_timer, SD_EVENT_ONESHOT);
            }
        }
    }

    fn arm_chores_timer(&self, delay_us: u64) {
        #[cfg(not(has_system_libs))]
        let _ = delay_us;
        #[cfg(has_system_libs)]
        {
            if self.event.is_null() {
                return;
            }
            let mut now_us: u64 = 0;
            // SAFETY: `self.event` is live.
            unsafe {
                sd_event_now(self.event, libc_sys::CLOCK_MONOTONIC, &mut now_us);
            }
            let chores_timer = self.state.borrow().chores_timer;
            if chores_timer.is_null() {
                let mut src = std::ptr::null_mut();
                // SAFETY: `self.event` is live and `Drop` unrefs `chores_timer`.
                unsafe {
                    sd_event_add_time(
                        self.event,
                        &mut src,
                        libc_sys::CLOCK_MONOTONIC,
                        now_us + delay_us,
                        100_000,
                        Some(Self::on_chores_timeout),
                        (self as *const Self) as *mut c_void,
                    );
                }
                self.state.borrow_mut().chores_timer = src;
            } else {
                // SAFETY: `chores_timer` is a live `sd_event_source*`.
                unsafe {
                    sd_event_source_set_time(chores_timer, now_us + delay_us);
                    sd_event_source_set_enabled(chores_timer, SD_EVENT_ONESHOT);
                }
            }
        }
    }

    #[cfg(has_system_libs)]
    fn model_ready(&self, lang: Lang) {
        let should_update = self.active_frontend().is_some()
            && self.with_core_mut(|c| c.language() == lang && c.running(lang).is_some());
        if should_update {
            self.update(None, false);
        }
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_lm_event_fd(
        _src: *mut sd_event_source,
        fd: std::ffi::c_int,
        _revents: u32,
        userdata: *mut c_void,
    ) -> std::ffi::c_int {
        let this = &*(userdata as *const SebTypeApp);
        let mut val: u64 = 0;
        while libc_sys::read(
            fd,
            (&mut val as *mut u64) as *mut c_void,
            std::mem::size_of::<u64>(),
        ) > 0
        {}
        let mask = this.shared.ready_mask.swap(0, Ordering::AcqRel);
        if (mask & 1) != 0 {
            this.model_ready(Lang::Chinese);
        }
        if (mask & 2) != 0 {
            this.model_ready(Lang::Japanese);
        }
        if (mask & 4) != 0 {
            this.model_ready(Lang::Wubi);
        }
        0
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_wait_timeout(
        _src: *mut sd_event_source,
        _usec: u64,
        userdata: *mut c_void,
    ) -> std::ffi::c_int {
        let this = &*(userdata as *const SebTypeApp);
        if let Some(fe) = this.active_frontend() {
            this.state.borrow_mut().wait_over = true;
            this.update(Some(&fe), false);
        } else {
            this.state.borrow_mut().waiting = false;
        }
        0
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_poll_timeout(
        _src: *mut sd_event_source,
        _usec: u64,
        userdata: *mut c_void,
    ) -> std::ffi::c_int {
        let this = &*(userdata as *const SebTypeApp);
        this.update_status();
        let icon = this.with_core_mut(|c| c.icon());
        if !icon.ends_with("-wait") {
            if let Some(fe) = this.active_frontend() {
                fe.hide_notice();
            }
        }
        0
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_chores_timeout(
        _src: *mut sd_event_source,
        _usec: u64,
        userdata: *mut c_void,
    ) -> std::ffi::c_int {
        let this = &*(userdata as *const SebTypeApp);
        let more = this.with_core_mut(|c| c.run_chores());
        let post = this.post_chore_flags.swap(0, Ordering::AcqRel);
        if (post & POST_CHORE_DEPLOY) != 0 {
            this.update_status();
        }
        if (post & POST_CHORE_RELOAD_JA) != 0 {
            this.update(None, false);
        }
        if more {
            this.arm_chores_timer(1_000_000);
        }
        0
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_quit_defer(
        _src: *mut sd_event_source,
        userdata: *mut c_void,
    ) -> std::ffi::c_int {
        let this = &*(userdata as *const SebTypeApp);
        this.shutdown();
        sd_event_exit(this.event, 0);
        0
    }
}

impl Drop for SebTypeApp {
    fn drop(&mut self) {
        self.shutdown();
        // Drop Core and join all engine worker threads before closing eventfd / sd-event sources.
        *self.core.borrow_mut() = None;
        #[cfg(has_system_libs)]
        {
            let mut st = self.state.borrow_mut();
            // SAFETY: All event sources are owned `sd_event_source*` handles or null.
            unsafe {
                systemd::unref_event_source(&mut st.lm_event_source);
                systemd::unref_event_source(&mut st.wait_timer);
                systemd::unref_event_source(&mut st.poll_timer);
                systemd::unref_event_source(&mut st.chores_timer);
                systemd::unref_event_source(&mut st.quit_defer);
            }
        }
        #[cfg(target_os = "linux")]
        {
            let fd = self.shared.lm_event_fd.swap(-1, Ordering::AcqRel);
            if fd >= 0 {
                // SAFETY: `fd` is our owned eventfd and all workers/sources referencing it stopped.
                unsafe {
                    libc_sys::close(fd);
                }
            }
        }
    }
}
