//! Linux account setup, migration, backup, and undo subcommands (`--setup-linux`), invoked by the
//! thin `pc/linux/setup-ime.sh` wrapper (#870 Phase 2).
//!
//! All pure-Rust parsing/rewriting/planning lives in [`crate::setup_common`]; this module performs
//! the Linux filesystem, symlink/permission, systemd, KWin, D-Bus, and Flatpak operations while
//! respecting `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `SEBTYPE_SYS_ROOT`, and `PATH` (for stubbed tests).

use crate::setup_common::{
    self, clean_fcitx5_profile_text, configurator_desktop_entry, extract_imfile_xmod,
    insert_desktop_managed_marker, is_sebtype_imfile_text, is_sebtype_legacy_imfile_text,
    linux_session_warnings, next_archive_path, oldest_backup_file, restore_fcitx5_profile_text,
    rewrite_wechat_desktop_text, scan_env_text, timestamp_now, update_service_unit,
    update_timer_unit, LinuxSessionCheck, RestoreProfileOutcome,
};
use std::{
    env, fs, io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicI32, Ordering},
    thread,
    time::{Duration, Instant},
};

const SEBTYPE_DESKTOP: &str = "/usr/share/applications/dev.sebb.SebType.desktop";
const SYS_CONFIGURATOR: &str = "/usr/libexec/sebtype/sebtype-configurator";

#[derive(Debug, Default)]
pub struct ApplyOptions {
    pub dry_run: bool,
    pub need_restart: bool,
    pub configurator_stale: bool,
    pub self_cmd: String,
    pub source_bin: Option<PathBuf>,
    pub source_icon: Option<PathBuf>,
    pub prior_changes: usize,
    pub prior_warnings: usize,
}

#[derive(Debug, Default)]
pub struct UndoAllOptions {
    pub self_cmd: String,
    pub librime_failed: bool,
}

struct Paths {
    home: PathBuf,
    config: PathBuf,
    data: PathBuf,
    sys_root: PathBuf,
    backup: PathBuf,
    backups_root: PathBuf,
    kwin_im_backup: PathBuf,
    app_dir: PathBuf,
    app_bin: PathBuf,
    app_desktop: PathBuf,
    app_icon: PathBuf,
    imfile: PathBuf,
    legacy_imfile: PathBuf,
    wechat_desktop: PathBuf,
    wechat_autostart: PathBuf,
    sys_fcitx5_autostart: PathBuf,
    fcitx5_autostart: PathBuf,
}

impl Paths {
    fn from_env(stamp: &str) -> Self {
        let home = PathBuf::from(env::var_os("HOME").unwrap_or_default());
        let xdg = |var: &str, fallback: &str| {
            env::var_os(var)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(fallback))
        };
        let config = xdg("XDG_CONFIG_HOME", ".config");
        let data = xdg("XDG_DATA_HOME", ".local/share");
        let sys_root_raw = env::var("SEBTYPE_SYS_ROOT").unwrap_or_default();
        let sys_root = PathBuf::from(sys_root_raw.trim_end_matches('/'));
        let backups_root = data.join("sebtype/backup");
        let backup = backups_root.join(stamp);
        let kwin_im_backup = backups_root.join("kwin-im.txt");
        let app_dir = data.join("sebtype/configurator");
        let app_bin = app_dir.join("sebtype-configurator");
        let app_desktop = data.join("applications/sebtype-configurator.desktop");
        let app_icon = data.join("icons/hicolor/192x192/apps/sebtype-configurator.png");
        let imfile = config.join("environment.d/zz-sebtype-im.conf");
        let legacy_imfile = config.join("environment.d/90-sebtype-im.conf");
        let wechat_desktop = data.join("applications/wechat.desktop");
        let wechat_autostart = config.join("autostart/wechat.desktop");
        let sys_fcitx5_autostart =
            sys_path(&sys_root, "/etc/xdg/autostart/org.fcitx.Fcitx5.desktop");
        let fcitx5_autostart = config.join("autostart/org.fcitx.Fcitx5.desktop");
        Self {
            home,
            config,
            data,
            sys_root,
            backup,
            backups_root,
            kwin_im_backup,
            app_dir,
            app_bin,
            app_desktop,
            app_icon,
            imfile,
            legacy_imfile,
            wechat_desktop,
            wechat_autostart,
            sys_fcitx5_autostart,
            fcitx5_autostart,
        }
    }
}

fn sys_path(sys_root: &Path, abs: &str) -> PathBuf {
    if sys_root.as_os_str().is_empty() {
        PathBuf::from(abs)
    } else {
        sys_root.join(abs.trim_start_matches('/'))
    }
}

fn current_euid() -> u32 {
    fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0)
}

