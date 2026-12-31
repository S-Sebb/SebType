// SebType Configurator (#72): SebType's settings on the PC. It keeps no settings file of its own: every
// value is read from, and written to, the engines' own files (the ones setup-ime sets up) or SebType's
// sebtype.conf, then the engine is redeployed, restarted or told.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod proxy;
mod setup;
mod setup_common;
#[cfg(target_os = "linux")]
mod setup_linux;
#[cfg(windows)]
mod setup_windows;
mod sync;
mod sync_client;
mod update;

pub use sebtype_client::{
    backup::{self, parse_backup, Backup},
    conf, leveldb, migrate, mozc, patch, proto, rime, write_file, Candidates,
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

use sebtype_ui::i18n::{Locale, Strs};
use sebtype_ui::model::{
    FormFactor, FuzzyItem, JaWordItem, LangId, LangItem, Msg, Page, SubPage, SyncCheck, SyncStatus,
    UiEvent, UiState, UpdateStatus, ZhWordItem,
};
use sebtype_ui::rune::{AppHandle, FileDialogOptions, TextEdit};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Condvar, Mutex, MutexGuard, OnceLock,
    },
    time::{Duration, Instant},
};

static CONFIGURATOR_EV_TX: OnceLock<mpsc::Sender<Vec<UiEvent>>> = OnceLock::new();

fn drain_configurator_events(state: &mut UiState) {
    state.track_credential_edits();
    let evs = state.drain_events();
    if !evs.is_empty() {
        if let Some(tx) = CONFIGURATOR_EV_TX.get() {
            let _ = tx.send(evs);
        }
    }
}

pub(crate) fn locale() -> Locale {
    let system = sys_locale::get_locale().unwrap_or_default();
    Locale::from_tag(&system)
}

/// A window string in the window's language, for text shown outside it (the update's notification).
pub(crate) fn tr(english: &str) -> String {
    sebtype_ui::i18n::tr_by_en(locale(), english)
}

type Toast = (Msg, String);

fn say(msg: Msg) -> Toast {
    (msg, String::new())
}
fn err(e: impl std::fmt::Display) -> Toast {
    (Msg::Failed, e.to_string())
}

static TOAST_GEN: AtomicU64 = AtomicU64::new(0);

fn toast(handle: &AppHandle<UiState>, (msg, arg): Toast) {
    if msg == Msg::None {
        return;
    }
    let gen = TOAST_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    handle.update(move |st, _| {
        st.toast = msg;
        st.toast_arg = arg;
    });
    let h = handle.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(2600));
        if TOAST_GEN.load(Ordering::SeqCst) == gen {
            h.update(|st, _| {
                st.toast = Msg::None;
                st.toast_arg.clear();
            });
        }
    });
}

type Job = Box<dyn FnOnce() -> Result<Toast, Toast> + Send>;

/// Runs jobs one after another off the window's thread, and shows each one's outcome.
fn worker(handle: AppHandle<UiState>) -> mpsc::Sender<Job> {
    let (tx, rx) = mpsc::channel::<Job>();
    std::thread::spawn(move || {
        for job in rx {
            let (Ok(t) | Err(t)) = job();
            if t.0 != Msg::None {
                toast(&handle, t);
            }
        }
    });
    tx
}

/// Shared mirror of the controller's authoritative settings & shown word lists so background jobs
/// have exact snapshots even across optimistic UI mutations.
#[derive(Clone)]
struct ControllerMirror {
    langs: Vec<(String, bool)>,
    chinese: rime::Chinese,
    japanese: mozc::Japanese,
    candidates: Candidates,
    learn: bool,
    zh_shown: Vec<rime::Word>,
    ja_shown: Vec<mozc::Word>,
}

impl ControllerMirror {
    fn from_platform() -> Self {
        let (rime_dir, mozc_dir) = (platform::rime_dir(), platform::mozc_dir());
        Self {
            langs: vec![
                ("en".into(), true),
                ("zh".into(), true),
                ("ja".into(), true),
                ("wb".into(), false),
            ],
            chinese: platform::chinese_settings(),
            japanese: platform::japanese_settings(),
            candidates: platform::candidates(),
            learn: platform::learning() && !migrate::old_learning_off(&rime_dir, &mozc_dir),
            zh_shown: platform::zh_words(),
            ja_shown: platform::ja_words(),
        }
    }

    fn apply_to_ui(&self, st: &mut UiState) {
        st.zh_available = platform::zh_available();
        st.ja_available = platform::ja_available();
        st.zh_traditional = self.chinese.traditional;
        st.zh_full_punct = self.chinese.full_width_punctuation;
        st.zh_emoji = self.chinese.emoji;
        st.wubi_pinyin_fallback = self.chinese.wubi_pinyin_fallback;
        st.wubi_dynamic_freq = self.chinese.wubi_dynamic_freq;
        st.page_size = self.chinese.page_size;
        st.learn = self.learn;
        st.ja_half_space = self.japanese.half_width_space;
        st.fuzzy = (0..rime::FUZZY.len())
            .map(|i| FuzzyItem {
                label: rime::fuzzy_label(i),
                on: self.chinese.fuzzy.get(i).copied().unwrap_or(false),
            })
            .collect();
        st.zh_words = self
            .zh_shown
            .iter()
            .map(|w| ZhWordItem {
                word: w.word.clone(),
                code: w.pinyin.clone(),
            })
            .collect();
        st.ja_words = self
            .ja_shown
            .iter()
            .map(|w| JaWordItem {
                reading: w.reading.clone(),
                word: w.word.clone(),
                pos: w.pos,
                raw_pos: None,
            })
            .collect();
        st.vertical = self.candidates.vertical;
        st.font_size = self.candidates.font_size;
        st.picnic = self.candidates.picnic;
        st.pinyin_row = self.candidates.pinyin_row;
    }
}

fn apply_chinese(c: rime::Chinese) -> Result<Toast, Toast> {
    if platform::save_chinese_settings(&c).map_err(err)? {
        platform::redeploy_rime().map_err(err)?;
        return Ok(say(Msg::ZhRedeployed));
    }
    Ok(say(Msg::Applied))
}

/// The Keyboard page's candidate settings, and setup's Common settings page's (#444): Chinese page
/// size, then the window's look in the platform's.
pub(crate) fn save_candidates(c: &rime::Chinese, k: &Candidates) -> std::io::Result<()> {
    platform::save_chinese_settings(c)?;
    platform::set_candidates(k)?;
    Ok(())
}

fn apply_japanese(j: mozc::Japanese) -> Result<Toast, Toast> {
    if platform::save_japanese_settings(&j).map_err(err)? {
        platform::restart_mozc();
        return Ok(say(Msg::JaNextTime));
    }
    Ok(say(Msg::Applied))
}

/// Learning in sebtype.conf, which the input method applies at once. Then an older Configurator's learning
/// off in Rime's and Mozc's own settings, which hid the learned words too (#374), goes: only once the
/// input method has the choice, or the engine it restarts would learn.
fn apply_learning(on: bool) -> std::io::Result<()> {
    platform::set_learning(on)?;
    drop_old_learning()
}

/// The engines read their settings again once typing is idle, as a sync's pull has them do (#373): a
/// start of the Configurator, or a scheduled sync, keeps what is being typed.
fn drop_old_learning() -> std::io::Result<()> {
    let pending = platform::sebtype_dir().join("learning-migration-pending");
    migrate::drop_old(
        &platform::rime_dir(),
        &platform::mozc_dir(),
        &pending,
        |e| match e {
            migrate::Engine::Rime => platform::queue_rime_redeploy(),
            migrate::Engine::Mozc => platform::restart_mozc_when_idle(),
        },
    )
}

fn migrate_chinese_store_locked() -> std::io::Result<bool> {
    sync::words_locked(|| {
        migrate::migrate_rime_to_store(
            &platform::rime_dir(),
            &platform::zh_dir(),
            &platform::conf_path(),
            Some(&platform::sync_bridge_dir()),
        )
    })?
}

fn migrate_japanese_store_locked() -> std::io::Result<bool> {
    sync::words_locked(|| {
        migrate::migrate_mozc_to_store(
            &platform::mozc_dir(),
            &platform::ja_dir(),
            &platform::conf_path(),
            Some(&platform::rime_dir()),
        )
    })?
}

fn migrate_stores_locked() -> std::io::Result<()> {
    let zh_err = migrate_chinese_store_locked().err();
    let ja_err = migrate_japanese_store_locked().err();
    if let Some(e) = &zh_err {
        eprintln!("chinese-store migration: {e}");
    }
    if let Some(e) = &ja_err {
        eprintln!("japanese-store migration: {e}");
    }
    if let Some(e) = zh_err.or(ja_err) {
        return Err(e);
    }
    Ok(())
}

