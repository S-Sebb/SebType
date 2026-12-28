//! The Picnic-themed setup wizard: Linux's (`--setup <installer-path>`, #435) from Welcome, Windows Setup's
//! (`--setup-after-install`, #471) from Common settings (#444) once Setup has copied the files. The step
//! state machine and Account Sync validation are pure Rust so they are unit-tested on every platform.

// Installing is Linux's: Windows Setup copies the files itself.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use crate::{platform, rime, sync, Candidates};
use sebtype_ui::i18n::Locale;
use sebtype_ui::model::{
    FormFactor, InstallPhase as UiInstallPhase, ReadyCheck, ReadyCheckKind, SetupStep, SyncCheck,
    UiEvent, UiState,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Condvar, Mutex, OnceLock,
};

struct ReadyAction {
    started_file: Option<std::path::PathBuf>,
    ready_event: Option<String>,
    on_signal: Option<Box<dyn FnOnce() + Send>>,
}

impl ReadyAction {
    fn fire(self) {
        if let Some(path) = self.started_file {
            let _ = std::fs::write(path, "1");
        }
        if let Some(name) = self.ready_event {
            signal_ready_event(&name);
        }
        if let Some(cb) = self.on_signal {
            cb();
        }
    }
}

struct ReadySignalInner(Mutex<Option<ReadyAction>>);

impl ReadySignalInner {
    fn signal_now(&self) {
        if let Some(action) = self.0.lock().unwrap_or_else(|e| e.into_inner()).take() {
            action.fire();
        }
    }
}

impl Drop for ReadySignalInner {
    fn drop(&mut self) {
        if let Some(action) = self.0.get_mut().unwrap_or_else(|e| e.into_inner()).take() {
            action.fire();
        }
    }
}

struct ReadySignal(Arc<ReadySignalInner>);

impl ReadySignal {
    fn new(started_file: Option<std::path::PathBuf>, ready_event: Option<String>) -> Self {
        Self(Arc::new(ReadySignalInner(Mutex::new(Some(ReadyAction {
            started_file,
            ready_event,
            on_signal: None,
        })))))
    }

    #[cfg(test)]
    fn with_callback(
        started_file: Option<std::path::PathBuf>,
        ready_event: Option<String>,
        on_signal: impl FnOnce() + Send + 'static,
    ) -> Self {
        Self(Arc::new(ReadySignalInner(Mutex::new(Some(ReadyAction {
            started_file,
            ready_event,
            on_signal: Some(Box::new(on_signal)),
        })))))
    }

    #[cfg(test)]
    fn signal_now(&self) {
        self.0.signal_now();
    }

    fn downgrade(&self) -> std::sync::Weak<ReadySignalInner> {
        Arc::downgrade(&self.0)
    }
}