fn find_in_path(prog: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(prog);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

fn path_exists_or_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn is_regular_file_not_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

fn files_equal(a: &Path, b: &Path) -> bool {
    match (fs::read(a), fs::read(b)) {
        (Ok(ba), Ok(bb)) => ba == bb,
        _ => false,
    }
}

fn run_capture(prog: &str, args: &[&str]) -> Option<std::process::Output> {
    Command::new(prog).args(args).output().ok()
}

fn run_quiet(prog: &str, args: &[&str]) -> bool {
    Command::new(prog)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

// --- Backup, atomic write, and symlink-preserving restore ---

fn save_deref(src: &Path, backup_dir: &Path, name: Option<&str>) -> io::Result<()> {
    fs::create_dir_all(backup_dir)?;
    let fname =
        name.unwrap_or_else(|| src.file_name().and_then(|n| n.to_str()).unwrap_or("backup"));
    let dst = backup_dir.join(fname);
    fs::copy(src, &dst)?;
    if let Ok(meta) = fs::metadata(src) {
        let _ = fs::set_permissions(&dst, meta.permissions());
    }
    Ok(())
}

fn save_link(src: &Path, backup_dir: &Path, name: Option<&str>) -> io::Result<()> {
    fs::create_dir_all(backup_dir)?;
    let fname =
        name.unwrap_or_else(|| src.file_name().and_then(|n| n.to_str()).unwrap_or("backup"));
    let dst = backup_dir.join(fname);
    if path_exists_or_symlink(&dst) {
        let _ = fs::remove_file(&dst);
    }
    if is_symlink(src) {
        let target = fs::read_link(src)?;
        std::os::unix::fs::symlink(target, &dst)?;
    } else {
        fs::copy(src, &dst)?;
        if let Ok(meta) = fs::metadata(src) {
            let _ = fs::set_permissions(&dst, meta.permissions());
        }
    }
    Ok(())
}

fn restore_backup(src: &Path, dst: &Path) -> io::Result<()> {
    let parent = dst
        .parent()
        .ok_or_else(|| io::Error::other("no parent dir"))?;
    fs::create_dir_all(parent)?;
    let stamp = format!(
        ".sebtype-restore-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    );
    let tmp = parent.join(stamp);
    let prep = if is_symlink(src) {
        fs::read_link(src).and_then(|target| std::os::unix::fs::symlink(target, &tmp))
    } else {
        fs::copy(src, &tmp).map(|_| {
            if let Ok(meta) = fs::metadata(src) {
                let _ = fs::set_permissions(&tmp, meta.permissions());
            }
        })
    };
    if let Err(e) = prep {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

fn write_atomic_mode(dst: &Path, content: &[u8], mode: u32) -> io::Result<()> {
    let parent = dst
        .parent()
        .ok_or_else(|| io::Error::other("no parent dir"))?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".sebtype-tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    if let Err(e) = fs::write(&tmp, content) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(mode));
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

// --- KWin / D-Bus / systemd / process helpers (using PATH commands for real + stubbed tests) ---

fn has_kconfig() -> bool {
    find_in_path("kreadconfig6").is_some() && find_in_path("kwriteconfig6").is_some()
}

fn kread(file: &str, group: &str, key: &str) -> String {
    run_capture(
        "kreadconfig6",
        &["--file", file, "--group", group, "--key", key],
    )
    .filter(|o| o.status.success())
    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    .unwrap_or_default()
}

fn kwin_reconfigure() {
    if let Some(qdbus) = find_in_path("qdbus6").or_else(|| find_in_path("qdbus-qt6")) {
        let _ = Command::new(qdbus)
            .args(["org.kde.KWin", "/KWin", "reconfigure"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    } else {
        let _ = run_quiet(
            "busctl",
            &[
                "--user",
                "call",
                "org.kde.KWin",
                "/KWin",
                "org.kde.KWin",
                "reconfigure",
            ],
        );
    }
}

fn kwin_set_im(val: &str) -> bool {
    if run_quiet(
        "kwriteconfig6",
        &[
            "--notify",
            "--file",
            "kwinrc",
            "--group",
            "Wayland",
            "--key",
            "InputMethod",
            val,
        ],
    ) {
        kwin_reconfigure();
        true
    } else {
        false
    }
}

fn sebtype_on_dbus() -> bool {
    run_quiet("busctl", &["--user", "status", "dev.sebb.SebType"])
}

fn sebtype_pid() -> Option<String> {
    let out = run_capture("busctl", &["--user", "status", "dev.sebb.SebType"])?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find_map(|l| l.strip_prefix("PID="))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn sebtype_under_kwin() -> bool {
    let me = current_euid().to_string();
    let Some(out) = run_capture("ps", &["-o", "euid=,ppid=", "-C", "sebtype-im"]) else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(uid), Some(ppid)) = (parts.next(), parts.next()) {
            if uid == me {
                if let Some(pout) = run_capture("ps", &["-o", "comm=", "-p", ppid]) {
                    if String::from_utf8_lossy(&pout.stdout).trim() == "kwin_wayland" {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn fcitx5_running() -> bool {
    let me = current_euid().to_string();
    let Some(out) = run_capture("ps", &["-o", "euid=,pid=", "-C", "fcitx5"]) else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().any(|line| {
        let mut parts = line.split_whitespace();
        matches!((parts.next(), parts.next()), (Some(uid), Some(_)) if uid == me)
    })
}

fn wait_sebtype_up() -> bool {
    for _ in 0..25 {
        if sebtype_on_dbus() {
            return true;
        }
        thread::sleep(Duration::from_millis(200));
    }
    sebtype_on_dbus()
}

fn wait_sebtype_down() -> bool {
    for _ in 0..25 {
        if RESTART_SIGNAL.load(Ordering::SeqCst) != 0 {
            return false;
        }
        if !sebtype_on_dbus() && !sebtype_under_kwin() {
            return true;
        }
        thread::sleep(Duration::from_millis(200));
    }
    false
}

const SIGHUP: i32 = 1;
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
const SIG_ERR: usize = usize::MAX;

static RESTART_SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
}

extern "C" fn on_restart_signal(sig: i32) {
    RESTART_SIGNAL.store(sig, Ordering::SeqCst);
}

struct SignalTrap {
    prev: [(i32, usize); 3],
}

impl SignalTrap {
    fn install() -> Self {
        RESTART_SIGNAL.store(0, Ordering::SeqCst);
        let handler = on_restart_signal as *const () as usize;
        let mut prev = [(SIGHUP, SIG_ERR), (SIGINT, SIG_ERR), (SIGTERM, SIG_ERR)];
        for (sig, saved) in &mut prev {
            // SAFETY: `on_restart_signal` only performs an async-signal-safe atomic store.
            *saved = unsafe { signal(*sig, handler) };
        }
        Self { prev }
    }
}

impl Drop for SignalTrap {
    fn drop(&mut self) {
        for &(sig, saved) in &self.prev {
            if saved != SIG_ERR {
                // SAFETY: Restores the handler previously returned by `signal`.
                unsafe {
                    signal(sig, saved);
                }
            }
        }
    }
}

fn sebtype_has_deleted_exe() -> bool {
    let Some(pid) = sebtype_pid() else {
        return false;
    };
    fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .is_some_and(|p| p.to_string_lossy().ends_with(" (deleted)"))
}

fn kwin_runs_sebtype() -> bool {
    has_kconfig()
        && run_quiet("busctl", &["--user", "status", "org.kde.KWin"])
        && kread("kwinrc", "Wayland", "InputMethod") == SEBTYPE_DESKTOP
}

/// Stops `sebtype-im` under KWin and restores `dev.sebb.SebType.desktop`, catching `SIGHUP`,
/// `SIGINT`, and `SIGTERM` so an interruption never leaves KWin's `InputMethod` cleared.
/// Returns `0` on success, `1` on restore failure, or `128 + sig` if interrupted by a signal.
fn kwin_restart_sebtype_with(
    mut set_im: impl FnMut(&str) -> bool,
    mut wait_down: impl FnMut() -> bool,
    mut wait_up: impl FnMut() -> bool,
) -> i32 {
    let trap = SignalTrap::install();
    let _ = set_im("");
    let _ = wait_down();
    let restored_ok = set_im(SEBTYPE_DESKTOP);
    if !restored_ok {
        eprintln!(
            "warning: couldn't set KWin's virtual keyboard back to SebType: \
             pick it in System Settings → Keyboard → Virtual Keyboard"
        );
    }
    let sig = RESTART_SIGNAL.load(Ordering::SeqCst);
    drop(trap);
    if sig != 0 {
        return 128 + sig;
    }
    let _ = wait_up();
    if restored_ok {
        0
    } else {
        1
    }
}

fn kwin_restart_sebtype() -> i32 {
    kwin_restart_sebtype_with(kwin_set_im, wait_sebtype_down, wait_sebtype_up)
}

fn systemctl_show_env() -> String {
    run_capture("systemctl", &["--user", "show-environment"])
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn env_var_from_lines(text: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    text.lines()
        .find_map(|l| l.strip_prefix(&prefix))
        .map(str::to_string)
}

fn plasma_env() -> (bool, Option<String>, Option<String>) {
    let me = current_euid().to_string();
    let Some(out) = run_capture("ps", &["-o", "euid=,pid=", "-C", "plasmashell"]) else {
        return (false, None, None);
    };
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut parts = line.split_whitespace();
        if let (Some(uid), Some(pid)) = (parts.next(), parts.next()) {
            if uid == me {
                if let Ok(bytes) = fs::read(format!("/proc/{pid}/environ")) {
                    let text = String::from_utf8_lossy(&bytes).replace('\0', "\n");
                    return (
                        true,
                        env_var_from_lines(&text, "XMODIFIERS"),
                        env_var_from_lines(&text, "IBUS_USE_PORTAL"),
                    );
                }
            }
        }
    }
    (false, None, None)
}

fn sorted_glob(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == ext))
        .collect();
    out.sort();
    out
}

fn collect_env_files(p: &Paths) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let push_if_file = |list: &mut Vec<PathBuf>, path: PathBuf| {
        if path.is_file() {
            list.push(path);
        }
    };
    push_if_file(&mut files, sys_path(&p.sys_root, "/etc/environment"));
    files.extend(sorted_glob(
        &sys_path(&p.sys_root, "/etc/environment.d"),
        "conf",
    ));
    files.extend(sorted_glob(
        &sys_path(&p.sys_root, "/usr/lib/environment.d"),
        "conf",
    ));
    files.extend(sorted_glob(&p.config.join("environment.d"), "conf"));
    files.extend(sorted_glob(&p.config.join("plasma-workspace/env"), "sh"));
    push_if_file(&mut files, sys_path(&p.sys_root, "/etc/profile"));
    files.extend(sorted_glob(&sys_path(&p.sys_root, "/etc/profile.d"), "sh"));
    for dot in [
        ".profile",
        ".bash_profile",
        ".bashrc",
        ".zshenv",
        ".zprofile",
    ] {
        push_if_file(&mut files, p.home.join(dot));
    }
    files
}

// --- Change / warning tracker ---

struct Reporter {
    dry: bool,
    changes: usize,
    todo: usize,
}

impl Reporter {
    fn change(&mut self, what: &str) -> bool {
        self.changes += 1;
        if self.dry {
            println!("would: {what}");
            false
        } else {
            println!("change: {what}");
            true
        }
    }
    fn warn(&mut self, what: &str) {
        println!("warning: {what}");
        self.todo += 1;
    }
}

fn clean_legacy_fcitx5_profile(p: &Paths, rep: &mut Reporter) -> io::Result<()> {
    let profile = p.config.join("fcitx5/profile");
    if !profile.is_file() {
        return Ok(());
    }
    let text = match fs::read_to_string(&profile) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let Some(updated) = clean_fcitx5_profile_text(&text) else {
        return Ok(());
    };
    if rep.change(&format!(
        "remove legacy sebtype entry from {} (backup in {})",
        profile.display(),
        p.backup.display()
    )) {
        save_deref(&profile, &p.backup, None)?;
        let real = fs::canonicalize(&profile).unwrap_or(profile);
        let mode = fs::metadata(&real)
            .map(|m| m.permissions().mode() & 0o7777)
            .unwrap_or(0o644);
        write_atomic_mode(&real, updated.as_bytes(), mode)?;
    }
    Ok(())
}

fn fix_wechat_desktop(
    p: &Paths,
    rep: &mut Reporter,
    src: &Path,
    dst: &Path,
    backup_name: &str,
) -> io::Result<()> {
    if !src.is_file() {
        return Ok(());
    }
    let orig = fs::read_to_string(src)?;
    let Some(mut rewritten) = rewrite_wechat_desktop_text(&orig) else {
        return Ok(());
    };
    if rep.change(&format!(
        "set QT_IM_MODULE=ibus IBUS_USE_PORTAL=1 for WeChat in {}",
        dst.display()
    )) {
        let mode = if src == dst {
            save_link(dst, &p.backup, Some(backup_name))?;
            fs::metadata(dst)
                .map(|m| m.permissions().mode() & 0o7777)
                .unwrap_or(0o644)
        } else {
            rewritten = insert_desktop_managed_marker(&rewritten);
            0o644
        };
        write_atomic_mode(dst, rewritten.as_bytes(), mode)?;
    }
    Ok(())
}

// ============================================================================
// Subcommand: apply (and --dry-run)
// ============================================================================

pub fn run_apply(opts: ApplyOptions) -> i32 {
    let stamp = timestamp_now();
    let p = Paths::from_env(&stamp);
    let mut rep = Reporter {
        dry: opts.dry_run,
        changes: opts.prior_changes,
        todo: opts.prior_warnings,
    };
    let need_restart = opts.need_restart;

    // 2. KWin virtual keyboard (/usr/bin/sebtype-im)
    if has_kconfig() {
        let cur_im = kread("kwinrc", "Wayland", "InputMethod");
        if cur_im != SEBTYPE_DESKTOP {
            if rep.change(&format!(
                "set KWin's virtual keyboard to SebType in {}/kwinrc",
                p.config.display()
            )) {
                if !p.kwin_im_backup.is_file() {
                    if let Err(e) = write_atomic_mode(&p.kwin_im_backup, cur_im.as_bytes(), 0o644) {
                        eprintln!(
                            "error: write KWin backup {}: {e}",
                            p.kwin_im_backup.display()
                        );
                        return 1;
                    }
                }
                if !kwin_set_im(SEBTYPE_DESKTOP) {
                    return 1;
                }
                let _ = wait_sebtype_up();
            }
        } else if !opts.dry_run && kwin_runs_sebtype() {
            let restart_now = need_restart
                || !sebtype_on_dbus()
                || sebtype_has_deleted_exe()
                || !sebtype_under_kwin();
            if restart_now && rep.change("restart SebType under KWin") {
                if !sebtype_under_kwin() && sebtype_on_dbus() {
                    let _ = run_quiet(
                        "busctl",
                        &[
                            "--user",
                            "call",
                            "dev.sebb.SebType",
                            "/dev/sebb/SebType",
                            "dev.sebb.SebType.Control1",
                            "Quit",
                        ],
                    );
                }
                let rc = kwin_restart_sebtype();
                if rc != 0 {
                    return rc;
                }
            }
        }
    }

    // 3. XWayland environment.d drop-in (zz-sebtype-im.conf) + legacy 90-sebtype-im.conf cleanup
    let cur_sys_env = systemctl_show_env();
    let cur_xmod = env_var_from_lines(&cur_sys_env, "XMODIFIERS");
    let cur_portal = env_var_from_lines(&cur_sys_env, "IBUS_USE_PORTAL");
    let mut prev_imfile_xmod = None;
    for f in [&p.imfile, &p.legacy_imfile] {
        if let Ok(text) = fs::read_to_string(f) {
            if let Some(v) = extract_imfile_xmod(&text) {
                prev_imfile_xmod = Some(v);
                break;
            }
        }
    }
    let (has_plasma, plasma_xmod, plasma_portal) = plasma_env();
    let proc_xmod = env::var("XMODIFIERS").ok();
    let fcitx_xmod = [
        cur_xmod.as_deref(),
        prev_imfile_xmod.as_deref(),
        proc_xmod.as_deref(),
        plasma_xmod.as_deref(),
    ]
    .into_iter()
    .flatten()
    .find(|&v| v == "@im=fcitx" || v == "@im=fcitx5")
    .map(str::to_string);

    let imfile_ok = fs::read_to_string(&p.imfile).is_ok_and(|t| {
        t.lines().any(|l| l == "XMODIFIERS=@im=sebtype")
            && t.lines().any(|l| l == "IBUS_USE_PORTAL=1")
    });
    if !imfile_ok {
        if rep.change(&format!(
            "write XMODIFIERS=@im=sebtype and IBUS_USE_PORTAL=1 to {} (applies at next login)",
            p.imfile.display()
        )) {
            let is_managed_regular = is_regular_file_not_symlink(&p.imfile)
                && fs::read_to_string(&p.imfile)
                    .is_ok_and(|t| t.lines().any(|l| l == "# Managed by SebType"));
            let content = if path_exists_or_symlink(&p.imfile) && !is_managed_regular {
                if let Err(e) = save_link(&p.imfile, &p.backup, Some("zz-sebtype-im.conf")) {
                    eprintln!("error: backup {}: {e}", p.imfile.display());
                    return 1;
                }
                "XMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n"
            } else {
                "# Managed by SebType\nXMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n"
            };
            if let Err(e) = write_atomic_mode(&p.imfile, content.as_bytes(), 0o644) {
                eprintln!("error: write {}: {e}", p.imfile.display());
                return 1;
            }
            let _ = run_quiet(
                "systemctl",
                &[
                    "--user",
                    "set-environment",
                    "XMODIFIERS=@im=sebtype",
                    "IBUS_USE_PORTAL=1",
                ],
            );
        }
    } else if !cur_sys_env.is_empty()
        && (cur_xmod.as_deref() != Some("@im=sebtype") || cur_portal.as_deref() != Some("1"))
        && rep.change(
            "update systemd user environment with XMODIFIERS=@im=sebtype and IBUS_USE_PORTAL=1",
        )
    {
        let _ = run_quiet(
            "systemctl",
            &[
                "--user",
                "set-environment",
                "XMODIFIERS=@im=sebtype",
                "IBUS_USE_PORTAL=1",
            ],
        );
    }

    if path_exists_or_symlink(&p.legacy_imfile) {
        let is_legacy_ours = is_regular_file_not_symlink(&p.legacy_imfile)
            && fs::read_to_string(&p.legacy_imfile)
                .is_ok_and(|t| is_sebtype_legacy_imfile_text(&t));
        if is_legacy_ours {
            if rep.change(&format!(
                "remove legacy {} (replaced by {})",
                p.legacy_imfile.display(),
                p.imfile.display()
            )) {
                let _ = fs::remove_file(&p.legacy_imfile);
            }
        } else if rep.change(&format!(
            "remove legacy {} (replaced by {}; backup in {})",
            p.legacy_imfile.display(),
            p.imfile.display(),
            p.backup.display()
        )) {
            if let Err(e) = save_link(&p.legacy_imfile, &p.backup, Some("90-sebtype-im.conf")) {
                eprintln!("error: backup {}: {e}", p.legacy_imfile.display());
                return 1;
            }
            let _ = fs::remove_file(&p.legacy_imfile);
        }
    }

    // 4. Report global *_IM_MODULE= and stale XMODIFIERS=@im=fcitx
    let env_files = collect_env_files(&p);
    let mut stale_xmod_found = false;
    let mut all_xmod_hits = Vec::new();
    for f in &env_files {
        let Ok(bytes) = fs::read(f) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let check_xmod = *f != p.imfile && *f != p.legacy_imfile;
        let (im_hits, xmod_hits) = scan_env_text(f, &text, check_xmod);
        for hit in im_hits {
            rep.warn(&format!(
                "global IM module set, remove it unless an app needs it: {hit}"
            ));
        }
        all_xmod_hits.extend(xmod_hits);
    }
    for hit in all_xmod_hits {
        rep.warn(&format!(
            "stale Fcitx XMODIFIERS set, remove or update it to @im=sebtype: {hit}"
        ));
        stale_xmod_found = true;
    }
    let session_env_now = systemctl_show_env();
    for line in session_env_now.lines() {
        if setup_common::im_module_line(line) {
            rep.warn(&format!(
                "global IM module in the session environment: {line}"
            ));
        }
    }

    // 5. Dead Flatpak overrides
    for id in ["com.qq.QQ", "com.tencent.WeChat"] {
        let f = p.data.join("flatpak/overrides").join(id);
        if !f.is_file() {
            continue;
        }
        if run_quiet("flatpak", &["info", id]) {
            continue;
        }
        if rep.change(&format!(
            "remove unused Flatpak override {} (backup in {})",
            f.display(),
            p.backup.display()
        )) {
            if let Err(e) = save_deref(&f, &p.backup, None).and_then(|_| fs::remove_file(&f)) {
                eprintln!("error: remove {}: {e}", f.display());
                return 1;
            }
        }
    }

    // 6. WeChat launcher & autostart entry
    let wechat_src = if p.wechat_desktop.is_file() {
        p.wechat_desktop.clone()
    } else {
        PathBuf::from("/usr/share/applications/wechat.desktop")
    };
    if let Err(e) = fix_wechat_desktop(
        &p,
        &mut rep,
        &wechat_src,
        &p.wechat_desktop,
        "wechat.desktop",
    ) {
        eprintln!("error: wechat launcher: {e}");
        return 1;
    }
    if p.wechat_autostart.is_file() {
        if let Err(e) = fix_wechat_desktop(
            &p,
            &mut rep,
            &p.wechat_autostart,
            &p.wechat_autostart,
            "autostart-wechat.desktop",
        ) {
            eprintln!("error: wechat autostart: {e}");
            return 1;
        }
    }

    // 7. Free Alt+` from Plasma's "Walk Through Windows of Current Application"
    const ALT_GRAVE: u32 = 0x0800_0000 | 0x60;
    const META_GRAVE: u32 = 0x1000_0000 | 0x60;
    let walk = [
        "kwin",
        "Walk Through Windows of Current Application",
        "KWin",
        "Walk Through Windows of Current Application",
    ];
    if let Some(out) = run_capture(
        "busctl",
        &[
            "--user",
            "call",
            "org.kde.kglobalaccel",
            "/kglobalaccel",
            "org.kde.KGlobalAccel",
            "shortcutKeys",
            "as",
            "4",
            walk[0],
            walk[1],
            walk[2],
            walk[3],
        ],
    ) {
        let padded = format!(" {} ", String::from_utf8_lossy(&out.stdout));
        if padded.contains(&format!(" {ALT_GRAVE} "))
            && rep.change(&format!(
                "free Alt+` from Plasma's \"{}\" shortcut, which keeps Meta+`",
                walk[1]
            ))
        {
            let meta_s = META_GRAVE.to_string();
            let _ = run_quiet(
                "busctl",
                &[
                    "--user",
                    "call",
                    "org.kde.kglobalaccel",
                    "/kglobalaccel",
                    "org.kde.KGlobalAccel",
                    "setForeignShortcutKeys",
                    "asa(ai)",
                    "4",
                    walk[0],
                    walk[1],
                    walk[2],
                    walk[3],
                    "1",
                    "4",
                    &meta_s,
                    "0",
                    "0",
                    "0",
                ],
            );
        }
    }

    // 8. Clean up legacy 0.4.x shims, mask Fcitx5 autostart, stop running Fcitx5
    let old_theme = p.data.join("icons/SebType");
    if old_theme.is_dir()
        && rep.change(&format!(
            "remove the old SebType icon theme {}",
            old_theme.display()
        ))
    {
        if has_kconfig() && kread("kdeglobals", "Icons", "Theme") == "SebType" {
            let inherited = fs::read_to_string(old_theme.join("index.theme"))
                .ok()
                .and_then(|t| {
                    t.lines()
                        .find_map(|l| l.strip_prefix("Inherits="))
                        .map(str::to_string)
                })
                .unwrap_or_default();
            if !inherited.is_empty() {
                let _ = run_quiet(
                    "kwriteconfig6",
                    &[
                        "--file",
                        "kdeglobals",
                        "--group",
                        "Icons",
                        "--key",
                        "Theme",
                        &inherited,
                    ],
                );
            } else {
                let _ = run_quiet(
                    "kwriteconfig6",
                    &[
                        "--file",
                        "kdeglobals",
                        "--group",
                        "Icons",
                        "--key",
                        "Theme",
                        "--delete",
                    ],
                );
            }
            let _ = run_quiet(
                "busctl",
                &[
                    "--user",
                    "emit",
                    "/KIconLoader",
                    "org.kde.KIconLoader",
                    "iconChanged",
                    "i",
                    "0",
                ],
            );
            let _ = run_quiet(
                "busctl",
                &[
                    "--user",
                    "emit",
                    "/KGlobalSettings",
                    "org.kde.KGlobalSettings",
                    "notifyChange",
                    "ii",
                    "4",
                    "0",
                ],
            );
        }
        let _ = fs::remove_dir_all(&old_theme);
    }

    let old_tray_conf = p.data.join("fcitx5/addon/notificationitem.conf");
    if fs::read_to_string(&old_tray_conf).is_ok_and(|t| t.lines().any(|l| l == "Library=sebtype"))
        && rep.change(&format!(
            "remove legacy SebType tray shim {}",
            old_tray_conf.display()
        ))
    {
        let _ = fs::remove_file(&old_tray_conf);
    }

    let old_picnic_theme = p.data.join("fcitx5/themes/sebtype-picnic");
    if old_picnic_theme.is_dir()
        && rep.change(&format!(
            "remove legacy Picnic theme folder {}",
            old_picnic_theme.display()
        ))
    {
        let _ = fs::remove_dir_all(&old_picnic_theme);
    }

    if let Err(e) = clean_legacy_fcitx5_profile(&p, &mut rep) {
        eprintln!("error: clean fcitx5 profile: {e}");
        return 1;
    }

    if p.sys_fcitx5_autostart.is_file()
        && !fs::read_to_string(&p.fcitx5_autostart)
            .is_ok_and(|t| t.lines().any(|l| l == "Hidden=true"))
        && rep.change(&format!(
            "mask system Fcitx5 autostart in {}",
            p.fcitx5_autostart.display()
        ))
    {
        let is_managed_regular = is_regular_file_not_symlink(&p.fcitx5_autostart)
            && fs::read_to_string(&p.fcitx5_autostart)
                .is_ok_and(|t| t.lines().any(|l| l == "X-SebType-Managed=true"));
        let content = if path_exists_or_symlink(&p.fcitx5_autostart) && !is_managed_regular {
            if let Err(e) = save_link(
                &p.fcitx5_autostart,
                &p.backup,
                Some("autostart-fcitx5.desktop"),
            ) {
                eprintln!("error: backup {}: {e}", p.fcitx5_autostart.display());
                return 1;
            }
            "[Desktop Entry]\nType=Application\nName=Fcitx 5\nHidden=true\n"
        } else {
            "[Desktop Entry]\nType=Application\nName=Fcitx 5\nHidden=true\nX-SebType-Managed=true\n"
        };
        if let Err(e) = write_atomic_mode(&p.fcitx5_autostart, content.as_bytes(), 0o644) {
            eprintln!("error: write {}: {e}", p.fcitx5_autostart.display());
            return 1;
        }
    }

    if (fcitx5_running()
        || run_quiet(
            "systemctl",
            &[
                "--user",
                "is-active",
                "--quiet",
                "app-org.fcitx.Fcitx5@autostart.service",
            ],
        ))
        && rep.change("stop running Fcitx5 so it doesn't compete with SebType")
    {
        let _ = run_quiet(
            "systemctl",
            &["--user", "stop", "app-org.fcitx.Fcitx5@autostart.service"],
        );
        if fcitx5_running() && !run_quiet("fcitx5-remote", &["-e"]) {
            let uid_s = current_euid().to_string();
            let _ = run_quiet("pkill", &["-u", &uid_s, "-x", "fcitx5"]);
        }
    }

    // 9. SebType Configurator install, in-process one-time migration, and daily update check
    let sys_app_bin = Path::new(SYS_CONFIGURATOR);
    let launch_bin = if is_executable(sys_app_bin) {
        sys_app_bin.to_path_buf()
    } else {
        p.app_bin.clone()
    };
    let want_desktop = configurator_desktop_entry(&launch_bin);
    let src_bin_ok = opts.source_bin.as_deref().is_some_and(is_executable);
    let bin_matches = src_bin_ok
        && opts
            .source_bin
            .as_deref()
            .is_some_and(|s| files_equal(s, &p.app_bin));
    let icon_needs_copy = opts
        .source_icon
        .as_deref()
        .is_some_and(|s| s.is_file() && !files_equal(s, &p.app_icon));
    let desktop_matches = fs::read_to_string(&p.app_desktop)
        .ok()
        .is_some_and(|d| d == want_desktop);

    let need_bin_install =
        src_bin_ok && (opts.configurator_stale || !bin_matches || icon_needs_copy);
    if need_bin_install
        && rep.change(&format!(
            "install SebType Configurator in {} with its app-menu entry (undo: {} --undo-configurator)",
            p.app_dir.display(),
            opts.self_cmd
        ))
    {
        if let Some(src_bin) = opts.source_bin.as_deref().filter(|s| is_executable(s)) {
            let _ = fs::create_dir_all(&p.app_dir);
            if let Some(parent) = p.app_icon.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let new_bin = p.app_dir.join("sebtype-configurator.new");
            if let Err(e) = fs::copy(src_bin, &new_bin)
                .and_then(|_| fs::set_permissions(&new_bin, fs::Permissions::from_mode(0o755)))
                .and_then(|_| fs::rename(&new_bin, &p.app_bin))
            {
                eprintln!("error: install configurator: {e}");
                return 1;
            }
            if let Some(src_icon) = opts.source_icon.as_deref().filter(|s| s.is_file()) {
                if let Err(e) = fs::copy(src_icon, &p.app_icon) {
                    eprintln!("error: install configurator icon: {e}");
                    return 1;
                }
            }
            if !desktop_matches {
                if let Some(parent) = p.app_desktop.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if let Err(e) = fs::write(&p.app_desktop, &want_desktop) {
                    eprintln!("error: write {}: {e}", p.app_desktop.display());
                    return 1;
                }
            }
        }
    } else if !need_bin_install
        && !desktop_matches
        && rep.change(&format!(
            "update SebType Configurator app-menu entry {}",
            p.app_desktop.display()
        ))
    {
        if let Some(parent) = p.app_desktop.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Err(e) = fs::write(&p.app_desktop, &want_desktop) {
            eprintln!("error: write {}: {e}", p.app_desktop.display());
            return 1;
        }
    }

    // One-time migration on install/upgrade (in-process).
    if !opts.dry_run {
        let classic_err = crate::linux::migrate_classicui().err();
        if let Some(e) = &classic_err {
            eprintln!("candidates migration: {e}");
        }
        if let Err(e) = crate::migrate_learning() {
            eprintln!("learning: {e}");
            rep.warn(
                "SebType Configurator couldn't migrate settings; it tries again when it starts",
            );
        }
    }

    // 9b. Daily update check systemd user units
    let update_units = p.config.join("systemd/user");
    let want_service = update_service_unit(&launch_bin);
    let want_timer = update_timer_unit();
    let svc_path = update_units.join("sebtype-update.service");
    let tmr_path = update_units.join("sebtype-update.timer");
    let svc_ok = fs::read_to_string(&svc_path).ok().as_deref() == Some(want_service.as_str());
    let tmr_ok = fs::read_to_string(&tmr_path).ok().as_deref() == Some(want_timer);
    if (!svc_ok || !tmr_ok)
        && rep.change(&format!(
            "schedule SebType's daily update check (undo: {} --undo-configurator)",
            opts.self_cmd
        ))
    {
        if let Err(e) = fs::create_dir_all(&update_units)
            .and_then(|_| fs::write(&svc_path, &want_service))
            .and_then(|_| fs::write(&tmr_path, want_timer))
        {
            eprintln!("error: write update units: {e}");
            return 1;
        }
        let reloaded = run_quiet("systemctl", &["--user", "daemon-reload"])
            && run_quiet(
                "systemctl",
                &["--user", "enable", "--now", "sebtype-update.timer"],
            );
        if !reloaded {
            rep.warn("the daily update check couldn't start: systemctl --user enable --now sebtype-update.timer");
        }
    }

    // Self-check of the live session.
    let live_sys_env = systemctl_show_env();
    let check = LinuxSessionCheck {
        sebtype_under_kwin: sebtype_under_kwin(),
        pre_sys_env_nonempty: !cur_sys_env.is_empty(),
        pre_portal: cur_portal,
        env_ibus_use_portal: env::var("IBUS_USE_PORTAL").ok(),
        has_plasma,
        plasma_xmod,
        plasma_portal,
        fcitx_xmod,
        live_xmod: env_var_from_lines(&live_sys_env, "XMODIFIERS"),
        live_portal: env_var_from_lines(&live_sys_env, "IBUS_USE_PORTAL"),
        stale_xmod_found,
    };
    for w in linux_session_warnings(&check) {
        rep.warn(&w);
    }

    if opts.dry_run {
        println!(
            "dry run: {} change(s) to make, {} warning(s)",
            rep.changes, rep.todo
        );
    } else {
        println!("done: {} change(s), {} warning(s)", rep.changes, rep.todo);
    }
    0
}

// ============================================================================
// Subcommand: undo-configurator
// ============================================================================

fn acquire_schedule_lock(lock_path: &Path) -> Option<fs::File> {
    if !lock_path.is_file() {
        return None;
    }
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_path)
    else {
        return None;
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(100));
            }
            Err(_) => {
                println!(
                    "warning: a SebType Configurator or sync has held sync's schedule lock for 30 s: \
                     removing sync without it; close it, or it may plan a sync again"
                );
                return None;
            }
        }
    }
}

fn remove_file_checked(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            eprintln!("error: remove {}: {e}", path.display());
            Err(e)
        }
    }
}

fn remove_dir_all_checked(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            eprintln!("error: remove {}: {e}", path.display());
            Err(e)
        }
    }
}

pub fn run_undo_configurator() -> i32 {
    let stamp = timestamp_now();
    let p = Paths::from_env(&stamp);
    let mut failed = false;
    for f in [&p.app_desktop, &p.app_icon] {
        if f.is_file() {
            println!("change: remove {}", f.display());
            if remove_file_checked(f).is_err() {
                failed = true;
            }
        }
    }
    let sync_units = p.config.join("systemd/user");
    let lock_path = p.data.join("sebtype/schedule.lock");
    let mut schedule_lock = acquire_schedule_lock(&lock_path);

    if sync_units.join("sebtype-sync.timer").is_file() {
        println!("change: stop and remove SebType's sync timer and network trigger");
        let _ = run_quiet(
            "systemctl",
            &[
                "--user",
                "disable",
                "--now",
                "sebtype-sync.timer",
                "sebtype-sync.path",
            ],
        );
        let _ = run_quiet(
            "systemctl",
            &[
                "--user",
                "stop",
                "sebtype-sync-soon.timer",
                "sebtype-sync-network.service",
            ],
        );
        for name in [
            "sebtype-sync.timer",
            "sebtype-sync.path",
            "sebtype-sync.service",
            "sebtype-sync-network.service",
        ] {
            if remove_file_checked(&sync_units.join(name)).is_err() {
                failed = true;
            }
        }
        let _ = run_quiet("systemctl", &["--user", "daemon-reload"]);
    }
    if p.data.join("sebtype/sync.json").is_file() && find_in_path("secret-tool").is_some() {
        println!("change: remove SebType's sync login from the keyring");
        let _ = run_quiet(
            "secret-tool",
            &["clear", "service", "SebType sync", "username", "login"],
        );
    }
    if sync_units.join("sebtype-update.timer").is_file() {
        println!("change: stop and remove SebType's daily update check");
        let _ = run_quiet(
            "systemctl",
            &["--user", "disable", "--now", "sebtype-update.timer"],
        );
        let _ = run_quiet("systemctl", &["--user", "stop", "sebtype-update.service"]);
        for name in ["sebtype-update.timer", "sebtype-update.service"] {
            if remove_file_checked(&sync_units.join(name)).is_err() {
                failed = true;
            }
        }
        let _ = run_quiet("systemctl", &["--user", "daemon-reload"]);
    }
    let mut update_dirs = Vec::new();
    if let Some(rt) = env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        update_dirs.push(PathBuf::from(rt).join("sebtype-updates"));
    }
    let cache = env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| p.home.join(".cache"));
    update_dirs.push(cache.join("sebtype-updates"));
    for d in update_dirs {
        if d.is_dir() {
            println!("change: remove {}", d.display());
            if remove_dir_all_checked(&d).is_err() {
                failed = true;
            }
        }
    }
    for name in [
        "sync.json",
        "sync.lock",
        "sebtype_sync.py",
        "network-state",
        "schedule.lock",
        "update.json",
    ] {
        let f = p.data.join("sebtype").join(name);
        if name == "schedule.lock" {
            drop(schedule_lock.take());
        }
        if f.is_file() {
            println!("change: remove {}", f.display());
            if remove_file_checked(&f).is_err() {
                failed = true;
            }
        }
    }
    if p.app_dir.is_dir() {
        println!("change: remove {}", p.app_dir.display());
        if remove_dir_all_checked(&p.app_dir).is_err() {
            failed = true;
        }
    }
    let picnic = p.data.join("fcitx5/themes/sebtype-picnic");
    if picnic.is_dir() {
        println!("change: remove {}", picnic.display());
        if remove_dir_all_checked(&picnic).is_err() {
            failed = true;
        }
    }
    i32::from(failed)
}