/// An older Configurator's learning off moves into sebtype.conf (#374), and legacy Rime / Mozc
/// learned words, My words, and settings migrate once into SebType's native stores + `sebtype.conf`
/// (#564, #565): at every start and from setup (--migrate) on an upgrade.
fn migrate_learning() -> std::io::Result<()> {
    let store_err = migrate_stores_locked().err();
    let learn_res = if migrate::old_learning_off(&platform::rime_dir(), &platform::mozc_dir()) {
        apply_learning(false)
    } else {
        drop_old_learning()
    };
    if let Some(e) = store_err {
        if learn_res.is_ok() {
            return Err(e);
        }
    }
    learn_res
}

fn set_langs_in_ui(
    handle: &AppHandle<UiState>,
    mirror: &Arc<Mutex<ControllerMirror>>,
    list: Vec<(String, bool)>,
) {
    if let Ok(mut m) = mirror.lock() {
        m.langs = list.clone();
    }
    handle.update(move |st, _| {
        st.langs = list
            .into_iter()
            .map(|(id, on)| LangItem { id, on })
            .collect();
        st.langs_ready = true;
    });
}

fn show_zh_in_ui(
    handle: &AppHandle<UiState>,
    mirror: &Arc<Mutex<ControllerMirror>>,
    words: Vec<rime::Word>,
) {
    if let Ok(mut m) = mirror.lock() {
        m.zh_shown = words.clone();
    }
    let items: Vec<ZhWordItem> = words
        .into_iter()
        .map(|w| ZhWordItem {
            word: w.word,
            code: w.pinyin,
        })
        .collect();
    handle.update(move |st, _| {
        st.zh_words = items;
    });
}

fn show_ja_in_ui(
    handle: &AppHandle<UiState>,
    mirror: &Arc<Mutex<ControllerMirror>>,
    words: Vec<mozc::Word>,
) {
    if let Ok(mut m) = mirror.lock() {
        m.ja_shown = words.clone();
    }
    let items: Vec<JaWordItem> = words
        .into_iter()
        .map(|w| JaWordItem {
            reading: w.reading,
            word: w.word,
            pos: w.pos,
            raw_pos: None,
        })
        .collect();
    handle.update(move |st, _| {
        st.ja_words = items;
    });
}

/// The outcome of a Delete in the file: when My words had changed since they were shown, nothing
/// was saved, and the lists show them as they are now.
fn saved_or_reload(
    handle: &AppHandle<UiState>,
    mirror: &Arc<Mutex<ControllerMirror>>,
    saved: bool,
) -> Result<(), Toast> {
    if saved {
        return Ok(());
    }
    show_zh_in_ui(handle, mirror, platform::zh_words());
    show_ja_in_ui(handle, mirror, platform::ja_words());
    Err(say(Msg::WordsChanged))
}

fn export_to_path(backup: Backup, path: std::path::PathBuf) -> Result<Toast, Toast> {
    std::fs::write(&path, serde_json::to_string_pretty(&backup).map_err(err)?).map_err(err)?;
    Ok((Msg::Exported, path.display().to_string()))
}

fn import_from_path(path: std::path::PathBuf) -> Result<Backup, Toast> {
    let mut b = parse_backup(&std::fs::read_to_string(path).map_err(err)?).map_err(err)?;
    if b.sebtype_configurator != 1 {
        return Err(say(Msg::NotABackup));
    }
    if platform::zh_available() {
        platform::save_chinese_settings(&b.chinese).map_err(err)?;
        sync::words_locked(|| platform::save_zh_words(&b.chinese_words))
            .and_then(|r| r)
            .map_err(err)?;
        platform::redeploy_rime().map_err(err)?;
    }
    if platform::ja_available() {
        platform::save_japanese_settings(&b.japanese).map_err(err)?;
        sync::words_locked(|| platform::save_ja_words(&b.japanese_words))
            .and_then(|r| r)
            .map_err(err)?;
        platform::restart_mozc();
    }
    platform::set_candidates(&b.candidates).map_err(err)?;
    if !b.languages.is_empty() {
        b.languages = platform::set_langs(&b.languages).map_err(err)?;
    }
    apply_learning(b.learning.unwrap_or(true)).map_err(err)?;
    Ok(b)
}

/// Applies sync's switch, status line, and saved login onto [`UiState`].
fn apply_sync_to_ui(st: &mut UiState, s: &sync::Sync, syncing: bool) {
    st.sync_on = s.enabled;
    st.sync_server = s.server.trim_start_matches("https://").to_string();
    st.sync_user = s.user.clone();
    st.sync_at = chrono::DateTime::from_timestamp(s.at, 0)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    st.sync_status = match (s.enabled, syncing, s.status) {
        (false, _, _) => SyncStatus::Off,
        (true, true, _) => SyncStatus::Syncing,
        (true, false, sync::Status::NotYet) => SyncStatus::NotYet,
        (true, false, sync::Status::Synced) => SyncStatus::Synced,
        (true, false, sync::Status::Offline) => SyncStatus::Offline,
        (true, false, sync::Status::LoginFailed) => SyncStatus::LoginFailed,
    };
}

fn show_sync(handle: &AppHandle<UiState>, s: sync::Sync, syncing: bool) {
    handle.update(move |st, _| apply_sync_to_ui(st, &s, syncing));
}

pub(crate) fn sync_check(c: Option<sync::Check>) -> SyncCheck {
    match c {
        None => SyncCheck::None,
        Some(sync::Check::Connected) => SyncCheck::Connected,
        Some(sync::Check::LoginFailed) => SyncCheck::LoginFailed,
        Some(sync::Check::Unreachable) => SyncCheck::Unreachable,
        Some(sync::Check::NotSebType) => SyncCheck::NotSebType,
        Some(sync::Check::Tls) => SyncCheck::Tls,
    }
}

/// Runs a sync step off the window's thread (a sync can take a while, so not on the settings' worker),
/// then syncs if sync is on, showing "Syncing…" meanwhile.
fn sync_job(
    handle: AppHandle<UiState>,
    step: impl FnOnce() -> Result<sync::Sync, String> + Send + 'static,
) {
    std::thread::spawn(move || {
        let s = match step() {
            Ok(s) => s,
            Err(e) => {
                show_sync(&handle, sync::load(), false);
                toast(&handle, err(e));
                return;
            }
        };
        let enabled = s.enabled;
        show_sync(&handle, s, enabled);
        if enabled {
            let _ = sync::run(false);
            show_sync(&handle, sync::load(), false);
        }
    });
}

/// Generation counter and save lock for update checks/installs so stale background refreshes
/// never overwrite newer cached metadata on disk or in the UI (#765).
static UPDATE_OP: AtomicU64 = AtomicU64::new(0);
static UPDATE_REFRESH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static UPDATE_SAVE_LOCK: Mutex<()> = Mutex::new(());

fn save_check_if_current_with(
    gen: u64,
    found: Option<&update::Available>,
    load: impl FnOnce() -> update::Update,
    save: impl FnOnce(&update::Update) -> std::io::Result<()>,
) -> Option<update::Update> {
    let _guard = UPDATE_SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if UPDATE_OP.load(Ordering::SeqCst) != gen {
        return None;
    }
    let mut u = load();
    update::apply_check(&mut u, found, update::now());
    let _ = save(&u);
    Some(u)
}

fn save_check_if_current(gen: u64, found: Option<&update::Available>) -> Option<update::Update> {
    save_check_if_current_with(gen, found, update::load, update::save)
}

fn save_update_auto_with(
    auto: bool,
    load: impl FnOnce() -> update::Update,
    save: impl FnOnce(&update::Update) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let _guard = UPDATE_SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut u = load();
    u.auto = auto;
    save(&u)
}

fn save_update_auto(auto: bool) -> std::io::Result<()> {
    save_update_auto_with(auto, update::load, update::save)
}

fn apply_update_metadata_to_ui(st: &mut UiState, u: &update::Update) -> Option<String> {
    st.update_checked = chrono::DateTime::from_timestamp(u.checked, 0)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    let installed = platform::installed_version();
    st.update_installed = installed.clone();
    let newer = update::newer(&installed, &u.latest);
    st.update_version = newer.clone().unwrap_or_default();
    st.update_notes = if newer.is_some() {
        update::to_ui_notes(&u.notes)
    } else {
        Vec::new()
    };
    newer
}

fn apply_update_to_ui(st: &mut UiState, u: &update::Update) {
    let newer = apply_update_metadata_to_ui(st, u);
    st.update_progress = 0.0;
    st.update_progress_text.clear();
    st.update_awaiting_uac = false;
    st.update_error.clear();
    st.update_status = match (newer, u.checked) {
        (Some(_), _) => UpdateStatus::Available,
        (None, 0) => UpdateStatus::None,
        (None, _) => UpdateStatus::UpToDate,
    };
}