#[cfg(windows)]
fn signal_ready_event(name: &str) {
    use std::ffi::c_void;

    const EVENT_MODIFY_STATE: u32 = 0x0002;

    extern "system" {
        fn OpenEventW(desired_access: u32, inherit_handle: i32, name: *const u16) -> *mut c_void;
        fn SetEvent(handle: *mut c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    let name_w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `name_w` is NUL-terminated UTF-16 for the duration of `OpenEventW`;
    // `handle` is only passed to `SetEvent`/`CloseHandle` when non-null.
    unsafe {
        let handle = OpenEventW(EVENT_MODIFY_STATE, 0, name_w.as_ptr());
        if !handle.is_null() {
            SetEvent(handle);
            CloseHandle(handle);
        }
    }
}

#[cfg(not(windows))]
fn signal_ready_event(_name: &str) {}

struct SetupTurnHook {
    ev_tx: mpsc::Sender<Vec<UiEvent>>,
    cur_step: Arc<Mutex<SetupStep>>,
    fixing_active: Arc<AtomicBool>,
    ready_signal: std::sync::Weak<ReadySignalInner>,
}

static SETUP_TURN_HOOK: OnceLock<SetupTurnHook> = OnceLock::new();

fn drain_setup_events(state: &mut UiState) {
    state.track_credential_edits();
    if let Some(hook) = SETUP_TURN_HOOK.get() {
        if let Some(signal) = hook.ready_signal.upgrade() {
            signal.signal_now();
        }
        *hook.cur_step.lock().unwrap_or_else(|e| e.into_inner()) = state.setup.step;
        hook.fixing_active
            .store(state.setup.fixing.is_some(), Ordering::Relaxed);
        let evs = state.drain_events();
        if !evs.is_empty() {
            let _ = hook.ev_tx.send(evs);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Welcome = 0,
    Installing = 1,
    Common = 2,
    Sync = 3,
    Ready = 4,
}

impl From<Step> for SetupStep {
    fn from(s: Step) -> Self {
        match s {
            Step::Welcome => Self::Welcome,
            Step::Installing => Self::Installing,
            Step::Common => Self::Common,
            Step::Sync => Self::Sync,
            Step::Ready => Self::Ready,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallPhase {
    Packages = 0,
    UserSetup = 1,
    Failed = 2,
}

impl From<&InstallPhase> for UiInstallPhase {
    fn from(p: &InstallPhase) -> Self {
        match p {
            InstallPhase::Packages => Self::Packages,
            InstallPhase::UserSetup => Self::UserSetup,
            InstallPhase::Failed => Self::Failed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WizardState {
    pub step: Step,
    pub install_phase: InstallPhase,
    pub install_error: Option<String>,
    pub sync_signed_in: bool,
    pub open_configurator: bool,
}

impl Default for WizardState {
    fn default() -> Self {
        Self::new()
    }
}

impl WizardState {
    pub fn new() -> Self {
        Self {
            step: Step::Welcome,
            install_phase: InstallPhase::Packages,
            install_error: None,
            sync_signed_in: false,
            open_configurator: true,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn start_install(&mut self) {
        self.step = Step::Installing;
        self.install_phase = InstallPhase::Packages;
        self.install_error = None;
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn packages_installed(&mut self) {
        if self.step == Step::Installing {
            self.install_phase = InstallPhase::UserSetup;
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn install_failed(&mut self, error: String) {
        self.step = Step::Installing;
        self.install_phase = InstallPhase::Failed;
        self.install_error = Some(error);
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn install_succeeded(&mut self) {
        self.install_error = None;
        self.step = Step::Common;
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn common_saved(&mut self) {
        if self.step == Step::Common {
            self.step = Step::Sync;
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn skip_sync(&mut self) {
        if self.step == Step::Sync {
            self.sync_signed_in = false;
            self.step = Step::Ready;
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn sync_succeeded(&mut self) {
        if self.step == Step::Sync {
            self.sync_signed_in = true;
            self.step = Step::Ready;
        }
    }
}

/// This account's setup record (#703): "started" once the wizard shows its first choice, "done" once it
/// reaches its last page. An install over a done setup only upgrades: no choices again.
fn record() -> std::path::PathBuf {
    platform::sebtype_dir().join("setup")
}

fn mark(state: &str) {
    let r = record();
    if let Some(dir) = r.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(r, state);
}

pub fn done() -> bool {
    done_from(
        std::fs::read_to_string(record()).ok().as_deref(),
        platform::candidates_chosen(),
        platform::sebtype_dir().join("sync.json").exists(),
    )
}

fn done_from(record: Option<&str>, candidates_chosen: bool, sync_login: bool) -> bool {
    match record {
        Some(r) => r.trim() == "done",
        None => candidates_chosen || sync_login,
    }
}

/// Whether every ready check passes, asked for up to 10 s: an upgrade has just restarted what they ask about.
fn ready_after_upgrade() -> bool {
    let t = std::time::Instant::now();
    loop {
        if platform::ready_checks().iter().all(|(_, ok)| *ok) {
            return true;
        }
        if t.elapsed() > std::time::Duration::from_secs(10) {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

/// The Common settings page (#444): what it shows first is what the Configurator would, and Next saves it
/// as the Configurator's Keyboard and Theme pages do, so a Next without a change keeps everything.
#[derive(Clone, Debug, PartialEq)]
pub struct Common {
    pub traditional: bool,
    pub page_size: i32,
    pub picnic: bool,
    pub vertical: bool,
    chinese: rime::Chinese,
    candidates: Candidates,
}

impl Common {
    pub fn load() -> Self {
        Self::load_for(false)
    }

    pub fn load_for(update: bool) -> Self {
        Self::from(
            platform::chinese_settings(),
            platform::candidates(),
            update || platform::candidates_chosen(),
        )
    }

    fn from(chinese: rime::Chinese, candidates: Candidates, chosen: bool) -> Self {
        Common {
            traditional: chinese.traditional,
            page_size: chinese.page_size,
            picnic: candidates.picnic || !chosen,
            vertical: candidates.vertical,
            chinese,
            candidates,
        }
    }

    fn applied(&self) -> (rime::Chinese, Candidates) {
        let chinese = rime::Chinese {
            traditional: self.traditional,
            page_size: self.page_size,
            ..self.chinese.clone()
        };
        let candidates = Candidates {
            picnic: self.picnic,
            vertical: self.vertical,
            ..self.candidates.clone()
        };
        (chinese, candidates)
    }

    pub fn save(&self) -> std::io::Result<()> {
        let (chinese, candidates) = self.applied();
        crate::save_candidates(&chinese, &candidates)
    }

    pub fn to_lines(&self) -> String {
        let b = |on: bool| u8::from(on);
        format!(
            "traditional={}\npage-size={}\npicnic={}\nvertical={}\n",
            b(self.traditional),
            self.page_size,
            b(self.picnic),
            b(self.vertical)
        )
    }

    pub fn with(mut self, pairs: &[String]) -> Self {
        for (key, value) in pairs.iter().filter_map(|p| p.split_once('=')) {
            match key {
                "traditional" => self.traditional = value == "1",
                "page-size" => {
                    self.page_size = value.parse().map_or(self.page_size, |n: i32| n.clamp(5, 9))
                }
                "picnic" => self.picnic = value == "1",
                "vertical" => self.vertical = value == "1",
                _ => {}
            }
        }
        self
    }
}

/// What the last page checks (#445): each row is done, or says what is left with a button that does it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Need {
    InputMethod,
    LogIn,
    ImModule {
        file: std::path::PathBuf,
        line: usize,
        text: String,
    },
    Languages,
    ConflictAutostart,
}

pub fn keep_done(before: &[(Need, bool)], mut now: Vec<(Need, bool)>) -> Vec<(Need, bool)> {
    for (i, (need, _)) in before.iter().enumerate() {
        if !now.iter().any(|(n, _)| n == need) {
            now.insert(i.min(now.len()), (need.clone(), true));
        }
    }
    now
}

fn home_short(path: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    match home.as_deref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

fn ready_rows(checks: &[(Need, bool)]) -> Vec<ReadyCheck> {
    checks
        .iter()
        .map(|(need, ok)| {
            let (kind, file, line, text) = match need {
                Need::InputMethod => (
                    ReadyCheckKind::LinuxImRunning,
                    String::new(),
                    0,
                    String::new(),
                ),
                Need::LogIn => (
                    ReadyCheckKind::SessionEnvLogin,
                    String::new(),
                    0,
                    String::new(),
                ),
                Need::ImModule { file, line, text } => (
                    ReadyCheckKind::ConflictingImModule,
                    home_short(file),
                    *line as i32,
                    text.clone(),
                ),
                Need::Languages => (
                    ReadyCheckKind::WindowsTipMissing,
                    String::new(),
                    0,
                    String::new(),
                ),
                Need::ConflictAutostart => (
                    ReadyCheckKind::LeftoverFcitx5Autostart,
                    String::new(),
                    0,
                    String::new(),
                ),
            };
            let own = matches!(need, Need::ImModule { file, .. }
                if std::fs::OpenOptions::new().append(true).open(file).is_ok());
            ReadyCheck {
                kind,
                ok: *ok,
                own,
                file,
                line,
                text,
            }
        })
        .collect()
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn server_input_valid(server: &str) -> bool {
    let trimmed = server.trim();
    trimmed.is_empty() || sync::normalize_server(trimmed).is_some()
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn can_submit_sync(server: &str, user: &str, password: &str) -> bool {
    !server.trim().is_empty()
        && !user.trim().is_empty()
        && !password.is_empty()
        && sync::normalize_server(server).is_some()
}

/// KWin takes a Wayland window's icon from the launcher its app id names, and the wizard runs before
/// SebType's launcher is installed (#439): a hidden launcher of its own, with the pig, until it closes.
pub struct WizardLauncher(Vec<std::path::PathBuf>);

impl WizardLauncher {
    pub const APP_ID: &'static str = "sebtype-setup";

    pub fn write(data: &std::path::Path) -> std::io::Result<Self> {
        let icon = data.join("sebtype/setup-icon.png");
        let desktop = data.join(format!("applications/{}.desktop", Self::APP_ID));
        let made = WizardLauncher(vec![desktop.clone(), icon.clone()]);
        for p in &made.0 {
            if let Some(dir) = p.parent() {
                std::fs::create_dir_all(dir)?;
            }
        }
        std::fs::write(&icon, sebtype_ui::art::MASCOT_PNG)?;
        std::fs::write(
            &desktop,
            format!(
                "[Desktop Entry]\nType=Application\nName=SebType Setup\nIcon={}\nExec=true\nNoDisplay=true\n",
                icon.display()
            ),
        )?;
        Ok(made)
    }
}

impl Drop for WizardLauncher {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Where the wizard starts.
pub enum Start {
    /// Linux: Welcome, then the installer at this path; `started_file` is written once the window shows.
    Install {
        installer: std::path::PathBuf,
        started_file: Option<std::path::PathBuf>,
    },
    /// Windows Setup has welcomed, set the languages and copied the files.
    AfterInstall {
        started_file: Option<std::path::PathBuf>,
        ready_event: Option<String>,
    },
}

fn apply_common_to_ui(st: &mut UiState, common: &Common, langs: &[(String, bool)]) {
    let on = |id: &str| langs.iter().any(|(i, on)| i == id && *on);
    st.setup.lang_en = on("en");
    st.setup.lang_zh = on("zh");
    st.setup.lang_wb = on("wb");
    st.setup.lang_ja = on("ja");
    st.setup.traditional = common.traditional;
    st.setup.page_size = common.page_size;
    st.setup.picnic = common.picnic;
    st.setup.vertical = common.vertical;
}

pub fn run(start: Start, loc: Locale) {
    let (after_install, started_file, ready_event) = match &start {
        Start::Install { started_file, .. } => (false, started_file.clone(), None),
        Start::AfterInstall {
            started_file,
            ready_event,
        } => (true, started_file.clone(), ready_event.clone()),
    };
    let _ready_signal = ReadySignal::new(started_file, ready_event);
    #[cfg(target_os = "linux")]
    let update = platform::installed_configurator().exists();
    #[cfg(not(target_os = "linux"))]
    let update = std::env::args().any(|a| a == "--upgrade");
    let upgrade = update && done();

    let mut wizard = WizardState::new();
    if after_install {
        wizard.step = if !upgrade {
            mark("started");
            Step::Common
        } else if ready_after_upgrade() {
            return;
        } else {
            Step::Ready
        };
    }

    #[cfg(target_os = "linux")]
    let _launcher = WizardLauncher::write(&platform::data()).ok();

    let mut initial = UiState::new_setup(FormFactor::Desktop, loc);
    let opaque_chrome = sebtype_ui::desktop::prefer_opaque_chrome();
    initial.opaque_chrome = opaque_chrome;
    initial.setup.step = wizard.step.into();
    initial.setup.install_phase = (&wizard.install_phase).into();
    initial.setup.open_configurator = wizard.open_configurator;
    initial.setup.installed = update;
    initial.setup.upgrade = upgrade;

    if after_install {
        initial.setup.first_step = SetupStep::Common;
        initial.setup.show_langs = false;
        apply_common_to_ui(&mut initial, &Common::load_for(update), &[]);
    }

    // For screenshots (pc/configurator/test.sh): --step N opens that step; --theme picnic|system sets style.
    let cli_step: Option<i32> = std::env::args()
        .position(|a| a == "--step")
        .and_then(|i| std::env::args().nth(i + 1)?.parse().ok());
    if let Some(step_i) = cli_step {
        apply_common_to_ui(
            &mut initial,
            &Common::load(),
            &platform::langs().unwrap_or_default(),
        );
        initial.setup.step = SetupStep::from_index(step_i);
    }
    if let Some(theme) = std::env::args().skip_while(|a| a != "--theme").nth(1) {
        initial.setup.picnic = theme != "system";
    }

    let auto_start_install =
        cli_step.is_none() && upgrade && matches!(start, Start::Install { .. });
    #[cfg(target_os = "linux")]
    let installer_path = match &start {
        Start::Install { installer, .. } => Some(installer.clone()),
        Start::AfterInstall { .. } => None,
    };

    let (ev_tx, ev_rx) = mpsc::channel::<Vec<UiEvent>>();
    let cur_step = Arc::new(Mutex::new(initial.setup.step));
    let fixing_active = Arc::new(AtomicBool::new(false));
    let _ = SETUP_TURN_HOOK.set(SetupTurnHook {
        ev_tx: ev_tx.clone(),
        cur_step: cur_step.clone(),
        fixing_active: fixing_active.clone(),
        ready_signal: _ready_signal.downgrade(),
    });

    // Ensure `try_run()` returns cleanly on exit so `WizardLauncher::drop` removes its temporary
    // desktop entry and icon file.
    sebtype_ui::rune::orderly_exit();

    let initial_ready_snapshot = (initial.setup.ready, initial.setup.ready_checks.clone());

    let app = sebtype_ui::build_app(initial, (660.0, 650.0), WizardLauncher::APP_ID)
        .args(std::iter::empty::<String>())
        .on_ready(|_| {
            if let Some(hook) = SETUP_TURN_HOOK.get() {
                if let Some(signal) = hook.ready_signal.upgrade() {
                    signal.signal_now();
                }
            }
        })
        .turn_scope(|_| {}, drain_setup_events);
    let handle = app.handle();

    let checks = Arc::new(Mutex::new(Vec::<(Need, bool)>::new()));
    let last_ready = Arc::new(Mutex::new(initial_ready_snapshot));
    let checking = Arc::new(AtomicBool::new(false));

    struct ResetFlagOnDrop(Arc<AtomicBool>);
    impl Drop for ResetFlagOnDrop {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }

    let trigger_recheck = {
        let handle = handle.clone();
        let checks = checks.clone();
        let last_ready = last_ready.clone();
        let checking = checking.clone();
        move || {
            if checking.swap(true, Ordering::AcqRel) {
                return;
            }
            let (h, checks, last_ready, checking) = (
                handle.clone(),
                checks.clone(),
                last_ready.clone(),
                checking.clone(),
            );
            std::thread::spawn(move || {
                let _reset = ResetFlagOnDrop(checking);
                let rows = {
                    let mut c = checks.lock().unwrap_or_else(|e| e.into_inner());
                    *c = keep_done(&c, platform::ready_checks());
                    ready_rows(&c)
                };
                let ready = rows.iter().all(|r| r.ok);
                let changed = {
                    let mut prev = last_ready.lock().unwrap_or_else(|e| e.into_inner());
                    if prev.0 == ready && prev.1 == rows {
                        false
                    } else {
                        *prev = (ready, rows.clone());
                        true
                    }
                };
                if changed {
                    h.update(move |st, _| {
                        st.setup.ready = ready;
                        st.setup.ready_checks = rows;
                    });
                }
            });
        }
    };

    if cli_step.is_some() || *cur_step.lock().unwrap_or_else(|e| e.into_inner()) == SetupStep::Ready
    {
        trigger_recheck();
    }
    if auto_start_install {
        let _ = ev_tx.send(vec![UiEvent::SetupStartInstall]);
    }

    // Periodic 2-second ready recheck while Step::Ready is shown and no fix is running;
    // uses Condvar for prompt exit and only wakes the UI when check results actually change.
    let stop_ticker = Arc::new((Mutex::new(false), Condvar::new()));
    {
        let stop = stop_ticker.clone();
        let cur_step = cur_step.clone();
        let fixing_active = fixing_active.clone();
        let ev_tx = ev_tx.clone();
        std::thread::spawn(move || {
            let (lock, cvar) = &*stop;
            let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*stopped {
                let (guard, _) = cvar
                    .wait_timeout(stopped, std::time::Duration::from_secs(2))
                    .unwrap_or_else(|e| e.into_inner());
                stopped = guard;
                if *stopped {
                    break;
                }
                drop(stopped);
                if *cur_step.lock().unwrap_or_else(|e| e.into_inner()) == SetupStep::Ready
                    && !fixing_active.load(Ordering::Relaxed)
                {
                    let _ = ev_tx.send(vec![UiEvent::SetupRecheck]);
                }
                stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
            }
        });
    }

    // Controller thread handling Setup Wizard UiEvents.
    {
        let h = handle.clone();
        let checks = checks.clone();
        let recheck_fn = trigger_recheck.clone();
        std::thread::spawn(move || {
            while let Ok(events) = ev_rx.recv() {
                for ev in events {
                    match ev {
                        UiEvent::SetupStartInstall => {
                            #[cfg(target_os = "linux")]
                            if let Some(installer_bg) = installer_path.clone() {
                                h.update(|st, _| {
                                    st.setup.step = SetupStep::Installing;
                                    st.setup.install_phase = UiInstallPhase::Packages;
                                    st.setup.install_error.clear();
                                });
                                let h_bg = h.clone();
                                std::thread::spawn(move || {
                                    if let Err(e) = platform::run_root_installer(&installer_bg) {
                                        let msg = e.to_string();
                                        h_bg.update(move |st, _| {
                                            st.setup.install_phase = UiInstallPhase::Failed;
                                            st.setup.install_error = msg;
                                        });
                                        return;
                                    }
                                    h_bg.update(|st, _| {
                                        st.setup.install_phase = UiInstallPhase::UserSetup;
                                    });
                                    match platform::run_user_setup() {
                                        Ok(()) if upgrade => {
                                            let ready = ready_after_upgrade();
                                            if ready {
                                                h_bg.quit();
                                            } else {
                                                h_bg.update(|st, _| {
                                                    st.setup.step = SetupStep::Ready;
                                                });
                                            }
                                        }
                                        Ok(()) => {
                                            mark("started");
                                            let (common, langs) = (
                                                Common::load_for(update),
                                                platform::langs().unwrap_or_default(),
                                            );
                                            h_bg.update(move |st, _| {
                                                st.setup.install_error.clear();
                                                apply_common_to_ui(st, &common, &langs);
                                                st.setup.step = SetupStep::Common;
                                            });
                                        }
                                        Err(e) => {
                                            let msg = e.to_string();
                                            h_bg.update(move |st, _| {
                                                st.setup.install_phase = UiInstallPhase::Failed;
                                                st.setup.install_error = msg;
                                            });
                                        }
                                    }
                                });
                            }
                        }
                        UiEvent::SetupSaveCommon => {
                            let (tx, rx) = mpsc::channel();
                            h.update(move |st, _| {
                                st.setup.common_busy = true;
                                let _ = tx.send((
                                    st.setup.show_langs,
                                    st.setup.lang_en,
                                    st.setup.lang_zh,
                                    st.setup.lang_wb,
                                    st.setup.lang_ja,
                                    st.setup.traditional,
                                    st.setup.page_size,
                                    st.setup.picnic,
                                    st.setup.vertical,
                                ));
                            });
                            if let Ok((
                                show_langs,
                                lang_en,
                                lang_zh,
                                lang_wb,
                                lang_ja,
                                traditional,
                                page_size,
                                picnic,
                                vertical,
                            )) = rx.recv()
                            {
                                let h_bg = h.clone();
                                let recheck = recheck_fn.clone();
                                std::thread::spawn(move || {
                                    let common = Common {
                                        traditional,
                                        page_size,
                                        picnic,
                                        vertical,
                                        ..Common::load_for(update)
                                    };
                                    let langs: Vec<(String, bool)> = if !show_langs {
                                        Vec::new()
                                    } else {
                                        platform::langs().unwrap_or_default()
                                    }
                                    .into_iter()
                                    .map(|(id, _)| {
                                        let on = match id.as_str() {
                                            "en" => lang_en,
                                            "zh" => lang_zh,
                                            "wb" => lang_wb,
                                            "ja" => lang_ja,
                                            _ => false,
                                        };
                                        (id, on)
                                    })
                                    .collect();
                                    let saved = if langs.is_empty() {
                                        Ok(())
                                    } else {
                                        platform::set_langs(&langs).map(|_| ())
                                    }
                                    .and_then(|_| common.save());
                                    match saved {
                                        Ok(()) => {
                                            let already_synced = sync::load().enabled;
                                            if already_synced {
                                                mark("done");
                                            }
                                            h_bg.update(move |st, _| {
                                                st.setup.common_busy = false;
                                                st.setup.common_error.clear();
                                                st.setup.step = if already_synced {
                                                    SetupStep::Ready
                                                } else {
                                                    SetupStep::Sync
                                                };
                                            });
                                            if already_synced {
                                                recheck();
                                            }
                                        }
                                        Err(e) => {
                                            let msg = e.to_string();
                                            h_bg.update(move |st, _| {
                                                st.setup.common_busy = false;
                                                st.setup.common_error = msg;
                                            });
                                        }
                                    }
                                });
                            }
                        }
                        UiEvent::SetupSkipSync => {
                            mark("done");
                            h.update(|st, _| {
                                st.setup.sync_check_gen = st.setup.sync_check_gen.wrapping_add(1);
                                st.setup.sync_error.clear();
                                st.setup.step = SetupStep::Ready;
                            });
                            recheck_fn();
                        }
                        UiEvent::SetupSaveSync {
                            server,
                            user,
                            password,
                        } => {
                            let Some(server) = sync::normalize_server(&server) else {
                                h.update(|st, _| {
                                    st.setup.sync_error = "An https:// address".into();
                                });
                                continue;
                            };
                            let user = user.trim().to_string();
                            let (tx, rx) = mpsc::channel();
                            h.update(move |st, _| {
                                let check_first = matches!(
                                    st.setup.sync_check,
                                    SyncCheck::None | SyncCheck::Connected
                                );
                                st.setup.sync_check_gen = st.setup.sync_check_gen.wrapping_add(1);
                                let gen = st.setup.sync_check_gen;
                                st.setup.sync_busy = true;
                                st.setup.sync_error.clear();
                                if check_first {
                                    st.setup.sync_check = SyncCheck::Checking;
                                }
                                let _ = tx.send((check_first, gen));
                            });
                            let Ok((check_first, check_gen)) = rx.recv() else {
                                continue;
                            };
                            let h_bg = h.clone();
                            let recheck = recheck_fn.clone();
                            std::thread::spawn(move || {
                                if check_first {
                                    let check = sync::check(&server, &user, &password);
                                    if check != sync::Check::Connected {
                                        let sc = crate::sync_check(Some(check));
                                        h_bg.update(move |st, _| {
                                            if st.setup.sync_check_gen != check_gen {
                                                return;
                                            }
                                            st.setup.sync_busy = false;
                                            st.setup.sync_check = sc;
                                        });
                                        return;
                                    }
                                    let (still_tx, still_rx) = mpsc::channel();
                                    h_bg.update(move |st, _| {
                                        let ok = st.setup.sync_check_gen == check_gen;
                                        if ok {
                                            st.setup.sync_check = SyncCheck::Connected;
                                        }
                                        let _ = still_tx.send(ok);
                                    });
                                    if !still_rx.recv().unwrap_or(false) {
                                        return;
                                    }
                                    std::thread::sleep(std::time::Duration::from_millis(1500));
                                }
                                let res = sync::save_login(server, user, &password);
                                match res {
                                    Ok(_) => {
                                        mark("done");
                                        h_bg.update(move |st, _| {
                                            if st.setup.sync_check_gen != check_gen {
                                                return;
                                            }
                                            st.setup.sync_busy = false;
                                            st.setup.sync_error.clear();
                                            st.setup.step = SetupStep::Ready;
                                        });
                                        recheck();
                                    }
                                    Err(e) => {
                                        h_bg.update(move |st, _| {
                                            if st.setup.sync_check_gen != check_gen {
                                                return;
                                            }
                                            st.setup.sync_busy = false;
                                            st.setup.sync_error = e;
                                        });
                                    }
                                }
                            });
                        }
                        UiEvent::SetupFinish => {
                            let (tx, rx) = mpsc::channel();
                            h.update(move |st, _| {
                                let _ = tx.send(st.setup.open_configurator);
                            });
                            if rx.recv().unwrap_or(false) {
                                #[cfg(target_os = "linux")]
                                let bin = platform::installed_configurator();
                                #[cfg(not(target_os = "linux"))]
                                let bin = std::env::current_exe().unwrap_or_default();
                                let _ = std::process::Command::new(bin).spawn();
                            }
                            h.quit();
                        }
                        UiEvent::SetupRecheck => {
                            recheck_fn();
                        }
                        UiEvent::SetupFix(i) => {
                            let need = checks
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .get(i)
                                .map(|(n, _)| n.clone());
                            let Some(need) = need else { continue };
                            h.update(move |st, _| {
                                st.setup.fixing = Some(i);
                                st.setup.ready_error.clear();
                            });
                            let h_bg = h.clone();
                            let recheck = recheck_fn.clone();
                            std::thread::spawn(move || {
                                let done = platform::fix(&need).map_err(|e| e.to_string());
                                h_bg.update(move |st, _| {
                                    st.setup.fixing = None;
                                    st.setup.ready_error = done.err().unwrap_or_default();
                                });
                                recheck();
                            });
                        }
                        _ => {}
                    }
                }
            }
        });
    }

    let gpu_giveup = crate::GpuGiveUpWatcher::install();
    let run_res = app.try_run();
    let giveup_msg = gpu_giveup.take_message();
    drop(gpu_giveup);
    {
        let (lock, cvar) = &*stop_ticker;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cvar.notify_all();
    }
    #[cfg(target_os = "linux")]
    drop(_launcher);
    if let Some(msg) = giveup_msg {
        crate::handle_gpu_giveup(opaque_chrome, &msg, || drop(_ready_signal));
    }
    if let Err(e) = run_res {
        eprintln!("sebtype-configurator --setup: {e}");
        drop(_ready_signal);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wizard_launcher_names_the_pig_and_goes_when_dropped() {
        let data =
            std::env::temp_dir().join(format!("sebtype-wizard-launcher-{}", std::process::id()));
        let desktop = data.join("applications/sebtype-setup.desktop");
        let icon = data.join("sebtype/setup-icon.png");
        let launcher = WizardLauncher::write(&data).unwrap();
        let entry = std::fs::read_to_string(&desktop).unwrap();
        assert!(
            entry.contains(&format!("\nIcon={}\n", icon.display())),
            "{entry}"
        );
        assert!(entry.contains("\nNoDisplay=true\n"), "{entry}");
        assert!(std::fs::read(&icon).unwrap().starts_with(b"\x89PNG"));
        drop(launcher);
        assert!(!desktop.exists() && !icon.exists());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn wizard_happy_path_with_sync() {
        let mut st = WizardState::new();
        assert_eq!(st.step, Step::Welcome);
        assert!(st.open_configurator);

        st.start_install();
        assert_eq!(st.step, Step::Installing);
        assert_eq!(st.install_phase, InstallPhase::Packages);

        st.packages_installed();
        assert_eq!(st.install_phase, InstallPhase::UserSetup);

        st.install_succeeded();
        assert_eq!(st.step, Step::Common);

        st.common_saved();
        assert_eq!(st.step, Step::Sync);

        st.sync_succeeded();
        assert_eq!(st.step, Step::Ready);
        assert!(st.sync_signed_in);
    }

    #[test]
    fn setup_done() {
        assert!(done_from(Some("done"), false, false));
        assert!(
            !done_from(Some("started"), true, true),
            "quit before the last page"
        );
        assert!(
            done_from(None, true, false),
            "0.3.0's, with a candidate window style chosen"
        );
        assert!(done_from(None, false, true), "0.3.0's, with a sync login");
        assert!(!done_from(None, false, false), "a new account");
    }

    #[test]
    fn wizard_failure_retry_and_skip_sync() {
        let mut st = WizardState::new();
        st.start_install();
        st.install_failed("cancelled".into());
        assert_eq!(st.step, Step::Installing);
        assert_eq!(st.install_phase, InstallPhase::Failed);
        assert_eq!(st.install_error.as_deref(), Some("cancelled"));

        st.start_install();
        assert_eq!(st.install_phase, InstallPhase::Packages);
        assert_eq!(st.install_error, None);

        st.packages_installed();
        st.install_succeeded();
        assert_eq!(st.step, Step::Common);
        st.common_saved();
        assert_eq!(st.step, Step::Sync);

        st.skip_sync();
        assert_eq!(st.step, Step::Ready);
        assert!(!st.sync_signed_in);
    }

    #[test]
    fn common_settings_page_writes_the_settings() {
        let candidates = Candidates {
            vertical: false,
            font_size: 13,
            picnic: true,
            pinyin_row: false,
        };
        let conf = String::new();
        let page = Common::from(crate::conf::chinese(&conf), candidates.clone(), true);
        assert_eq!((page.traditional, page.page_size), (false, 6));
        let system = Candidates {
            picnic: false,
            ..candidates.clone()
        };
        assert!(Common::from(crate::conf::chinese(&conf), system.clone(), false).picnic);
        assert!(!Common::from(crate::conf::chinese(&conf), system, true).picnic);
        let (c, k) = page.applied();
        assert_eq!(
            crate::conf::set_chinese(&conf, &c),
            conf,
            "a Next without a change writes nothing"
        );
        assert_eq!(k, candidates);

        let mut chinese = crate::conf::chinese(&conf);
        chinese.emoji = false;
        let conf = crate::conf::set_chinese(&conf, &chinese);
        let page = Common::from(crate::conf::chinese(&conf), candidates.clone(), true).with(&[
            "traditional=1".into(),
            "page-size=8".into(),
            "picnic=0".into(),
            "vertical=1".into(),
        ]);
        assert_eq!(
            page.to_lines(),
            "traditional=1\npage-size=8\npicnic=0\nvertical=1\n"
        );
        let (c, k) = page.applied();
        let conf = crate::conf::set_chinese(&conf, &c);
        let saved = crate::conf::chinese(&conf);
        assert!(saved.traditional && !saved.emoji);
        assert_eq!(saved.page_size, 8);
        assert_eq!(
            k,
            Candidates {
                vertical: true,
                font_size: 13,
                picnic: false,
                pinyin_row: false,
            }
        );
    }

    #[test]
    fn a_done_step_stays_ticked() {
        let module = |line| Need::ImModule {
            file: "/home/a/.profile".into(),
            line,
            text: "export QT_IM_MODULE=fcitx".into(),
        };
        let first = keep_done(
            &[],
            vec![
                (Need::InputMethod, true),
                (module(3), false),
                (module(9), false),
                (Need::LogIn, false),
            ],
        );
        let now = keep_done(
            &first,
            vec![
                (Need::InputMethod, true),
                (module(9), false),
                (Need::LogIn, false),
            ],
        );
        assert_eq!(now[1], (module(3), true));
        assert_eq!(now.len(), 4);
        let rows = ready_rows(&now);
        assert_eq!(
            rows.iter().map(|r| (r.kind, r.ok)).collect::<Vec<_>>(),
            [
                (ReadyCheckKind::LinuxImRunning, true),
                (ReadyCheckKind::ConflictingImModule, true),
                (ReadyCheckKind::ConflictingImModule, false),
                (ReadyCheckKind::SessionEnvLogin, false),
            ]
        );
        assert!(
            !rows[1].own,
            "a file that isn't there isn't the person's to change"
        );
    }

    #[test]
    fn sync_field_validation() {
        assert!(server_input_valid(""));
        assert!(server_input_valid("   "));
        assert!(server_input_valid("sync.example.com"));
        assert!(server_input_valid("https://sync.example.com:8443/sebtype"));
        assert!(server_input_valid("http://127.0.0.1:8080"));
        assert!(!server_input_valid("http://example.com"));
        assert!(!server_input_valid("ftp://sync.example.com"));
        assert!(!server_input_valid("has space.example.com"));

        assert!(!can_submit_sync("", "alice", "pw"));
        assert!(!can_submit_sync("sync.example.com", "", "pw"));
        assert!(!can_submit_sync("sync.example.com", "alice", ""));
        assert!(!can_submit_sync("http://example.com", "alice", "pw"));
        assert!(can_submit_sync("sync.example.com", "alice", "pw"));
        assert!(can_submit_sync("https://sync.example.com", "alice", " "));
    }

    #[test]
    fn sync_fields_are_greyed_while_the_check_and_save_run() {
        use sebtype_ui::rune::{Env, Key, KeyEvent, Mods};

        let mut s = UiState::new_setup(FormFactor::Desktop, Locale::En);
        s.setup.step = SetupStep::Sync;
        let mut rt = sebtype_ui::build_app(s, (620.0, 600.0), WizardLauncher::APP_ID)
            .headless_runtime((620.0, 600.0), Env::new(false, 2.0));
        rt.frame(0.0);

        for key in [
            "setup-sync-server",
            "setup-sync-user",
            "setup-sync-password",
        ] {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);

            rt.update(|st, _| st.setup.sync_busy = true);
            rt.frame(1.0 / 60.0);
            rt.key(KeyEvent {
                key: Key::Text("a".into()),
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);
            match key {
                "setup-sync-server" => assert_eq!(rt.state.setup.edit_sync_server.text, ""),
                "setup-sync-user" => assert_eq!(rt.state.setup.edit_sync_user.text, ""),
                _ => assert!(rt.state.setup.sync_password_string().is_empty()),
            }

            rt.update(|st, _| st.setup.sync_busy = false);
            rt.frame(1.0 / 60.0);
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
            rt.key(KeyEvent {
                key: Key::Text("b".into()),
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);
            match key {
                "setup-sync-server" => assert_eq!(rt.state.setup.edit_sync_server.text, "b"),
                "setup-sync-user" => assert_eq!(rt.state.setup.edit_sync_user.text, "b"),
                _ => assert_eq!(rt.state.setup.sync_password_string(), "b"),
            }
        }
    }

    #[test]
    fn ready_signal_is_idempotent_and_fires_on_drop() {
        use std::sync::atomic::AtomicUsize;

        let dir = std::env::temp_dir().join(format!(
            "sebtype-ready-signal-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::create_dir_all(&dir);

        // Explicit signal_now fires once, writes started_file, and Drop does not fire again.
        let file1 = dir.join("started1");
        let calls1 = Arc::new(AtomicUsize::new(0));
        let calls1_cb = calls1.clone();
        let sig1 = ReadySignal::with_callback(Some(file1.clone()), None, move || {
            calls1_cb.fetch_add(1, Ordering::SeqCst);
        });
        let weak1 = sig1.downgrade();
        sig1.signal_now();
        assert_eq!(std::fs::read_to_string(&file1).unwrap(), "1");
        assert_eq!(calls1.load(Ordering::SeqCst), 1);
        sig1.signal_now();
        if let Some(inner) = weak1.upgrade() {
            inner.signal_now();
        }
        drop(sig1);
        assert_eq!(calls1.load(Ordering::SeqCst), 1);

        // Without calling signal_now, Drop fires exactly once and writes started_file.
        let file2 = dir.join("started2");
        let calls2 = Arc::new(AtomicUsize::new(0));
        let calls2_cb = calls2.clone();
        {
            let _sig2 = ReadySignal::with_callback(Some(file2.clone()), None, move || {
                calls2_cb.fetch_add(1, Ordering::SeqCst);
            });
            assert!(!file2.exists());
            assert_eq!(calls2.load(Ordering::SeqCst), 0);
        }
        assert_eq!(std::fs::read_to_string(&file2).unwrap(), "1");
        assert_eq!(calls2.load(Ordering::SeqCst), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