// ============================================================================
// Subcommand: undo-all
// ============================================================================

pub fn run_undo_all(opts: UndoAllOptions) -> i32 {
    let stamp = timestamp_now();
    let p = Paths::from_env(&stamp);
    let mut undos_failed: Vec<String> = Vec::new();

    if run_undo_configurator() != 0 {
        undos_failed.push("--undo-configurator".into());
    }
    if opts.librime_failed {
        undos_failed.push("--undo-librime".into());
    }

    // Restore KWin [Wayland] InputMethod from backup/kwin-im.txt only if that .desktop exists
    if has_kconfig() {
        let cur_im = kread("kwinrc", "Wayland", "InputMethod");
        if cur_im == SEBTYPE_DESKTOP {
            let mut prev_im = fs::read_to_string(&p.kwin_im_backup)
                .unwrap_or_default()
                .trim()
                .to_string();
            if !prev_im.is_empty() && Path::new(&prev_im).is_file() {
                println!(
                    "change: restore KWin's virtual keyboard to {prev_im} in {}/kwinrc",
                    p.config.display()
                );
            } else {
                if !prev_im.is_empty() {
                    println!(
                        "warning: saved KWin virtual keyboard {prev_im} no longer exists; clearing {}/kwinrc",
                        p.config.display()
                    );
                }
                prev_im.clear();
                println!(
                    "change: clear KWin's virtual keyboard in {}/kwinrc",
                    p.config.display()
                );
            }
            if !kwin_set_im(&prev_im) {
                undos_failed.push("kwin-inputmethod".into());
            }
        }
    }

    if sebtype_on_dbus() {
        println!("change: stop sebtype-im");
        let _ = run_quiet(
            "busctl",
            &[
                "--user",
                "call",
                "dev.sebb.SebType",
                "/dev/sebb/SebType",
                "dev.sebb.SebType.Control1",
                "Quit",
            ],
        );
        let _ = wait_sebtype_down();
    }

    // Remove or restore environment.d drop-ins and unset XMODIFIERS / IBUS_USE_PORTAL if SebType set them
    let mut had_sebtype_xmod = false;
    let mut had_sebtype_portal = false;
    if path_exists_or_symlink(&p.imfile) {
        let im_text = fs::read_to_string(&p.imfile).unwrap_or_default();
        if is_regular_file_not_symlink(&p.imfile)
            && im_text.lines().any(|l| l == "# Managed by SebType")
        {
            had_sebtype_xmod = true;
            had_sebtype_portal = true;
            println!("change: remove {}", p.imfile.display());
            if remove_file_checked(&p.imfile).is_err() {
                undos_failed.push("zz-sebtype-im.conf".into());
            }
        } else if let Some(b) = oldest_backup_file(&p.backups_root, "zz-sebtype-im.conf") {
            if im_text.lines().any(|l| l == "XMODIFIERS=@im=sebtype") {
                had_sebtype_xmod = true;
            }
            if im_text.lines().any(|l| l == "IBUS_USE_PORTAL=1") {
                had_sebtype_portal = true;
            }
            println!(
                "change: put back {} from {}",
                p.imfile.display(),
                b.display()
            );
            if restore_backup(&b, &p.imfile).is_ok() {
                let restored = fs::read_to_string(&p.imfile).unwrap_or_default();
                if restored.lines().any(|l| l == "XMODIFIERS=@im=sebtype") {
                    had_sebtype_xmod = false;
                }
                if restored.lines().any(|l| l == "IBUS_USE_PORTAL=1") {
                    had_sebtype_portal = false;
                }
            } else {
                undos_failed.push("zz-sebtype-im.conf".into());
            }
        } else if is_regular_file_not_symlink(&p.imfile) && is_sebtype_imfile_text(&im_text) {
            had_sebtype_xmod = true;
            had_sebtype_portal = true;
            println!("change: remove {}", p.imfile.display());
            if remove_file_checked(&p.imfile).is_err() {
                undos_failed.push("zz-sebtype-im.conf".into());
            }
        }
    }

    let legacy_backup = oldest_backup_file(&p.backups_root, "90-sebtype-im.conf");
    let legacy_backup_is_ours = legacy_backup.as_deref().is_some_and(|b| {
        is_regular_file_not_symlink(b)
            && fs::read_to_string(b).is_ok_and(|t| is_sebtype_legacy_imfile_text(&t))
    });
    if let Some(b) = legacy_backup.filter(|_| !legacy_backup_is_ours) {
        println!(
            "change: put back {} from {}",
            p.legacy_imfile.display(),
            b.display()
        );
        if restore_backup(&b, &p.legacy_imfile).is_err() {
            undos_failed.push("90-sebtype-im.conf".into());
        }
    } else if is_regular_file_not_symlink(&p.legacy_imfile)
        && fs::read_to_string(&p.legacy_imfile).is_ok_and(|t| is_sebtype_legacy_imfile_text(&t))
    {
        had_sebtype_xmod = true;
        println!("change: remove {}", p.legacy_imfile.display());
        if remove_file_checked(&p.legacy_imfile).is_err() {
            undos_failed.push("90-sebtype-im.conf".into());
        }
    }

    let undo_sys_env = systemctl_show_env();
    let mut unset_vars: Vec<&str> = Vec::new();
    if had_sebtype_xmod
        && env_var_from_lines(&undo_sys_env, "XMODIFIERS").as_deref() == Some("@im=sebtype")
    {
        unset_vars.push("XMODIFIERS");
    }
    if had_sebtype_portal
        && env_var_from_lines(&undo_sys_env, "IBUS_USE_PORTAL").as_deref() == Some("1")
    {
        unset_vars.push("IBUS_USE_PORTAL");
    }
    if !unset_vars.is_empty() {
        let mut args = vec!["--user", "unset-environment"];
        args.extend(unset_vars);
        let _ = run_quiet("systemctl", &args);
    }

    // Revert WeChat launcher / autostart and Fcitx5 autostart mask
    if path_exists_or_symlink(&p.wechat_desktop) {
        if is_regular_file_not_symlink(&p.wechat_desktop)
            && fs::read_to_string(&p.wechat_desktop)
                .is_ok_and(|t| t.lines().any(|l| l == "X-SebType-Managed=true"))
        {
            println!(
                "change: remove SebType-managed {}",
                p.wechat_desktop.display()
            );
            if remove_file_checked(&p.wechat_desktop).is_err() {
                undos_failed.push("wechat.desktop".into());
            }
        } else if let Some(b) = oldest_backup_file(&p.backups_root, "wechat.desktop") {
            println!(
                "change: put back {} from {}",
                p.wechat_desktop.display(),
                b.display()
            );
            if restore_backup(&b, &p.wechat_desktop).is_err() {
                undos_failed.push("wechat.desktop".into());
            }
        }
    }
    if path_exists_or_symlink(&p.wechat_autostart) {
        if let Some(b) = oldest_backup_file(&p.backups_root, "autostart-wechat.desktop") {
            println!(
                "change: put back {} from {}",
                p.wechat_autostart.display(),
                b.display()
            );
            if restore_backup(&b, &p.wechat_autostart).is_err() {
                undos_failed.push("autostart-wechat.desktop".into());
            }
        }
    }
    if path_exists_or_symlink(&p.fcitx5_autostart) {
        if is_regular_file_not_symlink(&p.fcitx5_autostart)
            && fs::read_to_string(&p.fcitx5_autostart)
                .is_ok_and(|t| t.lines().any(|l| l == "X-SebType-Managed=true"))
        {
            println!(
                "change: remove SebType-managed {}",
                p.fcitx5_autostart.display()
            );
            if remove_file_checked(&p.fcitx5_autostart).is_err() {
                undos_failed.push("autostart-fcitx5.desktop".into());
            }
        } else if let Some(b) = oldest_backup_file(&p.backups_root, "autostart-fcitx5.desktop") {
            println!(
                "change: put back {} from {}",
                p.fcitx5_autostart.display(),
                b.display()
            );
            if restore_backup(&b, &p.fcitx5_autostart).is_err() {
                undos_failed.push("autostart-fcitx5.desktop".into());
            }
        }
    }

    // Restore legacy 0.4.x Fcitx5 groups & hotkeys
    let profile_path = p.config.join("fcitx5/profile");
    let groups_record = p.backups_root.join("groups.tsv");
    if profile_path.is_file()
        && (groups_record.is_file() || oldest_backup_file(&p.backups_root, "profile").is_some())
    {
        if let Err(e) =
            restore_legacy_fcitx5_profile(&profile_path, &p.backups_root, &groups_record)
        {
            eprintln!("error: fcitx5 profile restore: {e}");
            undos_failed.push("fcitx5-profile".into());
        }
    }

    let mozc_dir = if p.home.join(".mozc").is_dir() {
        p.home.join(".mozc")
    } else {
        p.config.join("mozc")
    };
    let legacy_files = [
        p.config.join("fcitx5/config"),
        p.config.join("fcitx5/conf/clipboard.conf"),
        p.config.join("fcitx5/conf/unicode.conf"),
        p.config.join("fcitx5/conf/quickphrase.conf"),
        mozc_dir.join("config1.db"),
    ];
    for f in legacy_files {
        let Some(fname) = f.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(b) = oldest_backup_file(&p.backups_root, fname) else {
            continue;
        };
        println!("change: put back {} from {}", f.display(), b.display());
        if restore_backup(&b, &f).is_err() {
            undos_failed.push(fname.to_string());
        }
    }

    // Clean any legacy 0.4.x Fcitx5 shims left behind
    let tray_shim = p.data.join("fcitx5/addon/notificationitem.conf");
    if fs::read_to_string(&tray_shim).is_ok_and(|t| t.lines().any(|l| l == "Library=sebtype")) {
        println!(
            "change: remove legacy SebType tray shim {}",
            tray_shim.display()
        );
        if remove_file_checked(&tray_shim).is_err() {
            undos_failed.push("notificationitem.conf".into());
        }
    }
    let mut rep = Reporter {
        dry: false,
        changes: 0,
        todo: 0,
    };
    if let Err(e) = clean_legacy_fcitx5_profile(&p, &mut rep) {
        eprintln!("error: clean fcitx5 profile: {e}");
        undos_failed.push("fcitx5-profile".into());
    }

    if !undos_failed.is_empty() {
        eprintln!(
            "error: {} failed (above); the rest is undone. Run {} --undo-all again before removing SebType",
            undos_failed.join(" "),
            opts.self_cmd
        );
        return 1;
    }

    if p.backups_root.is_dir() {
        let to = next_archive_path(&p.backups_root, &stamp);
        println!(
            "change: move {} to {}",
            p.backups_root.display(),
            to.display()
        );
        if let Err(e) = fs::rename(&p.backups_root, &to) {
            eprintln!("error: move {}: {e}", p.backups_root.display());
            return 1;
        }
    }
    println!("SebType's changes are undone: remove it with 'sudo dnf remove sebtype'");
    0
}