fn set_update_status_in_ui(st: &mut UiState, status: UpdateStatus, error: String) {
    st.update_status = status;
    st.update_error = error;
    if status != UpdateStatus::Downloading {
        st.update_progress = 0.0;
        st.update_progress_text.clear();
    }
    if status != UpdateStatus::Installing {
        st.update_awaiting_uac = false;
    }
}

fn set_update_status(handle: &AppHandle<UiState>, status: UpdateStatus, error: String) {
    handle.update(move |st, _| set_update_status_in_ui(st, status, error));
}

/// Check now, off the window's thread.
fn check_updates(handle: AppHandle<UiState>, update_status: Arc<Mutex<UpdateStatus>>) {
    {
        let mut cur = update_status.lock().unwrap_or_else(|e| e.into_inner());
        if cur.is_busy() {
            return;
        }
        *cur = UpdateStatus::Checking;
    }
    set_update_status(&handle, UpdateStatus::Checking, String::new());
    let gen = UPDATE_OP.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || match update::check() {
        Ok(found) => {
            if let Some(u) = save_check_if_current(gen, found.as_ref()) {
                let status_ref = update_status.clone();
                handle.update(move |st, _| {
                    if UPDATE_OP.load(Ordering::SeqCst) == gen {
                        apply_update_to_ui(st, &u);
                        *status_ref.lock().unwrap_or_else(|e| e.into_inner()) = st.update_status;
                    }
                });
            }
        }
        Err(e) => {
            if UPDATE_OP.load(Ordering::SeqCst) == gen {
                *update_status.lock().unwrap_or_else(|e| e.into_inner()) = UpdateStatus::Offline;
                set_update_status(&handle, UpdateStatus::Offline, e);
            }
        }
    });
}

/// Guards paginated GitHub release history loads so scroll events never stack duplicate pages.
static RELEASES_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn load_releases_page(handle: AppHandle<UiState>, page: u32) {
    if RELEASES_IN_FLIGHT.swap(true, Ordering::SeqCst) {
        return;
    }
    handle.update(|st, _| {
        st.releases_loading = true;
        st.releases_error.clear();
    });
    std::thread::spawn(move || {
        let res = update::fetch_releases_page(page);
        RELEASES_IN_FLIGHT.store(false, Ordering::SeqCst);
        match res {
            Ok((entries, has_more)) => {
                let ui_entries: Vec<sebtype_ui::model::ReleaseNoteEntry> = entries
                    .into_iter()
                    .map(|e| sebtype_ui::model::ReleaseNoteEntry {
                        version: e.version,
                        lines: update::to_ui_notes(&e.notes),
                    })
                    .collect();
                handle.update(move |st, _| {
                    st.releases_loading = false;
                    st.releases_page = st.releases_page.max(page);
                    st.releases_has_more = has_more;
                    for entry in ui_entries {
                        if !st
                            .release_history
                            .iter()
                            .any(|e| e.version == entry.version)
                        {
                            st.release_history.push(entry);
                        }
                    }
                });
            }
            Err(e) => {
                handle.update(move |st, _| {
                    st.releases_loading = false;
                    st.releases_error = e;
                });
            }
        }
    });
}

/// Silent background refresh when opening About (#765).
fn refresh_updates(handle: AppHandle<UiState>, update_status: Arc<Mutex<UpdateStatus>>) {
    {
        let cur = *update_status.lock().unwrap_or_else(|e| e.into_inner());
        if cur.is_busy() || cur == UpdateStatus::Failed {
            return;
        }
    }
    if !update::should_auto_refresh(&update::load(), update::now()) {
        return;
    }
    if UPDATE_REFRESH_IN_FLIGHT.swap(true, Ordering::SeqCst) {
        return;
    }
    let gen = UPDATE_OP.load(Ordering::SeqCst);
    std::thread::spawn(move || {
        let res = update::check();
        UPDATE_REFRESH_IN_FLIGHT.store(false, Ordering::SeqCst);
        if let Ok(found) = res {
            if let Some(u) = save_check_if_current(gen, found.as_ref()) {
                let status_ref = update_status.clone();
                handle.update(move |st, _| {
                    if UPDATE_OP.load(Ordering::SeqCst) == gen
                        && !st.update_status.is_busy()
                        && st.update_status != UpdateStatus::Failed
                    {
                        apply_update_to_ui(st, &u);
                        *status_ref.lock().unwrap_or_else(|e| e.into_inner()) = st.update_status;
                    }
                });
            }
        }
    });
}

/// Update…: download verified release assets, then run the system installer.
fn install_update(handle: AppHandle<UiState>, update_status: Arc<Mutex<UpdateStatus>>) {
    {
        let mut cur = update_status.lock().unwrap_or_else(|e| e.into_inner());
        if cur.is_busy() {
            return;
        }
        *cur = UpdateStatus::Downloading;
    }
    set_update_status(&handle, UpdateStatus::Downloading, String::new());
    let gen = UPDATE_OP.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let available = match update::check() {
            Ok(Some(a)) => a,
            Ok(None) => {
                if let Some(saved) = save_check_if_current(gen, None) {
                    let status_ref = update_status.clone();
                    handle.update(move |st, _| {
                        if UPDATE_OP.load(Ordering::SeqCst) == gen {
                            apply_update_to_ui(st, &saved);
                            *status_ref.lock().unwrap_or_else(|e| e.into_inner()) =
                                st.update_status;
                        }
                    });
                }
                return;
            }
            Err(e) => {
                *update_status.lock().unwrap_or_else(|e| e.into_inner()) = UpdateStatus::Failed;
                set_update_status(&handle, UpdateStatus::Failed, e);
                return;
            }
        };
        if let Some(saved) = save_check_if_current(gen, Some(&available)) {
            handle.update(move |st, _| {
                if UPDATE_OP.load(Ordering::SeqCst) == gen {
                    apply_update_metadata_to_ui(st, &saved);
                }
            });
        }
        let installed = (|| {
            let dir = update::private_dir().map_err(|e| e.to_string())?;
            let h_prog = handle.clone();
            let installed =
                update::download_with_progress(&available.assets, &dir, move |done, total| {
                    let (frac, text) = update::format_download_progress(done, total);
                    h_prog.update(move |st, _| {
                        if UPDATE_OP.load(Ordering::SeqCst) == gen
                            && st.update_status == UpdateStatus::Downloading
                        {
                            st.update_progress = frac;
                            st.update_progress_text = text;
                        }
                    });
                })
                .and_then(|paths| {
                    *update_status.lock().unwrap_or_else(|e| e.into_inner()) =
                        UpdateStatus::Installing;
                    set_update_status(&handle, UpdateStatus::Installing, String::new());
                    let h_uac = handle.clone();
                    platform::install_update(&paths, move || {
                        h_uac.update(move |st, _| {
                            if UPDATE_OP.load(Ordering::SeqCst) == gen
                                && st.update_status == UpdateStatus::Installing
                            {
                                st.update_awaiting_uac = true;
                            }
                        });
                    })
                    .map_err(|e| e.to_string())
                });
            if cfg!(not(windows)) || installed.is_err() {
                let _ = std::fs::remove_dir_all(&dir);
            }
            installed
        })();
        match installed {
            Err(e) => {
                *update_status.lock().unwrap_or_else(|e| e.into_inner()) = UpdateStatus::Failed;
                set_update_status(&handle, UpdateStatus::Failed, e);
            }
            Ok(()) if cfg!(windows) => {
                handle.quit();
            }
            Ok(()) => {
                *update_status.lock().unwrap_or_else(|e| e.into_inner()) = UpdateStatus::Installed;
                set_update_status(&handle, UpdateStatus::Installed, String::new());
            }
        }
    });
}

fn main() {
    // Which sources the Linux RPM built it from (linux/versions.sh, configurator_sources; "dev" elsewhere).
    if std::env::args().any(|a| a == "--sources") {
        println!("{}", option_env!("SEBTYPE_SOURCES").unwrap_or("dev"));
        return;
    }
    // Linux & Windows account setup, migration, backup, and undo subcommands (#870 Phase 2).
    #[cfg(target_os = "linux")]
    if let Some(i) = std::env::args().position(|a| a == "--setup-linux") {
        let args: Vec<String> = std::env::args().skip(i + 1).collect();
        std::process::exit(setup_linux::run_cli(&args));
    }
    #[cfg(windows)]
    if let Some(i) = std::env::args().position(|a| a == "--setup-windows") {
        let args: Vec<String> = std::env::args().skip(i + 1).collect();
        std::process::exit(setup_windows::run_cli(&args));
    }
    // Disk-only one-time Rime / Mozc -> native store migration called from sebtype-im startup.
    if std::env::args().any(|a| a == "--migrate-stores" || a == "--migrate-chinese-store") {
        let res = migrate_stores_locked();
        std::process::exit(i32::from(res.is_err()));
    }
    if std::env::args().any(|a| a == "--check-updates") {
        std::process::exit(update::scheduled().map_or_else(
            |e| {
                eprintln!("--check-updates: {e}");
                1
            },
            |_| 0,
        ));
    }
    #[cfg(target_os = "linux")]
    if std::env::args().any(|a| a == "--network-changed") {
        std::process::exit(sync::network_changed().map_or(1, |_| 0));
    }
    if let Some(a) = std::env::args().find(|a| a == "--sync" || a == "--sync-before-removal") {
        std::process::exit(sync::run(a == "--sync-before-removal").map_or(1, |_| 0));
    }
    #[cfg(target_os = "linux")]
    if let Err(e) = platform::migrate_classicui() {
        eprintln!("candidates migration: {e}");
    }
    if let Err(e) = platform::migrate_legacy_wubi() {
        eprintln!("wubi migration: {e}");
    }
    let migrated = migrate_learning();
    if let Err(e) = &migrated {
        eprintln!("learning: {e}");
    }
    if std::env::args().any(|a| a == "--migrate") {
        std::process::exit(i32::from(migrated.is_err()));
    }
    if let Some(i) = std::env::args().position(|a| a == "--forget") {
        let arg = std::env::args().nth(i + 1);
        let forgot = match arg.as_deref().and_then(LangId::from_id) {
            Some(LangId::Zh) => platform::forget_rime(),
            Some(LangId::Wb) => platform::forget_wubi(),
            Some(LangId::Ja) => platform::forget_mozc(),
            _ => Err(std::io::Error::other(format!("zh, wb or ja, not {arg:?}"))),
        };
        std::process::exit(forgot.map_or_else(
            |e| {
                eprintln!("--forget: {e}");
                1
            },
            |_| 0,
        ));
    }
    if let Some(i) = std::env::args().position(|a| a == "--learning") {
        let on = std::env::args().nth(i + 1).as_deref() == Some("on");
        std::process::exit(match apply_learning(on) {
            Ok(_) => 0,
            Err(e) => {
                eprintln!("--learning: {e}");
                1
            }
        });
    }
    if std::env::args().any(|a| a == "--save-login") {
        let mut lines = std::io::stdin().lines().map_while(Result::ok);
        let mut line = || lines.next().unwrap_or_default();
        let (server, user, password) = (line(), line(), line());
        let saved = sync::normalize_server(&server)
            .ok_or("not an https address".to_string())
            .and_then(|server| sync::save_login(server, user.trim().to_string(), &password));
        std::process::exit(match saved {
            Ok(_) => 0,
            Err(e) => {
                eprintln!("--save-login: {e}");
                1
            }
        });
    }
    if let Some(i) = std::env::args().position(|a| a == "--common-settings") {
        let args: Vec<String> = std::env::args().skip(i + 1).collect();
        let done = match args.first().map(String::as_str) {
            Some("get") => args.get(1).map_or_else(
                || Err(std::io::Error::other("missing file path")),
                |file| std::fs::write(file, setup::Common::load().to_lines()),
            ),
            Some("set") => setup::Common::load_for(args.iter().any(|a| a == "--upgrade"))
                .with(&args[1..])
                .save(),
            other => Err(std::io::Error::other(format!("get or set, not {other:?}"))),
        };
        std::process::exit(done.map_or_else(
            |e| {
                eprintln!("--common-settings: {e}");
                1
            },
            |_| 0,
        ));
    }
    // Linux Picnic-themed GUI setup wizard (#435): `--setup <installer-path> [--started-file <path>]`.
    #[cfg(target_os = "linux")]
    if let Some(i) = std::env::args().position(|a| a == "--setup") {
        let Some(installer) = std::env::args().nth(i + 1) else {
            eprintln!("--setup: missing installer path");
            std::process::exit(2);
        };
        let started_file = std::env::args()
            .position(|a| a == "--started-file")
            .and_then(|j| std::env::args().nth(j + 1))
            .map(std::path::PathBuf::from);
        setup::run(
            setup::Start::Install {
                installer: std::path::PathBuf::from(installer),
                started_file,
            },
            locale(),
        );
        return;
    }
    // Windows Setup's pages after its file copy (#471):
    // `--setup-after-install [--lang en|zh|ja] [--started-file <path>] [--ready-event <name>]`.
    if std::env::args().any(|a| a == "--setup-after-install") {
        let args: Vec<String> = std::env::args().collect();
        let arg = |name: &str| {
            args.iter()
                .position(|a| a == name)
                .and_then(|i| args.get(i + 1).cloned())
        };
        let loc = arg("--lang")
            .map(|l| Locale::from_tag(&l))
            .unwrap_or_else(locale);
        let started_file = arg("--started-file").map(std::path::PathBuf::from);
        let ready_event = arg("--ready-event");
        setup::run(
            setup::Start::AfterInstall {
                started_file,
                ready_event,
            },
            loc,
        );
        return;
    }

    run_configurator();
}

fn lock_mirror(mirror: &Mutex<ControllerMirror>) -> MutexGuard<'_, ControllerMirror> {
    mirror.lock().unwrap_or_else(|e| e.into_inner())
}

struct Controller {
    handle: AppHandle<UiState>,
    mirror: Arc<Mutex<ControllerMirror>>,
    jobs: mpsc::Sender<Job>,
    lang_seq: Arc<AtomicU64>,
    checked_at: Arc<Mutex<Option<Instant>>>,
    sync_checking: Arc<AtomicBool>,
    update_status: Arc<Mutex<UpdateStatus>>,
    loc: Locale,
}

/// Returns `true` when a `GpuSurfaceGiveUp` failure should re-exec this binary with
/// `SEBTYPE_SOFTWARE_CHROME=1` so Rune opens on GDI `CpuPainter`.
///
/// Restricted to Windows: on Linux `--setup --upgrade`, waiting on a re-exec'd child risks
/// spawning a second concurrent `pkexec` installer.
pub(crate) fn should_retry_software_chrome(
    is_windows: bool,
    opaque_chrome: bool,
    software_chrome_env: Option<&str>,
    already_retried: Option<&str>,
) -> bool {
    if !is_windows || opaque_chrome {
        return false;
    }
    if already_retried.is_some_and(|v| v.trim() == "1") {
        return false;
    }
    if let Some(v) = software_chrome_env.map(str::trim) {
        if v == "0" || v.eq_ignore_ascii_case("false") {
            return false;
        }
    }
    true
}

pub(crate) struct GpuGiveUpWatcher {
    message: Arc<Mutex<Option<String>>>,
    _guard: sebtype_ui::rune::DiagnosticGuard,
}

impl GpuGiveUpWatcher {
    pub(crate) fn install() -> Self {
        let message = Arc::new(Mutex::new(None::<String>));
        let sink = Arc::clone(&message);
        let guard = sebtype_ui::rune::tap_diagnostics(move |diag| {
            if diag.code() == sebtype_ui::rune::DiagnosticCode::GpuSurfaceGiveUp {
                let mut slot = sink.lock().unwrap_or_else(|e| e.into_inner());
                if slot.is_none() {
                    *slot = Some(diag.message().to_string());
                }
            }
        });
        Self {
            message,
            _guard: guard,
        }
    }

    pub(crate) fn take_message(&self) -> Option<String> {
        self.message
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }
}

/// Handles a `GpuSurfaceGiveUp` exit: retries once with `SEBTYPE_SOFTWARE_CHROME=1` when allowed,
/// otherwise logs the error to stderr and exits with code 1 instead of silently exiting 0.
/// `on_exit` runs after any retried child exits (or right before exiting without retrying) so the
/// caller's readiness signal stays alive while the Windows installer waits for a retried child.
pub(crate) fn handle_gpu_giveup(opaque_chrome: bool, msg: &str, on_exit: impl FnOnce()) -> ! {
    let sw_env = std::env::var("SEBTYPE_SOFTWARE_CHROME").ok();
    let retried = std::env::var("SEBTYPE_SOFTWARE_FALLBACK_RETRIED").ok();
    if should_retry_software_chrome(
        cfg!(windows),
        opaque_chrome,
        sw_env.as_deref(),
        retried.as_deref(),
    ) {
        if let Ok(exe) = std::env::current_exe() {
            let status = std::process::Command::new(exe)
                .args(std::env::args_os().skip(1))
                .env("SEBTYPE_SOFTWARE_CHROME", "1")
                .env("SEBTYPE_SOFTWARE_FALLBACK_RETRIED", "1")
                .status();
            match status {
                Ok(st) => {
                    on_exit();
                    std::process::exit(st.code().unwrap_or(1));
                }
                Err(e) => {
                    eprintln!(
                        "SebType: GPU surface lost ({msg}); software chrome retry failed: {e}"
                    );
                    on_exit();
                    std::process::exit(1);
                }
            }
        }
    }
    eprintln!("SebType: GPU surface lost: {msg}");
    on_exit();
    std::process::exit(1);
}