fn restore_legacy_fcitx5_profile(
    link: &Path,
    backups_root: &Path,
    groups_record: &Path,
) -> io::Result<()> {
    let real = fs::canonicalize(link).unwrap_or_else(|_| link.to_path_buf());
    let current = fs::read_to_string(&real)?;
    let groups_tsv = fs::read_to_string(groups_record).ok();
    let mut backup_profiles = Vec::new();
    if backups_root.is_dir() {
        let mut folders: Vec<PathBuf> = fs::read_dir(backups_root)?
            .flatten()
            .map(|e| e.path())
            .filter(|d| d.is_dir())
            .collect();
        folders.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        for folder in folders {
            let b = folder.join("profile");
            if b.is_file() {
                if let Ok(text) = fs::read_to_string(&b) {
                    backup_profiles.push(text);
                }
            }
        }
    }
    match restore_fcitx5_profile_text(&current, &backup_profiles, groups_tsv.as_deref()) {
        RestoreProfileOutcome::Unchanged => Ok(()),
        RestoreProfileOutcome::RemoveFile => {
            println!(
                "change: remove {}, whose groups setup made for SebType's input method",
                link.display()
            );
            fs::remove_file(link)
        }
        RestoreProfileOutcome::Write(out) => {
            println!("change: restore legacy Fcitx5 groups in {}", real.display());
            let mode = fs::metadata(&real)
                .map(|m| m.permissions().mode() & 0o7777)
                .unwrap_or(0o644);
            write_atomic_mode(&real, out.as_bytes(), mode)
        }
    }
}