struct ConfiguratorReadyHook {
    fired: AtomicBool,
    handle: AppHandle<UiState>,
    ev_tx: mpsc::Sender<Vec<UiEvent>>,
    update_status: Arc<Mutex<UpdateStatus>>,
    initial_sync: sync::Sync,
    from_notification: bool,
    start_page: Page,
    start_has_sync_user: bool,
    stop_refresh: Arc<(Mutex<bool>, Condvar)>,
}

static CONFIGURATOR_READY_HOOK: OnceLock<ConfiguratorReadyHook> = OnceLock::new();

fn start_configurator_background() {
    let Some(hook) = CONFIGURATOR_READY_HOOK.get() else {
        return;
    };
    if hook.fired.swap(true, Ordering::SeqCst) {
        return;
    }

    if hook.initial_sync.enabled {
        std::thread::spawn(sync::refresh_schedule);
    }

    // Trigger initial page side effects (Sync connection check / About update check or refresh).
    if hook.from_notification {
        match platform::update_error() {
            Some(e) => {
                *hook.update_status.lock().unwrap_or_else(|e| e.into_inner()) =
                    UpdateStatus::Failed;
                set_update_status(&hook.handle, UpdateStatus::Failed, e);
            }
            None => check_updates(hook.handle.clone(), hook.update_status.clone()),
        }
    } else if hook.start_page == Page::About {
        refresh_updates(hook.handle.clone(), hook.update_status.clone());
        load_releases_page(hook.handle.clone(), 1);
    } else if hook.start_page == Page::Sync && hook.start_has_sync_user {
        let _ = hook.ev_tx.send(vec![UiEvent::OpenedSyncPage]);
    }

    // Watch sync.json every 10s while the window is open, waking the UI thread ONLY when sync
    // state on disk actually changed (zero idle UI wakeups) and exiting promptly on close.
    // `last_sync` only advances once the UI closure actually applies the snapshot (not when
    // skipped mid-sync), so a skipped update is retried on the next poll.
    let stop = hook.stop_refresh.clone();
    let h = hook.handle.clone();
    let last_sync = Arc::new(Mutex::new(hook.initial_sync.clone()));
    std::thread::spawn(move || {
        let (lock, cvar) = &*stop;
        let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !*stopped {
            let (guard, _) = cvar
                .wait_timeout(stopped, Duration::from_secs(10))
                .unwrap_or_else(|e| e.into_inner());
            stopped = guard;
            if *stopped {
                break;
            }
            drop(stopped);
            let s = sync::load();
            let changed = *last_sync.lock().unwrap_or_else(|e| e.into_inner()) != s;
            if changed {
                let last = last_sync.clone();
                h.update(move |st, _| {
                    if st.sync_status != SyncStatus::Syncing {
                        apply_sync_to_ui(st, &s, false);
                        *last.lock().unwrap_or_else(|e| e.into_inner()) = s;
                    }
                });
            }
            stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
        }
    });
}

fn run_configurator() {
    let loc = locale();
    let mirror = Arc::new(Mutex::new(ControllerMirror::from_platform()));
    let mut initial = UiState::new(FormFactor::Desktop, loc);
    let opaque_chrome = sebtype_ui::desktop::prefer_opaque_chrome();
    initial.opaque_chrome = opaque_chrome;
    initial.version = env!("SEBTYPE_VERSION").into();
    initial.system = platform::SYSTEM.into();
    lock_mirror(&mirror).apply_to_ui(&mut initial);

    let initial_sync = sync::load();
    apply_sync_to_ui(&mut initial, &initial_sync, false);

    let initial_update = update::load();
    initial.update_auto = initial_update.auto;
    apply_update_to_ui(&mut initial, &initial_update);

    // For screenshots and tests: --page N (0 Languages … 5 About) and --sub N open that screen.
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1)?.parse().ok())
    };
    if let Some(p) = arg("--page") {
        initial.page = Page::from_index(p);
    }
    if let Some(s) = arg("--sub") {
        initial.open_sub(SubPage::from_page_and_sub(initial.page, s));
    }
    let from_notification = args.iter().any(|a| a == "--update");
    if from_notification {
        initial.page = Page::About;
        initial.sub = SubPage::None;
    }

    let start_page = initial.page;
    let start_has_sync_user = !initial.sync_user.is_empty();
    let update_status = Arc::new(Mutex::new(initial.update_status));

    // Ensure `try_run()` returns cleanly on exit so we can detect `GpuSurfaceGiveUp` and retry.
    sebtype_ui::rune::orderly_exit();

    let (ev_tx, ev_rx) = mpsc::channel::<Vec<UiEvent>>();
    let _ = CONFIGURATOR_EV_TX.set(ev_tx.clone());

    let app = sebtype_ui::build_app(initial, (940.0, 680.0), "sebtype-configurator")
        .args(std::iter::empty::<String>())
        .on_ready(|_| {
            start_configurator_background();
        })
        .turn_scope(|_| {}, drain_configurator_events);
    let handle = app.handle();

    let jobs = worker(handle.clone());

    // Load the platform language list off the UI thread (Windows PowerShell can take ~1s).
    {
        let h = handle.clone();
        let m = mirror.clone();
        let _ = jobs.send(Box::new(move || {
            let list = platform::langs().map_err(err)?;
            set_langs_in_ui(&h, &m, list);
            Ok(say(Msg::None))
        }));
    }

    // Defer network, sync schedule, and sync.json polling side effects until Rune signals the
    // window is ready, so a headless compositor failure exits without firing HTTP checks.
    let stop_refresh = Arc::new((Mutex::new(false), Condvar::new()));
    let _ = CONFIGURATOR_READY_HOOK.set(ConfiguratorReadyHook {
        fired: AtomicBool::new(false),
        handle: handle.clone(),
        ev_tx: ev_tx.clone(),
        update_status: update_status.clone(),
        initial_sync,
        from_notification,
        start_page,
        start_has_sync_user,
        stop_refresh: stop_refresh.clone(),
    });

    // Main controller event thread handling every UiEvent emitted by sebtype-ui.
    {
        let ctrl = Controller {
            handle: handle.clone(),
            mirror: mirror.clone(),
            jobs,
            lang_seq: Arc::new(AtomicU64::new(0)),
            checked_at: Arc::new(Mutex::new(None::<Instant>)),
            sync_checking: Arc::new(AtomicBool::new(false)),
            update_status: update_status.clone(),
            loc,
        };

        std::thread::spawn(move || {
            while let Ok(events) = ev_rx.recv() {
                for ev in events {
                    ctrl.handle_event(ev);
                }
            }
        });
    }

    let gpu_giveup = GpuGiveUpWatcher::install();
    let run_res = app.try_run();
    let giveup_msg = gpu_giveup.take_message();
    drop(gpu_giveup);
    {
        let (lock, cvar) = &*stop_refresh;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cvar.notify_all();
    }
    if let Some(msg) = giveup_msg {
        handle_gpu_giveup(opaque_chrome, &msg, || {});
    }
    if let Err(e) = run_res {
        eprintln!("sebtype-configurator: {e}");
        std::process::exit(1);
    }
}

impl Controller {
    fn handle_event(&self, ev: UiEvent) {
        let handle = &self.handle;
        let mirror = &self.mirror;
        let jobs = &self.jobs;
        let lang_seq = &self.lang_seq;
        let checked_at = &self.checked_at;
        let sync_checking = &self.sync_checking;
        let update_status = &self.update_status;
        let loc = self.loc;
        let run = |job: Job| {
            let _ = jobs.send(job);
        };
        match ev {
            UiEvent::CloseWindow => {}
            UiEvent::OpenedSyncPage | UiEvent::CheckConnection => {
                let recent = checked_at
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(5));
                if recent || sync_checking.swap(true, Ordering::SeqCst) {
                    return;
                }
                handle.update(|st, _| st.sync_check = SyncCheck::Checking);
                let h = handle.clone();
                let checking = sync_checking.clone();
                std::thread::spawn(move || {
                    let check = sync::check_saved();
                    checking.store(false, Ordering::SeqCst);
                    let sc = sync_check(check);
                    h.update(move |st, _| st.sync_check = sc);
                });
            }
            UiEvent::OpenedAboutPage => {
                refresh_updates(handle.clone(), update_status.clone());
                let (tx, rx) = mpsc::channel();
                handle.update(move |st, _| {
                    let _ = tx.send(st.releases_page == 0);
                });
                if rx.recv().unwrap_or(false) {
                    load_releases_page(handle.clone(), 1);
                }
            }
            UiEvent::SetLang { index, on } => {
                let list = {
                    let mut m = lock_mirror(mirror);
                    if let Some(row) = m.langs.get_mut(index) {
                        row.1 = on;
                    }
                    m.langs.clone()
                };
                let seq = lang_seq.fetch_add(1, Ordering::SeqCst) + 1;
                let (h, m, lang_seq) = (handle.clone(), mirror.clone(), lang_seq.clone());
                run(Box::new(move || {
                    let actual = platform::set_langs(&list).map_err(err)?;
                    if actual != list && lang_seq.load(Ordering::SeqCst) == seq {
                        set_langs_in_ui(&h, &m, actual);
                    }
                    Ok(say(Msg::Applied))
                }));
            }
            UiEvent::MoveLang { from, to } => {
                let list = {
                    let mut m = lock_mirror(mirror);
                    if from < m.langs.len() && to < m.langs.len() {
                        let row = m.langs.remove(from);
                        m.langs.insert(to, row);
                    }
                    m.langs.clone()
                };
                let seq = lang_seq.fetch_add(1, Ordering::SeqCst) + 1;
                let (h, m, lang_seq) = (handle.clone(), mirror.clone(), lang_seq.clone());
                run(Box::new(move || {
                    let actual = platform::set_langs(&list).map_err(err)?;
                    if actual != list && lang_seq.load(Ordering::SeqCst) == seq {
                        set_langs_in_ui(&h, &m, actual);
                    }
                    Ok(say(Msg::Applied))
                }));
            }
            UiEvent::ZhChanged => {
                let h = handle.clone();
                let m = mirror.clone();
                let (tx, rx) = mpsc::channel();
                h.update(move |st, _| {
                    let _ = tx.send((
                        st.zh_traditional,
                        st.zh_full_punct,
                        st.zh_emoji,
                        st.wubi_pinyin_fallback,
                        st.wubi_dynamic_freq,
                        st.page_size,
                        st.fuzzy.iter().map(|f| f.on).collect::<Vec<_>>(),
                    ));
                });
                if let Ok((
                    trad,
                    punct,
                    emoji,
                    wubi_pinyin_fallback,
                    wubi_dynamic_freq,
                    page_size,
                    fuzzy,
                )) = rx.recv()
                {
                    let c = {
                        let mut guard = lock_mirror(&m);
                        guard.chinese = rime::Chinese {
                            traditional: trad,
                            full_width_punctuation: punct,
                            emoji,
                            fuzzy,
                            page_size,
                            wubi_pinyin_fallback,
                            wubi_dynamic_freq,
                        };
                        guard.chinese.clone()
                    };
                    run(Box::new(move || apply_chinese(c)));
                }
            }
            UiEvent::FuzzyChanged { index, on } => {
                let c = {
                    let mut m = lock_mirror(mirror);
                    if let Some(slot) = m.chinese.fuzzy.get_mut(index) {
                        *slot = on;
                    }
                    m.chinese.clone()
                };
                run(Box::new(move || apply_chinese(c)));
            }
            UiEvent::AddZhWord { word, code } => {
                let pinyin = rime::normalize_pinyin(&code);
                if !rime::valid_word(&word, &pinyin) {
                    toast(handle, say(Msg::PinyinLettersOnly));
                    return;
                }
                let w = rime::Word {
                    word: word.trim().into(),
                    pinyin,
                    ..Default::default()
                };
                let mut all = lock_mirror(mirror).zh_shown.clone();
                all.push(w.clone());
                show_zh_in_ui(handle, mirror, all);
                handle.update(|st, _| {
                    st.edit_zh_add_word = TextEdit::new("");
                    st.edit_zh_add_code = TextEdit::new("");
                });
                let (h, m) = (handle.clone(), mirror.clone());
                run(Box::new(move || {
                    let all = sync::words_locked(|| platform::add_zh_word(w))
                        .and_then(|r| r)
                        .map_err(err)?;
                    show_zh_in_ui(&h, &m, all);
                    platform::redeploy_rime().map_err(err)?;
                    Ok(say(Msg::SavedZh))
                }));
            }
            UiEvent::EditZhWord { index, word, code } => {
                let pinyin = rime::normalize_pinyin(&code);
                if !rime::valid_word(&word, &pinyin) {
                    toast(handle, say(Msg::PinyinLettersOnly));
                    return;
                }
                let new = rime::Word {
                    word: word.trim().into(),
                    pinyin,
                    ..Default::default()
                };
                let shown = lock_mirror(mirror).zh_shown.clone();
                let Some(old) = shown.get(index).cloned() else {
                    return;
                };
                let (h, m) = (handle.clone(), mirror.clone());
                run(Box::new(move || {
                    let draft = new.clone();
                    let outcome = sync::words_locked(|| platform::edit_zh_word(&shown, index, new))
                        .and_then(|r| r)
                        .map_err(err)?;
                    let (list, row, refused) = match outcome {
                        Ok(list) => (list, None, None),
                        Err(now) => match now.iter().position(|w| *w == old) {
                            Some(k) => (now, Some(k), Some(Msg::WordsChanged)),
                            None => (now, None, Some(Msg::WordGone)),
                        },
                    };
                    show_zh_in_ui(&h, &m, list);
                    h.update(move |st, _| {
                        st.zh_editing = row;
                        if refused == Some(Msg::WordGone) {
                            st.edit_zh_add_word = TextEdit::new(draft.word);
                            st.edit_zh_add_code = TextEdit::new(draft.pinyin);
                        }
                    });
                    if let Some(msg) = refused {
                        return Err(say(msg));
                    }
                    platform::redeploy_rime().map_err(err)?;
                    Ok(say(Msg::SavedZh))
                }));
            }
            UiEvent::RemoveZhWord(index) => {
                let shown = lock_mirror(mirror).zh_shown.clone();
                if index >= shown.len() {
                    return;
                }
                let mut all = shown.clone();
                rime::take_out(&mut all, index);
                show_zh_in_ui(handle, mirror, all);
                let (h, m) = (handle.clone(), mirror.clone());
                run(Box::new(move || {
                    let saved = sync::words_locked(|| platform::remove_zh_word(&shown, index))
                        .and_then(|r| r)
                        .map_err(err)?;
                    saved_or_reload(&h, &m, saved)?;
                    platform::redeploy_rime().map_err(err)?;
                    Ok(say(Msg::DeletedZh))
                }));
            }
            UiEvent::JaChanged => {
                let h = handle.clone();
                let m = mirror.clone();
                let (tx, rx) = mpsc::channel();
                h.update(move |st, _| {
                    let _ = tx.send(st.ja_half_space);
                });
                if let Ok(half_width_space) = rx.recv() {
                    let j = mozc::Japanese { half_width_space };
                    lock_mirror(&m).japanese = j.clone();
                    run(Box::new(move || apply_japanese(j)));
                }
            }
            UiEvent::AddJaWord { reading, word, pos } => {
                if !mozc::valid_word(&reading, &word) {
                    toast(handle, say(Msg::ReadingHiraganaOnly));
                    return;
                }
                let w = mozc::Word {
                    reading,
                    word: word.trim().into(),
                    pos,
                    ..Default::default()
                };
                let mut all = lock_mirror(mirror).ja_shown.clone();
                all.push(w.clone());
                show_ja_in_ui(handle, mirror, all);
                handle.update(|st, _| {
                    st.edit_ja_add_reading = TextEdit::new("");
                    st.edit_ja_add_word = TextEdit::new("");
                });
                let (h, m) = (handle.clone(), mirror.clone());
                run(Box::new(move || {
                    let all = sync::words_locked(|| platform::add_ja_word(w))
                        .and_then(|r| r)
                        .map_err(err)?;
                    show_ja_in_ui(&h, &m, all);
                    platform::restart_mozc();
                    Ok(say(Msg::SavedJa))
                }));
            }
            UiEvent::EditJaWord {
                index,
                reading,
                word,
                pos,
            } => {
                if !mozc::valid_word(&reading, &word) {
                    toast(handle, say(Msg::ReadingHiraganaOnly));
                    return;
                }
                let new = mozc::Word {
                    reading,
                    word: word.trim().into(),
                    pos,
                    ..Default::default()
                };
                let shown = lock_mirror(mirror).ja_shown.clone();
                let Some(old) = shown.get(index).cloned() else {
                    return;
                };
                let (h, m) = (handle.clone(), mirror.clone());
                run(Box::new(move || {
                    let draft = new.clone();
                    let outcome = sync::words_locked(|| platform::edit_ja_word(&shown, index, new))
                        .and_then(|r| r)
                        .map_err(err)?;
                    let (list, row, refused) = match outcome {
                        Ok(list) => (list, None, None),
                        Err(now) => match now.iter().position(|w| *w == old) {
                            Some(k) => (now, Some(k), Some(Msg::WordsChanged)),
                            None => (now, None, Some(Msg::WordGone)),
                        },
                    };
                    show_ja_in_ui(&h, &m, list);
                    h.update(move |st, _| {
                        st.ja_editing = row;
                        if refused == Some(Msg::WordGone) {
                            st.edit_ja_add_reading = TextEdit::new(draft.reading);
                            st.edit_ja_add_word = TextEdit::new(draft.word);
                            st.ja_add_pos = draft.pos;
                        }
                    });
                    if let Some(msg) = refused {
                        return Err(say(msg));
                    }
                    platform::restart_mozc();
                    Ok(say(Msg::SavedJa))
                }));
            }
            UiEvent::RemoveJaWord(index) => {
                let shown = lock_mirror(mirror).ja_shown.clone();
                if index >= shown.len() {
                    return;
                }
                let mut all = shown.clone();
                all.remove(index);
                show_ja_in_ui(handle, mirror, all);
                let (h, m) = (handle.clone(), mirror.clone());
                run(Box::new(move || {
                    let saved = sync::words_locked(|| platform::remove_ja_word(&shown, index))
                        .and_then(|r| r)
                        .map_err(err)?;
                    saved_or_reload(&h, &m, saved)?;
                    platform::restart_mozc();
                    Ok(say(Msg::Deleted))
                }));
            }
            UiEvent::CandidatesChanged => {
                let (tx, rx) = mpsc::channel();
                handle.update(move |st, _| {
                    let _ = tx.send((
                        st.page_size,
                        Candidates {
                            vertical: st.vertical,
                            font_size: st.font_size,
                            picnic: st.picnic,
                            pinyin_row: st.pinyin_row,
                        },
                    ));
                });
                if let Ok((page_size, k)) = rx.recv() {
                    let c = {
                        let mut m = lock_mirror(mirror);
                        m.chinese.page_size = page_size;
                        m.candidates = k.clone();
                        m.chinese.clone()
                    };
                    run(Box::new(move || {
                        save_candidates(&c, &k)
                            .map(|_| say(Msg::Applied))
                            .map_err(err)
                    }));
                }
            }
            UiEvent::ThemeChanged => {
                let (tx, rx) = mpsc::channel();
                handle.update(move |st, _| {
                    let _ = tx.send(Candidates {
                        vertical: st.vertical,
                        font_size: st.font_size,
                        picnic: st.picnic,
                        pinyin_row: st.pinyin_row,
                    });
                });
                if let Ok(k) = rx.recv() {
                    lock_mirror(mirror).candidates = k.clone();
                    run(Box::new(move || {
                        platform::set_candidates(&k)
                            .map(|_| say(Msg::ThemeNextTime))
                            .map_err(err)
                    }));
                }
            }
            UiEvent::LearnChanged => {
                let (tx, rx) = mpsc::channel();
                handle.update(move |st, _| {
                    let _ = tx.send(st.learn);
                });
                if let Ok(on) = rx.recv() {
                    lock_mirror(mirror).learn = on;
                    run(Box::new(move || {
                        apply_learning(on).map_err(err)?;
                        Ok(say(Msg::Applied))
                    }));
                }
            }
            UiEvent::Forget(lang) => {
                run(Box::new(move || {
                    let n = match lang {
                        LangId::Zh => platform::forget_rime(),
                        LangId::Wb => platform::forget_wubi(),
                        LangId::Ja | LangId::En => platform::forget_mozc(),
                    }
                    .map_err(err)?;
                    Ok(say(if n == 0 {
                        Msg::NothingLearned
                    } else {
                        Msg::Forgotten
                    }))
                }));
            }
            UiEvent::ExportSettings => {
                let m = lock_mirror(mirror).clone();
                let b = Backup {
                    sebtype_configurator: 1,
                    languages: m.langs,
                    chinese: m.chinese,
                    japanese: m.japanese,
                    candidates: m.candidates,
                    chinese_words: m.zh_shown,
                    japanese_words: platform::ja_words(),
                    learning: Some(m.learn),
                };
                let file = Strs::new(loc).backup_file();
                let jobs = jobs.clone();
                let h_err = handle.clone();
                handle.update(move |_st, tx| {
                    let mut opts = FileDialogOptions::new().filter("JSON", &["json"]);
                    opts.file_name = Some(file);
                    tx.save_file(opts, move |_st: &mut UiState, res, _| match res {
                        Ok(Some(path)) => {
                            let _ = jobs.send(Box::new(move || export_to_path(b, path)));
                        }
                        Ok(None) => {}
                        Err(e) => toast(&h_err, err(e)),
                    });
                });
            }
            UiEvent::ImportSettings => {
                let (h, m, lang_seq, jobs) = (
                    handle.clone(),
                    mirror.clone(),
                    lang_seq.clone(),
                    jobs.clone(),
                );
                let h_err = handle.clone();
                handle.update(move |_st, tx| {
                    let opts = FileDialogOptions::new().filter("JSON", &["json"]);
                    tx.open_file(opts, move |_st: &mut UiState, res, _| match res {
                        Ok(Some(path)) => {
                            let _ = jobs.send(Box::new(move || {
                                let b = import_from_path(path)?;
                                lang_seq.fetch_add(1, Ordering::SeqCst);
                                let fresh = ControllerMirror::from_platform();
                                let langs = b.languages;
                                {
                                    let mut guard = lock_mirror(&m);
                                    let prev_langs = guard.langs.clone();
                                    *guard = fresh.clone();
                                    guard.langs = if langs.is_empty() {
                                        prev_langs
                                    } else {
                                        langs.clone()
                                    };
                                }
                                h.update(move |st, _| {
                                    fresh.apply_to_ui(st);
                                    if !langs.is_empty() {
                                        st.langs = langs
                                            .into_iter()
                                            .map(|(id, on)| LangItem { id, on })
                                            .collect();
                                        st.langs_ready = true;
                                    }
                                });
                                Ok(say(Msg::Imported))
                            }));
                        }
                        Ok(None) => {}
                        Err(e) => toast(&h_err, err(e)),
                    });
                });
            }
            UiEvent::SyncToggled(on) => {
                sync_job(handle.clone(), move || {
                    sync::set_enabled(on).map_err(|e| e.to_string())
                });
            }
            UiEvent::SaveLogin {
                server,
                user,
                password,
            } => {
                let Some(server) = sync::normalize_server(&server) else {
                    handle.update(|st, _| st.login_invalid = true);
                    return;
                };
                handle.update(|st, _| {
                    st.login_check_gen = st.login_check_gen.wrapping_add(1);
                });
                *checked_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                let user = user.trim().to_string();
                sync_job(handle.clone(), move || {
                    sync::save_login(server, user, &password)
                });
            }
            UiEvent::CheckLogin {
                server,
                user,
                password,
            } => {
                let Some(server) = sync::normalize_server(&server) else {
                    handle.update(|st, _| st.login_invalid = true);
                    return;
                };
                let user = user.trim().to_string();
                let (gen_tx, gen_rx) = mpsc::channel();
                handle.update(move |st, _| {
                    st.login_check_gen = st.login_check_gen.wrapping_add(1);
                    st.login_check = SyncCheck::Checking;
                    let _ = gen_tx.send(st.login_check_gen);
                });
                let Ok(check_gen) = gen_rx.recv() else {
                    return;
                };
                let (h, checked_at) = (handle.clone(), checked_at.clone());
                std::thread::spawn(move || {
                    let check = sync::check(&server, &user, &password);
                    let sc = sync_check(Some(check));
                    let h_job = h.clone();
                    h.update(move |st, _| {
                        if st.login_check_gen != check_gen
                            || st.login_check != SyncCheck::Checking
                            || st.page != Page::Sync
                            || st.sub != SubPage::SyncLogin
                        {
                            return;
                        }
                        st.login_check = sc;
                        if check == sync::Check::Connected {
                            *checked_at.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(Instant::now());
                            st.sync_check = SyncCheck::Connected;
                            st.login_check = SyncCheck::None;
                            st.edit_login_password = sebtype_ui::rune::SecretInput::new("");
                            st.last_login_inputs.2 = st.edit_login_password.revision();
                            st.sub = SubPage::None;
                            sync_job(h_job, move || sync::save_login(server, user, &password));
                        }
                    });
                });
            }
            UiEvent::DeleteOnServer => {
                let h = handle.clone();
                std::thread::spawn(move || {
                    let deleted = sync::delete_on_server();
                    show_sync(&h, sync::load(), false);
                    toast(
                        &h,
                        say(if deleted {
                            Msg::SyncDeleted
                        } else {
                            Msg::SyncDeleteFailed
                        }),
                    );
                });
            }
            UiEvent::OpenHelp => platform::open_url("https://github.com/S-Sebb/SebType/issues"),
            UiEvent::UpdateAutoChanged => {
                let (tx, rx) = mpsc::channel();
                handle.update(move |st, _| {
                    let _ = tx.send(st.update_auto);
                });
                if let Ok(auto) = rx.recv() {
                    if let Err(e) = save_update_auto(auto) {
                        toast(handle, err(e));
                    }
                }
            }
            UiEvent::CheckUpdates => {
                check_updates(handle.clone(), update_status.clone());
            }
            UiEvent::InstallUpdate => {
                install_update(handle.clone(), update_status.clone());
            }
            UiEvent::LoadMoreReleases => {
                let (tx, rx) = mpsc::channel();
                handle.update(move |st, _| {
                    let next = if st.releases_has_more {
                        Some(st.releases_page + 1)
                    } else {
                        None
                    };
                    let _ = tx.send(next);
                });
                if let Ok(Some(next_page)) = rx.recv() {
                    load_releases_page(handle.clone(), next_page);
                }
            }
            UiEvent::SetupStartInstall
            | UiEvent::SetupSaveCommon
            | UiEvent::SetupSaveSync { .. }
            | UiEvent::SetupSkipSync
            | UiEvent::SetupFinish
            | UiEvent::SetupRecheck
            | UiEvent::SetupFix(_)
            | UiEvent::SetAndroidPref { .. }
            | UiEvent::LoadWords(_)
            | UiEvent::OpenKeyboardModes
            | UiEvent::AddEnWord { .. }
            | UiEvent::EditEnWord { .. }
            | UiEvent::RemoveEnWord(_)
            | UiEvent::ImportJaDictFile
            | UiEvent::OpenUrl(_)
            | UiEvent::LoadLicense(_)
            | UiEvent::SetupEnableKeyboard
            | UiEvent::SetupChooseKeyboard
            | UiEvent::ImportConfirm
            | UiEvent::ImportCancel => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use sebtype_ui::i18n::{Locale, CATALOG};
    use sebtype_ui::model::{FormFactor, Page, SubPage, UiEvent, UiState};
    use sebtype_ui::rune::{Clause, Env, Ime};

    #[test]
    fn every_string_is_translated() {
        assert!(
            CATALOG.len() > 140,
            "expected complete translation catalog, found {}",
            CATALOG.len()
        );
        for &(en, zh, ja) in CATALOG {
            assert!(!zh.is_empty(), "zh missing translation for {en:?}");
            assert!(!ja.is_empty(), "ja missing translation for {en:?}");
            assert_eq!(
                zh.matches("{}").count(),
                en.matches("{}").count(),
                "zh placeholder mismatch for {en:?}"
            );
            assert_eq!(
                ja.matches("{}").count(),
                en.matches("{}").count(),
                "ja placeholder mismatch for {en:?}"
            );
        }
    }

    #[test]
    fn update_auto_toggle_and_check_save_serialize_under_lock() {
        use std::sync::{Arc, Mutex};

        let store = Arc::new(Mutex::new(crate::update::Update {
            auto: true,
            checked: 100,
            latest: "0.4.0".into(),
            notes: "old".into(),
            notified: String::new(),
        }));
        let load = {
            let store = store.clone();
            move || store.lock().unwrap().clone()
        };
        let save = {
            let store = store.clone();
            move |u: &crate::update::Update| -> std::io::Result<()> {
                *store.lock().unwrap() = u.clone();
                Ok(())
            }
        };

        let gen = super::UPDATE_OP.fetch_add(1, super::Ordering::SeqCst) + 1;
        super::save_update_auto_with(false, load.clone(), save.clone()).unwrap();
        let fresh = crate::update::Available {
            version: "0.4.1".into(),
            assets: vec![],
            notes: "new".into(),
        };
        let saved =
            super::save_check_if_current_with(gen, Some(&fresh), load.clone(), save.clone())
                .unwrap();
        assert!(
            !saved.auto,
            "in-flight refresh must preserve toggled auto=false"
        );
        assert_eq!(saved.latest, "0.4.1");
        assert!(!load().auto);

        let newer_gen = super::UPDATE_OP.fetch_add(1, super::Ordering::SeqCst) + 1;
        assert_ne!(gen, newer_gen);
        let stale = crate::update::Available {
            version: "0.4.0".into(),
            assets: vec![],
            notes: "stale".into(),
        };
        assert!(super::save_check_if_current_with(gen, Some(&stale), load.clone(), save).is_none());
        assert_eq!(load().latest, "0.4.1");
    }

    #[test]
    fn frameless_window_controls_and_ime_in_headless_rune() {
        let mut s = UiState::demo(FormFactor::Desktop, Locale::En, Page::Languages);
        s.open_sub(SubPage::ZhWords);
        let mut rt = sebtype_ui::build_app(s, (940.0, 680.0), "sebtype-configurator")
            .headless_runtime((940.0, 680.0), Env::new(false, 2.0));
        rt.frame(0.0);

        // Frameless Picnic title bar exposes Minimize, Maximize, and Close controls
        assert!(rt.presented("titlebar-minimize").is_some());
        assert!(rt.presented("titlebar-maximize").is_some());
        assert!(rt.presented("titlebar-close").is_some());

        // IME preedit + commit works in Personal Words text_input
        let (x, y) = rt.find("zh-add-word").expect("zh-add-word field");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(rt.window_ime_area().is_some());
        rt.ime(Ime::Preedit(
            "nihao".into(),
            Some((0, 5)),
            vec![Clause::new(0..5).target()],
        ));
        rt.frame(1.0 / 60.0);
        rt.ime(Ime::Commit("你好".into()));
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.edit_zh_add_word.text, "你好");

        // Close button emits CloseWindow
        let (cx, cy) = rt.find("titlebar-close").expect("titlebar-close");
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.events.contains(&UiEvent::CloseWindow));
    }

    #[test]
    fn languages_page_wubi_switches_toggle_state_and_emit_zh_changed() {
        let s = UiState::demo(FormFactor::Desktop, Locale::En, Page::Languages);
        assert!(s.wubi_pinyin_fallback);
        assert!(!s.wubi_dynamic_freq);
        let mut rt = sebtype_ui::build_app(s, (940.0, 1200.0), "sebtype-configurator")
            .headless_runtime((940.0, 1200.0), Env::new(false, 2.0));
        rt.frame(0.0);

        let (px, py) = rt
            .find("wubi-pinyin-fallback-switch")
            .expect("wubi-pinyin-fallback-switch");
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.wubi_pinyin_fallback);
        assert_eq!(rt.state.drain_events(), vec![UiEvent::ZhChanged]);

        let (dx, dy) = rt
            .find("wubi-dynamic-freq-switch")
            .expect("wubi-dynamic-freq-switch");
        rt.pointer_down(dx, dy);
        rt.pointer_up(dx, dy);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.wubi_dynamic_freq);
        assert_eq!(rt.state.drain_events(), vec![UiEvent::ZhChanged]);
    }

    #[test]
    fn gpu_giveup_software_chrome_retry_decision() {
        // Windows retries once when transparent chrome was used and retry is not disabled.
        assert!(super::should_retry_software_chrome(true, false, None, None));
        assert!(super::should_retry_software_chrome(
            true,
            false,
            Some(""),
            None
        ));
        assert!(!super::should_retry_software_chrome(true, true, None, None));
        assert!(!super::should_retry_software_chrome(
            true,
            false,
            Some("0"),
            None
        ));
        assert!(!super::should_retry_software_chrome(
            true,
            false,
            Some("false"),
            None
        ));
        assert!(!super::should_retry_software_chrome(
            true,
            false,
            Some(" FALSE "),
            None
        ));
        assert!(!super::should_retry_software_chrome(
            true,
            false,
            None,
            Some("1")
        ));
        assert!(!super::should_retry_software_chrome(
            true,
            false,
            None,
            Some(" 1 ")
        ));
        // Non-Windows platforms never re-exec (avoids double-pkexec on Linux `--setup --upgrade`).
        assert!(!super::should_retry_software_chrome(
            false, false, None, None
        ));
        assert!(!super::should_retry_software_chrome(
            false,
            false,
            Some(""),
            None
        ));
    }
}