// ============================================================================
// CLI argument parser for `--setup-linux`
// ============================================================================

pub fn run_cli(args: &[String]) -> i32 {
    let Some(sub) = args.first().map(String::as_str) else {
        eprintln!("--setup-linux: expected probe | apply | undo-configurator | undo-all");
        return 2;
    };
    let rest = &args[1..];
    match sub {
        "probe" => 0,
        "apply" => {
            let mut opts = ApplyOptions {
                self_cmd: "sebtype-setup".into(),
                ..ApplyOptions::default()
            };
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--dry-run" => opts.dry_run = true,
                    "--need-restart" => opts.need_restart = true,
                    "--configurator-stale" => opts.configurator_stale = true,
                    "--self" => {
                        i += 1;
                        if let Some(v) = rest.get(i) {
                            opts.self_cmd = v.clone();
                        }
                    }
                    "--source-bin" => {
                        i += 1;
                        if let Some(v) = rest.get(i) {
                            opts.source_bin = Some(PathBuf::from(v));
                        }
                    }
                    "--source-icon" => {
                        i += 1;
                        if let Some(v) = rest.get(i) {
                            opts.source_icon = Some(PathBuf::from(v));
                        }
                    }
                    "--prior-changes" => {
                        i += 1;
                        if let Some(v) = rest.get(i) {
                            opts.prior_changes = v.parse().unwrap_or(0);
                        }
                    }
                    "--prior-warnings" => {
                        i += 1;
                        if let Some(v) = rest.get(i) {
                            opts.prior_warnings = v.parse().unwrap_or(0);
                        }
                    }
                    other => {
                        eprintln!("--setup-linux apply: unknown option {other}");
                        return 2;
                    }
                }
                i += 1;
            }
            run_apply(opts)
        }
        "undo-configurator" => run_undo_configurator(),
        "undo-all" => {
            let mut opts = UndoAllOptions {
                self_cmd: "sebtype-setup".into(),
                ..UndoAllOptions::default()
            };
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--self" => {
                        i += 1;
                        if let Some(v) = rest.get(i) {
                            opts.self_cmd = v.clone();
                        }
                    }
                    "--librime-failed" => opts.librime_failed = true,
                    other => {
                        eprintln!("--setup-linux undo-all: unknown option {other}");
                        return 2;
                    }
                }
                i += 1;
            }
            run_undo_all(opts)
        }
        other => {
            eprintln!("--setup-linux: unknown subcommand {other}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_tmp(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "target/test-tmp/setup-linux-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn save_link_and_restore_backup_preserve_symlinks_and_permissions() {
        let dir = test_tmp("symlinks");
        let target = dir.join("external.desktop");
        let link = dir.join("autostart/wechat.desktop");
        let backup = dir.join("backup/20261222-120000");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        fs::write(&target, "original-target").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        save_link(&link, &backup, Some("autostart-wechat.desktop")).unwrap();
        let backed = backup.join("autostart-wechat.desktop");
        assert!(is_symlink(&backed));
        assert_eq!(fs::read_link(&backed).unwrap(), target);

        // Overwrite link atomically with a regular file -> external target stays untouched
        write_atomic_mode(&link, b"rewritten", 0o600).unwrap();
        assert!(!is_symlink(&link));
        assert_eq!(fs::read_to_string(&link).unwrap(), "rewritten");
        assert_eq!(
            fs::metadata(&link).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "original-target");

        // Restore brings the symlink back cleanly
        restore_backup(&backed, &link).unwrap();
        assert!(is_symlink(&link));
        assert_eq!(fs::read_link(&link).unwrap(), target);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn kwin_restart_restores_input_method_on_sigterm() {
        extern "C" {
            fn raise(sig: i32) -> i32;
        }
        let mut calls = Vec::new();
        let rc = kwin_restart_sebtype_with(
            |val| {
                calls.push(val.to_string());
                true
            },
            || {
                // Simulate SIGTERM arriving while KWin's InputMethod is cleared.
                unsafe {
                    raise(SIGTERM);
                }
                false
            },
            || true,
        );
        assert_eq!(rc, 128 + SIGTERM);
        assert_eq!(calls, vec!["", SEBTYPE_DESKTOP]);
    }

    #[test]
    fn non_utf8_env_file_is_scanned_lossily() {
        let dir = test_tmp("non-utf8-env");
        let env_file = dir.join("bashrc");
        fs::write(
            &env_file,
            b"# \xff\xfe invalid utf8 comment\nexport QT_IM_MODULE=fcitx\nXMODIFIERS=@im=fcitx\n",
        )
        .unwrap();
        let bytes = fs::read(&env_file).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        let (im, xmod) = scan_env_text(&env_file, &text, true);
        assert_eq!(im.len(), 1);
        assert!(im[0].ends_with(":2:export QT_IM_MODULE=fcitx"));
        assert_eq!(xmod.len(), 1);
        assert!(xmod[0].ends_with(":3:XMODIFIERS=@im=fcitx"));
        let _ = fs::remove_dir_all(&dir);
    }
}
