//! Linux: standalone SebType input method daemon (`/usr/bin/sebtype-im`, linux/, #190, #789), which hosts
//! SebType's own zero-GPL Pinyin/Wubi Chinese and Japanese KanaKanjiEngine, set up by pc/linux/setup-ime.sh.
//! A running `sebtype-im` is told over D-Bus (`dev.sebb.SebType.Control1` via zbus); without one, the files
//! are written and read when it starts.

use crate::{conf, mozc, rime, write_file, Candidates};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

pub const SYSTEM: &str = "Linux";

/// SebType's languages, as its settings name them.
const LANGS: [&str; 4] = ["en", "zh", "wb", "ja"];
/// Default enabled languages on a fresh install (Wubi is off by default, #918).
const DEFAULT_LANGS: [&str; 3] = ["en", "zh", "ja"];
const SEBTYPE_DESKTOP: &str = "/usr/share/applications/dev.sebb.SebType.desktop";

fn home() -> PathBuf {
    PathBuf::from(env::var_os("HOME").unwrap_or_default())
}
fn xdg(var: &str, fallback: &str) -> PathBuf {
    env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(fallback))
}
fn config() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config")
}
pub fn data() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share")
}
pub fn rime_dir() -> PathBuf {
    data().join("fcitx5/rime")
}
/// SebType's own Chinese user folder (`zh_learned.tsv`, `wb86_learned.tsv`, `zh_my_words.tsv`, `sync/`).
pub fn zh_dir() -> PathBuf {
    data().join("sebtype/chinese")
}
/// SebType's own Japanese user folder (`ja_learned.tsv`, `ja_my_words.tsv`, `ja_learned/`, `mozc_learned/`).
pub fn ja_dir() -> PathBuf {
    data().join("sebtype/japanese")
}
/// Sync bridge folder used by the sync client so sync stays wire-compatible with
/// Windows and Android without double-counting this PC's own snapshot in `zh_dir()/sync/`.
pub fn sync_bridge_dir() -> PathBuf {
    sebtype_dir().join("sync-bridge")
}
pub fn zh_available() -> bool {
    true
}
pub fn ja_available() -> bool {
    true
}
pub fn mozc_dir() -> PathBuf {
    mozc_profile(&home(), &config())
}
/// Legacy Mozc's profile rule (which `linux/src/daemon/app.cpp` follows for one-time migration):
/// ~/.mozc when an older Mozc made it, else XDG's mozc folder.
fn mozc_profile(home: &Path, config: &Path) -> PathBuf {
    let old = home.join(".mozc");
    if old.is_dir() {
        old
    } else {
        config.join("mozc")
    }
}
/// SebType's own settings, which its input method reads (core/: Settings, [Candidates]).
pub fn conf_path() -> PathBuf {
    config().join("sebtype/sebtype.conf")
}
fn settings() -> PathBuf {
    conf_path()
}

/// One-time migration from legacy 0.4.x `~/.config/fcitx5/conf/classicui.conf` into `sebtype.conf`
/// `[Candidates]`, gated on evidence of a prior 0.4.x SebType installation.
pub fn migrate_classicui() -> io::Result<bool> {
    let changed = crate::migrate::migrate_classicui(
        &config().join("fcitx5/conf/classicui.conf"),
        &config().join("fcitx5/profile"),
        &data().join("fcitx5"),
        &sebtype_dir().join("backup"),
        &conf_path(),
    )?;
    if changed && control::running() {
        let _ = control::reload_config();
    }
    Ok(changed)
}

/// Session D-Bus client for standalone `sebtype-im` (`dev.sebb.SebType.Control1`) and KDE session helpers.
mod control {
    use std::io;
    use zbus::{blocking::Connection, zvariant::DynamicType};

    const BUS: &str = "dev.sebb.SebType";
    const PATH: &str = "/dev/sebb/SebType";
    const IFACE: &str = "dev.sebb.SebType.Control1";

    fn session() -> io::Result<Connection> {
        Connection::session().map_err(io::Error::other)
    }

    fn has_owner(conn: &Connection, name: &str) -> bool {
        conn.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "NameHasOwner",
            &(name,),
        )
        .ok()
        .and_then(|r| r.body().deserialize::<bool>().ok())
        .unwrap_or(false)
    }

    pub fn running() -> bool {
        session().ok().is_some_and(|c| has_owner(&c, BUS))
    }

    pub fn kwin_running() -> bool {
        session()
            .ok()
            .is_some_and(|c| has_owner(&c, "org.kde.KWin"))
    }

    fn call<B: serde::Serialize + DynamicType>(
        method: &str,
        body: &B,
    ) -> io::Result<zbus::Message> {
        let conn = session()?;
        if !has_owner(&conn, BUS) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "sebtype-im is not running",
            ));
        }
        conn.call_method(Some(BUS), PATH, Some(IFACE), method, body)
            .map_err(io::Error::other)
    }

    pub fn reload_config() -> io::Result<()> {
        call("ReloadConfig", &())?;
        Ok(())
    }

    pub fn deploy(when_idle: bool) -> io::Result<()> {
        call("Deploy", &(when_idle,))?;
        Ok(())
    }

    pub fn reload_japanese(when_idle: bool) -> io::Result<()> {
        call("ReloadJapanese", &(when_idle,))?;
        Ok(())
    }

    pub fn save() -> io::Result<()> {
        call("Save", &())?;
        Ok(())
    }

    pub fn forget(lang: &str) -> io::Result<()> {
        let reply = call("Forget", &(lang,))?;
        let err: String = reply.body().deserialize().map_err(io::Error::other)?;
        if err.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other(err))
        }
    }

    #[allow(dead_code)]
    pub fn state() -> io::Result<(String, bool, bool, String)> {
        let reply = call("State", &())?;
        reply.body().deserialize().map_err(io::Error::other)
    }

    #[allow(dead_code)]
    pub fn set_language(lang: &str) -> io::Result<()> {
        call("SetLanguage", &(lang,))?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn quit() -> io::Result<()> {
        call("Quit", &())?;
        Ok(())
    }

    pub fn prompt_logout() -> io::Result<()> {
        let conn = session()?;
        conn.call_method(
            Some("org.kde.LogoutPrompt"),
            "/LogoutPrompt",
            Some("org.kde.LogoutPrompt"),
            "promptLogout",
            &(),
        )
        .map_err(io::Error::other)?;
        Ok(())
    }
}

// --- Languages: SebType's settings, in Super+Space order (the first is home) ---

/// SebType's four languages, those on first in their order, then those off. Without settings,
/// `en`, `zh`, and `ja` are on and `wb` is off. Legacy `[Chinese] Scheme=wubi86` (without `wb`
/// in `Order`) is reflected as `zh -> wb` to match `sebtype-core::Settings::parse()`.
pub(crate) fn langs_from_conf(text: &str) -> Vec<(String, bool)> {
    let order = conf::value(text, "Languages", "Order")
        .map_or_else(|| DEFAULT_LANGS.join(","), str::to_string);
    let mut enabled: Vec<&str> = Vec::new();
    for id in order.split(',').filter(|id| LANGS.contains(id)) {
        if !enabled.contains(&id) {
            enabled.push(id);
        }
    }
    if conf::is_legacy_wubi(text) && !enabled.contains(&"wb") {
        if let Some(pos) = enabled.iter().position(|&id| id == "zh") {
            enabled[pos] = "wb";
        }
    }
    let mut out: Vec<(String, bool)> = enabled
        .into_iter()
        .map(|id| (id.to_string(), true))
        .collect();
    for id in LANGS {
        if !out.iter().any(|(i, _)| i == id) {
            out.push((id.to_string(), false));
        }
    }
    out
}

/// SebType's four languages, those on first in their order, then those off.
pub fn langs() -> io::Result<Vec<(String, bool)>> {
    let text = fs::read_to_string(settings()).unwrap_or_default();
    Ok(langs_from_conf(&text))
}

pub fn set_langs(langs: &[(String, bool)]) -> io::Result<Vec<(String, bool)>> {
    let on: Vec<&str> = langs
        .iter()
        .filter(|(_, on)| *on)
        .map(|(id, _)| id.as_str())
        .collect();
    let order = format!("Order={}\n", on.join(","));
    set_settings(|old| {
        let updated = conf::set_section(old, "Languages", &order);
        conf::strip_legacy_scheme(&updated)
    })?;
    Ok(langs.to_vec())
}

/// One-time migration of legacy `[Chinese] Scheme=...` in `sebtype.conf` on Linux:
/// migrates `zh -> wb` in `[Languages] Order` when `Scheme=wubi86` and strips `Scheme=`.
pub fn migrate_legacy_wubi() -> io::Result<bool> {
    let path = settings();
    let old = fs::read_to_string(&path).unwrap_or_default();
    let new = conf::migrate_legacy_wubi_conf(&old);
    if new == old {
        return Ok(false);
    }
    let changed = write_file(&path, new)?;
    if changed && control::running() {
        let _ = control::reload_config();
    }
    Ok(changed)
}

/// sebtype.conf with `change` made; `sebtype-im` reads it again when it changed.
fn set_settings(change: impl FnOnce(&str) -> String) -> io::Result<bool> {
    let old = fs::read_to_string(settings()).unwrap_or_default();
    let changed = write_file(&settings(), change(&old))?;
    if changed && control::running() {
        let _ = control::reload_config();
    }
    Ok(changed)
}

// --- Chinese settings & My words (sebtype.conf + ~/.local/share/sebtype/chinese) ---

pub fn chinese_settings() -> rime::Chinese {
    conf::chinese(&fs::read_to_string(settings()).unwrap_or_default())
}

/// Saves Chinese settings (including `[Candidates] PageSize=`) into `sebtype.conf`, migrating and
/// stripping any legacy `[Chinese] Scheme=` line first, and reloads `sebtype-im` immediately.
/// Always reloads when `sebtype-im` is running so a retry after a transient failure still applies.
/// Returns `Ok(false)`.
pub fn save_chinese_settings(c: &rime::Chinese) -> io::Result<bool> {
    let path = settings();
    let old = fs::read_to_string(&path).unwrap_or_default();
    let migrated = conf::migrate_legacy_wubi_conf(&old);
    write_file(&path, conf::set_chinese(&migrated, c))?;
    if control::running() {
        control::reload_config()?;
    }
    Ok(false)
}

pub fn zh_words() -> Vec<rime::Word> {
    rime::store_words(&zh_dir())
}

pub fn save_zh_words(words: &[rime::Word]) -> io::Result<bool> {
    rime::save_store_words(&zh_dir(), words)
}

pub fn add_zh_word(word: rime::Word) -> io::Result<Vec<rime::Word>> {
    rime::add_store_word(&zh_dir(), word)
}

pub fn edit_zh_word(
    shown: &[rime::Word],
    i: usize,
    new: rime::Word,
) -> io::Result<Result<Vec<rime::Word>, Vec<rime::Word>>> {
    rime::edit_store_word(&zh_dir(), shown, i, new)
}

pub fn remove_zh_word(shown: &[rime::Word], i: usize) -> io::Result<bool> {
    rime::remove_store_word(&zh_dir(), shown, i)
}

// --- Japanese settings & My words (sebtype.conf + ~/.local/share/sebtype/japanese) ---

pub fn japanese_settings() -> mozc::Japanese {
    conf::japanese(&fs::read_to_string(settings()).unwrap_or_default())
}

/// Saves Japanese settings (`[Japanese] HalfWidthSpace`) into `sebtype.conf` and reloads `sebtype-im`
/// immediately. Returns `Ok(false)` (instant apply, no restart needed).
pub fn save_japanese_settings(j: &mozc::Japanese) -> io::Result<bool> {
    let path = settings();
    write_file(
        &path,
        conf::set_japanese(&fs::read_to_string(&path).unwrap_or_default(), j),
    )?;
    if control::running() {
        control::reload_config()?;
    }
    Ok(false)
}

pub fn ja_words() -> Vec<mozc::Word> {
    mozc::store_words(&ja_dir())
}

pub fn save_ja_words(words: &[mozc::Word]) -> io::Result<bool> {
    mozc::save_store_words(&ja_dir(), words)
}

pub fn add_ja_word(word: mozc::Word) -> io::Result<Vec<mozc::Word>> {
    mozc::add_store_word(&ja_dir(), word)
}

pub fn edit_ja_word(
    shown: &[mozc::Word],
    i: usize,
    new: mozc::Word,
) -> io::Result<Result<Vec<mozc::Word>, Vec<mozc::Word>>> {
    mozc::edit_store_word(&ja_dir(), shown, i, new)
}

pub fn remove_ja_word(shown: &[mozc::Word], i: usize) -> io::Result<bool> {
    mozc::remove_store_word(&ja_dir(), shown, i)
}

// --- Learning: sebtype.conf's [Learning] ---

pub fn learning() -> bool {
    conf::learning(&fs::read_to_string(settings()).unwrap_or_default())
}
/// `sebtype-im` has applied it when this returns. Told again on a retry, as the file may already say so
/// while the daemon doesn't (#374); when not running, it reads `sebtype.conf` on startup.
pub fn set_learning(on: bool) -> io::Result<()> {
    let path = settings();
    write_file(
        &path,
        conf::set_learning(&fs::read_to_string(&path).unwrap_or_default(), on),
    )?;
    if control::running() {
        control::reload_config()?;
    }
    Ok(())
}

// --- The candidate window: sebtype.conf's [Candidates], read by sebtype-im ---

pub fn candidates() -> Candidates {
    conf::candidates(
        &fs::read_to_string(settings()).unwrap_or_default(),
        false,
        true,
    )
}

/// Whether a candidate window style was ever saved: before that, setup offers Picnic (#471).
pub fn candidates_chosen() -> bool {
    conf::has_candidates_picnic(&fs::read_to_string(settings()).unwrap_or_default())
}

/// Writes `[Candidates]` (`Vertical`, `FontSize`, `Picnic`, `PinyinRow`) into `sebtype.conf`, preserving
/// `PageSize` and all other sections, and reloads `sebtype-im` if running.
pub fn set_candidates(c: &Candidates) -> io::Result<bool> {
    set_settings(|old| conf::set_candidates(old, c))
}

// --- Engines ---

/// Reloads Chinese user stores (`zh_my_words.tsv` and synced snapshots) and settings in `sebtype-im`.
pub fn redeploy_rime() -> io::Result<()> {
    if control::running() {
        control::deploy(false)?;
    }
    Ok(())
}

/// `sebtype-im` forgets before it answers (#375): the engine closes its files, deletes what it learned
/// and opens new ones, between two keys. Its answer is what it couldn't delete, and why. Without
/// `sebtype-im` nothing has them open.
fn forget(lang: &str) -> io::Result<()> {
    control::forget(lang)
}

pub fn forget_rime() -> io::Result<usize> {
    crate::sync::words_locked(|| {
        let dir = zh_dir();
        let bridge = rime::bridge_snapshots(&sync_bridge_dir())?;
        if !control::running() {
            rime::record_snapshot_watermarks(&dir, &bridge)?;
            let n = rime::forget_store(&dir)? + bridge.len();
            for p in &bridge {
                rime::remove_if_present(p)?;
            }
            return Ok(n);
        }
        let snaps = rime::store_synced_snapshots(&dir)?;
        let n = rime::store_learned(&dir)?.len() + bridge.len();
        forget("zh")?;
        // Record on-disk snapshot watermarks under words_locked before removing snapshots so a
        // snapshot written since sebtype-im last loaded is never resurrected on the next sync.
        let mut all_snaps = snaps.clone();
        all_snaps.extend(bridge.iter().cloned());
        rime::record_snapshot_watermarks(&dir, &all_snaps)?;
        for p in &snaps {
            rime::remove_if_present(p)?;
        }
        for p in &bridge {
            rime::remove_if_present(p)?;
        }
        Ok(n)
    })?
}

pub fn forget_wubi() -> io::Result<usize> {
    crate::sync::words_locked(|| {
        let dir = zh_dir();
        let bridge = rime::wubi_bridge_snapshots(&sync_bridge_dir())?;
        if !control::running() {
            rime::record_snapshot_watermarks(&dir, &bridge)?;
            let n = rime::forget_wubi_store(&dir)? + bridge.len();
            for p in &bridge {
                rime::remove_if_present(p)?;
            }
            return Ok(n);
        }
        let snaps = rime::wubi_store_synced_snapshots(&dir)?;
        let n = rime::wubi_store_learned(&dir)?.len() + bridge.len();
        forget("wb")?;
        let mut all_snaps = snaps.clone();
        all_snaps.extend(bridge.iter().cloned());
        rime::record_snapshot_watermarks(&dir, &all_snaps)?;
        for p in &snaps {
            rime::remove_if_present(p)?;
        }
        for p in &bridge {
            rime::remove_if_present(p)?;
        }
        Ok(n)
    })?
}

/// Reloads Japanese user words and synced learned files in `sebtype-im` immediately.
pub fn restart_mozc() {
    if control::running() {
        let _ = control::reload_japanese(false);
    }
}
/// Forgets SebType's native Japanese learned words (`ja_learned.{tsv,wal,forgotten}`, `ja_bigrams.tsv`,
/// and synced/bridge peer snapshots) under `sync::words_locked`, recording per-device watermarks before
/// deleting snapshots and propagating any snapshot read error so nothing is resurrected on the next sync.
pub fn forget_mozc() -> io::Result<usize> {
    crate::sync::words_locked(|| {
        let dir = ja_dir();
        let bridge_mozc = sync_bridge_dir().join("mozc");
        if !control::running() {
            // Read & validate bridge snapshots before deleting local history so an error aborts cleanly.
            let bridge = mozc::bridge_learned_snapshots(&bridge_mozc)?;
            let bridge_wms = mozc::read_snapshot_watermarks(&bridge)?;
            let n = mozc::forget_store(&dir)? + bridge.len();
            mozc::write_snapshot_watermarks(&dir, &bridge_wms)?;
            for p in &bridge {
                rime::remove_if_present(p)?;
            }
            rime::remove_if_present(&bridge_mozc.join("mozc_learned.txt"))?;
            return Ok(n);
        }
        mozc::forget_with(&dir, &bridge_mozc, || forget("ja"), restart_mozc)
    })?
}

// --- Sync (#180) ---

/// SebType's own folder: sync's server, username and last outcome.
pub fn sebtype_dir() -> PathBuf {
    data().join("sebtype")
}

/// Chinese and Japanese store reloads for a sync's pull: `sebtype-im` does them once typing is idle,
/// as they drop what is being typed (#373). The Configurator's own changes and forgetting do them at once.
pub fn redeploy_rime_when_idle() -> io::Result<()> {
    if control::running() {
        control::deploy(true)?;
    }
    Ok(())
}
/// `sebtype-im` returns once it has queued the request.
pub fn queue_rime_redeploy() -> io::Result<()> {
    redeploy_rime_when_idle()
}
pub fn restart_mozc_when_idle() -> io::Result<()> {
    if control::running() {
        control::reload_japanese(true)?;
    }
    Ok(())
}

/// Asks a running `sebtype-im` to flush SebType's engines before sync exports learned entries.
/// `rime::read_store_learned` already replays any uncompacted `.wal` entries, so there is no
/// need to block waiting for idle compaction.
pub fn sync_rime(_own: &Path) -> io::Result<()> {
    if control::running() {
        let _ = control::save();
    }
    Ok(())
}

const SYNC_TIMER: &str = "sebtype-sync.timer";
const SYNC_PATH: &str = "sebtype-sync.path";
/// The one sync planned after the network changed: a transient timer (network_changed).
const SYNC_SOON: &str = "sebtype-sync-soon";
const NETWORK_STATE: &str = "network-state";

fn escape_systemd_exec_arg(exe: &Path) -> String {
    let raw = exe.display().to_string();
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out
}

fn sync_units(exe: &Path) -> [(&'static str, String); 4] {
    let exe = escape_systemd_exec_arg(exe);
    [
        (
            "sebtype-sync.service",
            format!(
                "[Unit]\nDescription=SebType sync with your own server\n\n[Service]\nType=oneshot\nExecStart=\"{exe}\" --sync\n"
            ),
        ),
        (
            SYNC_TIMER,
            // As the phone: every half hour, and soon after login.
            "[Unit]\nDescription=SebType sync every half hour\n\n[Timer]\nOnStartupSec=2min\nOnUnitActiveSec=30min\n\n[Install]\nWantedBy=timers.target\n".into(),
        ),
        (
            SYNC_PATH,
            // And when the network comes back (#377): the DNS servers change then, and systemd-resolved or
            // NetworkManager rewrites its resolv.conf, which a user unit can watch without root.
            "[Unit]\nDescription=SebType sync when the network comes back\n\n[Path]\n\
             PathChanged=/run/systemd/resolve/resolv.conf\nPathChanged=/run/NetworkManager/resolv.conf\n\
             PathChanged=/etc/resolv.conf\nUnit=sebtype-sync-network.service\n\n[Install]\nWantedBy=paths.target\n"
                .into(),
        ),
        (
            // Returns at once: systemd doesn't watch the paths while it runs. No start limit: the path's
            // own limit is enough for something this quick, and hitting one would stop the trigger.
            "sebtype-sync-network.service",
            format!(
                "[Unit]\nDescription=SebType sync planned after the network changed\nStartLimitIntervalSec=0\n\n[Service]\nType=oneshot\nExecStart=\"{exe}\" --network-changed\n"
            ),
        ),
    ]
}

/// The network trigger's state, in SebType's folder (#377): how many times the network has changed,
/// and when the last sync started on CLOCK_BOOTTIME with the boot's id. That clock counts suspend, and
/// setting the wall clock doesn't move it.
#[derive(Debug, Default, PartialEq)]
struct NetworkState {
    changes: u64,
    last_sync: Option<BootTime>,
}
type BootTime = (String, Duration);

impl NetworkState {
    fn load(dir: &Path) -> Self {
        let text = fs::read_to_string(dir.join(NETWORK_STATE)).unwrap_or_default();
        let mut s = Self::default();
        for line in text.lines() {
            match line.split(' ').collect::<Vec<_>>()[..] {
                ["changes", n] => s.changes = n.parse().unwrap_or(0),
                ["last-sync", boot, secs] => {
                    s.last_sync = secs
                        .parse()
                        .ok()
                        .and_then(|t| Duration::try_from_secs_f64(t).ok())
                        .map(|d| (boot.to_string(), d));
                }
                _ => {}
            }
        }
        s
    }
    fn save(&self, dir: &Path) -> io::Result<()> {
        let mut text = format!("changes {}\n", self.changes);
        if let Some((boot, t)) = &self.last_sync {
            text += &format!("last-sync {boot} {}\n", t.as_secs_f64());
        }
        fs::create_dir_all(dir)?;
        fs::write(dir.join(NETWORK_STATE), text)
    }
}

/// /proc/uptime is CLOCK_BOOTTIME.
fn boot_time() -> Option<BootTime> {
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let up = fs::read_to_string("/proc/uptime").ok()?;
    let up: f64 = up.split(' ').next()?.parse().ok()?;
    Some((
        boot.trim().to_string(),
        Duration::try_from_secs_f64(up).ok()?,
    ))
}

/// Since the last sync started, if it was on this boot.
fn since(last: &Option<BootTime>, now: &Option<BootTime>) -> Option<Duration> {
    match (last, now) {
        (Some((b, then)), Some((boot, now))) if b == boot => now.checked_sub(*then),
        _ => None,
    }
}

// These run with the schedule locked (sync::schedule_locked), so none plans a sync once sync is off.

/// The network changed (the path unit's --network-changed, #377): counts the change and plans one sync
/// for it, which later changes join while it is planned.
pub fn network_changed(enabled: bool) -> io::Result<()> {
    if !enabled {
        return Ok(());
    }
    let dir = sebtype_dir();
    let mut s = NetworkState::load(&dir);
    s.changes += 1;
    s.save(&dir)?;
    plan_network_sync(&s)
}

/// Notes when a sync starts, and returns the changes it has seen.
pub fn sync_started() -> u64 {
    let dir = sebtype_dir();
    let mut s = NetworkState::load(&dir);
    s.last_sync = boot_time();
    let _ = s.save(&dir);
    s.changes
}

/// A sync that was running when the network changed may have missed it, and the sync planned for the
/// change may have come while it ran: it plans another.
pub fn after_sync(seen: u64, enabled: bool) {
    let s = NetworkState::load(&sebtype_dir());
    if enabled && s.changes > seen {
        let _ = plan_network_sync(&s);
    }
}

fn plan_network_sync(s: &NetworkState) -> io::Result<()> {
    let delay = network_sync_delay(since(&s.last_sync, &boot_time()));
    // Fails while one is planned (its unit exists): that one takes this change too.
    Command::new("systemd-run")
        .args([
            "--user",
            "--quiet",
            "--collect",
            &format!("--unit={SYNC_SOON}"),
            &format!("--on-active={}", delay.as_secs()),
            "--timer-property=AccuracySec=1s",
            "--timer-property=RemainAfterElapse=no",
            "systemctl",
            "--user",
            "start",
            "--no-block",
            "sebtype-sync.service",
        ])
        .output()?;
    Ok(())
}

/// A connection rewrites resolv.conf more than once: the sync waits for it to settle. Syncs start at
/// least 2 minutes apart, so DNS rewritten after each one (a VPN) can't keep them going.
fn network_sync_delay(since_last_sync: Option<Duration>) -> Duration {
    let (settle, apart) = (Duration::from_secs(15), Duration::from_secs(120));
    since_last_sync.map_or(settle, |t| apart.saturating_sub(t).max(settle))
}

/// Syncs every half hour and when the network comes back, with systemd user units, while sync is on.
pub fn schedule(on: bool) -> io::Result<()> {
    let dir = config().join("systemd/user");
    let systemctl = |args: &[&str]| -> io::Result<()> {
        let out = Command::new("systemctl")
            .arg("--user")
            .args(args)
            .output()?;
        if !out.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ));
        }
        Ok(())
    };
    let units = sync_units(&sync_configurator_exe()?);
    if on {
        for (name, text) in &units {
            write_file(&dir.join(name), text)?;
        }
        systemctl(&["daemon-reload"])?;
        return systemctl(&["enable", "--now", SYNC_TIMER, SYNC_PATH]);
    }
    if !dir.join(SYNC_TIMER).exists() {
        return Ok(());
    }
    let _ = systemctl(&["disable", "--now", SYNC_TIMER, SYNC_PATH]);
    // A --network-changed waiting for the schedule lock stops too.
    let _ = systemctl(&[
        "stop",
        &format!("{SYNC_SOON}.timer"),
        "sebtype-sync-network.service",
    ]);
    for (name, _) in &units {
        // A schedule from before #377 has only the service and the timer.
        let _ = fs::remove_file(dir.join(name));
    }
    let _ = fs::remove_file(sebtype_dir().join(NETWORK_STATE));
    systemctl(&["daemon-reload"])
}

// --- Updates (#422) ---

/// The installed version: the newer of this Configurator's and the sebtype package's, so a release
/// installed without a new Configurator (its RPMs, pc/linux/README.md) isn't offered again.
pub fn installed_version() -> String {
    let rpm = Command::new("rpm")
        .args(["-q", "--qf", "%{VERSION}", "sebtype"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let built = crate::update::BUILT.to_string();
    match rpm {
        Some(rpm_ver)
            if crate::update::parse(&rpm_ver)
                .is_some_and(|v| crate::update::parse(&built).is_none_or(|b| v > b)) =>
        {
            rpm_ver
        }
        _ => built,
    }
}

/// Where an install's private download folder goes: the account's runtime folder (0700, in memory),
/// else its cache.
pub fn updates_dir() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map_or_else(|| xdg("XDG_CACHE_HOME", ".cache"), PathBuf::from)
        .join("sebtype-updates")
}

/// The freedesktop notification, as SebType Configurator. A click on it or its button opens the
/// About page, from this process, which waits for it (sebtype-update.service keeps what it starts).
/// `shown` runs once the notification is up.
pub fn notify_update(
    summary: &str,
    body: &str,
    action: &str,
    shown: &mut dyn FnMut(),
) -> io::Result<()> {
    use std::collections::HashMap;
    use std::sync::mpsc;
    use zbus::{
        blocking::{Connection, MessageIterator},
        message::Type as MessageType,
        zvariant::Value,
        MatchRule,
    };

    const NAME: &str = "org.freedesktop.Notifications";
    const PATH: &str = "/org/freedesktop/Notifications";
    let conn = Connection::session().map_err(io::Error::other)?;
    // Subscribe before Notify so signals emitted immediately after Notify are never missed.
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(NAME)
        .map_err(io::Error::other)?
        .build();
    let iter = MessageIterator::for_match_rule(rule, &conn, Some(64)).map_err(io::Error::other)?;
    let (tx, rx) = mpsc::channel::<(u32, bool)>();
    let listener = std::thread::spawn(move || {
        for msg in iter {
            let Ok(msg) = msg else { break };
            let header = msg.header();
            let Some(member) = header.member() else {
                continue;
            };
            let event = match member.as_str() {
                "ActionInvoked" => msg
                    .body()
                    .deserialize::<(u32, String)>()
                    .ok()
                    .map(|(id, _)| (id, true)),
                "NotificationClosed" => msg
                    .body()
                    .deserialize::<(u32, u32)>()
                    .ok()
                    .map(|(id, _)| (id, false)),
                _ => None,
            };
            if let Some(ev) = event {
                if tx.send(ev).is_err() {
                    break;
                }
            }
        }
    });
    struct ListenerGuard {
        conn: Option<Connection>,
        thread: Option<std::thread::JoinHandle<()>>,
    }
    impl Drop for ListenerGuard {
        fn drop(&mut self) {
            if let Some(conn) = self.conn.take() {
                let _ = conn.close();
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
    let guard = ListenerGuard {
        conn: Some(conn.clone()),
        thread: Some(listener),
    };

    let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
    hints.insert("desktop-entry", Value::from("sebtype-configurator"));
    let actions = vec!["default", action, "update", action];
    let reply = conn
        .call_method(
            Some(NAME),
            PATH,
            Some(NAME),
            "Notify",
            // stays until it is clicked or closed
            &(
                "SebType",
                0u32,
                "sebtype-configurator",
                summary,
                body,
                actions,
                hints,
                0i32,
            ),
        )
        .map_err(io::Error::other)?;
    let id: u32 = reply.body().deserialize().map_err(io::Error::other)?;
    shown();

    let end = Instant::now() + Duration::from_secs(12 * 3600);
    let outcome = loop {
        let Some(wait) = end.checked_duration_since(Instant::now()) else {
            break None;
        };
        match rx.recv_timeout(wait) {
            Ok((sig_id, clicked)) if sig_id == id => break Some(clicked),
            Ok(_) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => break None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
        }
    };
    match outcome {
        Some(true) => {
            eprintln!("update: opening the About page");
            Command::new(env::current_exe()?).arg("--update").spawn()?;
        }
        Some(false) => {}
        None => {
            let _ = conn.call_method(Some(NAME), PATH, Some(NAME), "CloseNotification", &(id,));
        }
    }
    drop(rx);
    drop(guard);
    Ok(())
}

/// Zeroes a byte slice in place with volatile writes so secret material is not left in heap memory.
fn zeroize_bytes(bytes: &mut [u8]) {
    for b in bytes {
        // SAFETY: `b` is a valid, aligned mutable reference to a `u8` in `bytes`.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

mod secret_service {
    use super::zeroize_bytes;
    use std::collections::HashMap;
    use std::io;
    use zbus::{
        blocking::{Connection, MessageIterator},
        message::Type as MessageType,
        zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
        MatchRule,
    };

    const DEST: &str = "org.freedesktop.secrets";
    const ROOT: &str = "/org/freedesktop/secrets";
    const IFACE_SERVICE: &str = "org.freedesktop.Secret.Service";
    const IFACE_COLLECTION: &str = "org.freedesktop.Secret.Collection";
    const IFACE_ITEM: &str = "org.freedesktop.Secret.Item";
    const IFACE_SESSION: &str = "org.freedesktop.Secret.Session";
    const IFACE_PROMPT: &str = "org.freedesktop.Secret.Prompt";
    const IFACE_PROPS: &str = "org.freedesktop.DBus.Properties";

    struct Session {
        conn: Connection,
        path: OwnedObjectPath,
    }

    impl Session {
        fn open() -> io::Result<Self> {
            let conn = Connection::session().map_err(io::Error::other)?;
            // Intentional: the per-user D-Bus session bus is a UID-restricted local Unix socket,
            // so the spec-mandated "plain" Secret Service session avoids bundling DH/AES crypto crates.
            let reply = conn
                .call_method(
                    Some(DEST),
                    ROOT,
                    Some(IFACE_SERVICE),
                    "OpenSession",
                    &("plain", Value::from("")),
                )
                .map_err(io::Error::other)?;
            let (_output, path): (OwnedValue, OwnedObjectPath) =
                reply.body().deserialize().map_err(io::Error::other)?;
            Ok(Self { conn, path })
        }

        fn prompt(&self, prompt_path: &OwnedObjectPath) -> io::Result<OwnedValue> {
            let rule = MatchRule::builder()
                .msg_type(MessageType::Signal)
                .path(prompt_path.as_ref())
                .map_err(io::Error::other)?
                .interface(IFACE_PROMPT)
                .map_err(io::Error::other)?
                .member("Completed")
                .map_err(io::Error::other)?
                .build();
            let mut iter = MessageIterator::for_match_rule(rule, &self.conn, Some(8))
                .map_err(io::Error::other)?;
            self.conn
                .call_method(
                    Some(DEST),
                    prompt_path.as_ref(),
                    Some(IFACE_PROMPT),
                    "Prompt",
                    &("",),
                )
                .map_err(io::Error::other)?;
            let msg = iter
                .next()
                .ok_or_else(|| io::Error::other("keyring prompt closed"))?
                .map_err(io::Error::other)?;
            let (dismissed, result): (bool, OwnedValue) =
                msg.body().deserialize().map_err(io::Error::other)?;
            if dismissed {
                return Err(io::Error::other("keyring prompt dismissed"));
            }
            Ok(result)
        }

        fn unlock(&self, objects: &[ObjectPath<'_>]) -> io::Result<()> {
            let reply = self
                .conn
                .call_method(Some(DEST), ROOT, Some(IFACE_SERVICE), "Unlock", &(objects,))
                .map_err(io::Error::other)?;
            let (_unlocked, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) =
                reply.body().deserialize().map_err(io::Error::other)?;
            if prompt.as_str() != "/" {
                self.prompt(&prompt)?;
            }
            Ok(())
        }

        fn is_locked(&self, path: &OwnedObjectPath, iface: &str) -> io::Result<bool> {
            let reply = self
                .conn
                .call_method(
                    Some(DEST),
                    path.as_ref(),
                    Some(IFACE_PROPS),
                    "Get",
                    &(iface, "Locked"),
                )
                .map_err(io::Error::other)?;
            let val: OwnedValue = reply.body().deserialize().map_err(io::Error::other)?;
            bool::try_from(val).map_err(io::Error::other)
        }

        fn default_collection(&self) -> io::Result<Option<OwnedObjectPath>> {
            let reply = self
                .conn
                .call_method(
                    Some(DEST),
                    ROOT,
                    Some(IFACE_SERVICE),
                    "ReadAlias",
                    &("default",),
                )
                .map_err(io::Error::other)?;
            let path: OwnedObjectPath = reply.body().deserialize().map_err(io::Error::other)?;
            Ok((path.as_str() != "/").then_some(path))
        }

        fn ensure_default_collection(&self) -> io::Result<OwnedObjectPath> {
            let path = match self.default_collection()? {
                Some(p) => p,
                None => {
                    let mut props: HashMap<&str, Value<'_>> = HashMap::new();
                    props.insert(
                        "org.freedesktop.Secret.Collection.Label",
                        Value::from("Default"),
                    );
                    let reply = self
                        .conn
                        .call_method(
                            Some(DEST),
                            ROOT,
                            Some(IFACE_SERVICE),
                            "CreateCollection",
                            &(props, "default"),
                        )
                        .map_err(io::Error::other)?;
                    let (created, prompt): (OwnedObjectPath, OwnedObjectPath) =
                        reply.body().deserialize().map_err(io::Error::other)?;
                    if created.as_str() != "/" {
                        created
                    } else if prompt.as_str() != "/" {
                        let v = self.prompt(&prompt)?;
                        OwnedObjectPath::try_from(v).map_err(io::Error::other)?
                    } else {
                        return Err(io::Error::other(
                            "could not create default keyring collection",
                        ));
                    }
                }
            };
            if self.is_locked(&path, IFACE_COLLECTION)? {
                self.unlock(&[path.as_ref()])?;
            }
            Ok(path)
        }

        /// Finds an existing item matching `service` + `user` with `target=default`,
        /// falling back to legacy default-collection entries without `target`.
        fn find_item(&self, service: &str, user: &str) -> io::Result<Option<OwnedObjectPath>> {
            let attrs = HashMap::from([
                ("target", "default"),
                ("service", service),
                ("username", user),
            ]);
            let reply = self
                .conn
                .call_method(
                    Some(DEST),
                    ROOT,
                    Some(IFACE_SERVICE),
                    "SearchItems",
                    &(attrs,),
                )
                .map_err(io::Error::other)?;
            let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
                reply.body().deserialize().map_err(io::Error::other)?;
            if let Some(item) = unlocked.into_iter().next() {
                return Ok(Some(item));
            }
            if let Some(item) = locked.into_iter().next() {
                self.unlock(&[item.as_ref()])?;
                return Ok(Some(item));
            }
            // Fallback for items in the default collection without a `target` attribute.
            if let Some(col) = self.default_collection()? {
                let legacy = HashMap::from([("service", service), ("username", user)]);
                let reply = self
                    .conn
                    .call_method(
                        Some(DEST),
                        col.as_ref(),
                        Some(IFACE_COLLECTION),
                        "SearchItems",
                        &(legacy,),
                    )
                    .map_err(io::Error::other)?;
                let items: Vec<OwnedObjectPath> =
                    reply.body().deserialize().map_err(io::Error::other)?;
                if let Some(item) = items.into_iter().next() {
                    if self.is_locked(&item, IFACE_ITEM)? {
                        self.unlock(&[item.as_ref()])?;
                    }
                    return Ok(Some(item));
                }
            }
            Ok(None)
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            let _ = self.conn.call_method(
                Some(DEST),
                self.path.as_ref(),
                Some(IFACE_SESSION),
                "Close",
                &(),
            );
        }
    }

    pub fn get_password(service: &str, user: &str) -> io::Result<String> {
        let ss = Session::open()?;
        let item = ss
            .find_item(service, user)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no password in keyring"))?;
        let reply = ss
            .conn
            .call_method(
                Some(DEST),
                item.as_ref(),
                Some(IFACE_ITEM),
                "GetSecret",
                &(ss.path.as_ref(),),
            )
            .map_err(io::Error::other)?;
        let (_session, _params, value, _content_type): (OwnedObjectPath, Vec<u8>, Vec<u8>, String) =
            reply.body().deserialize().map_err(io::Error::other)?;
        String::from_utf8(value).map_err(|e| {
            let mut bytes = e.into_bytes();
            zeroize_bytes(&mut bytes);
            io::Error::new(
                io::ErrorKind::InvalidData,
                "keyring secret is not valid UTF-8",
            )
        })
    }

    pub fn set_password(service: &str, user: &str, password: &str) -> io::Result<()> {
        let ss = Session::open()?;
        let secret: (ObjectPath<'_>, &[u8], &[u8], &str) =
            (ss.path.as_ref(), &[], password.as_bytes(), "text/plain");
        if let Some(item) = ss.find_item(service, user)? {
            ss.conn
                .call_method(
                    Some(DEST),
                    item.as_ref(),
                    Some(IFACE_ITEM),
                    "SetSecret",
                    &(secret,),
                )
                .map_err(io::Error::other)?;
            return Ok(());
        }
        let col = ss.ensure_default_collection()?;
        let label = format!("{user}@{service}:default");
        let attrs = HashMap::from([
            ("service", service),
            ("username", user),
            ("target", "default"),
            ("application", "sebtype-configurator"),
        ]);
        let mut props: HashMap<&str, Value<'_>> = HashMap::new();
        props.insert(
            "org.freedesktop.Secret.Item.Label",
            Value::from(label.as_str()),
        );
        props.insert("org.freedesktop.Secret.Item.Attributes", Value::from(attrs));
        let reply = ss
            .conn
            .call_method(
                Some(DEST),
                col.as_ref(),
                Some(IFACE_COLLECTION),
                "CreateItem",
                &(props, secret, true),
            )
            .map_err(io::Error::other)?;
        let (created, prompt): (OwnedObjectPath, OwnedObjectPath) =
            reply.body().deserialize().map_err(io::Error::other)?;
        if created.as_str() == "/" && prompt.as_str() != "/" {
            ss.prompt(&prompt)?;
        }
        Ok(())
    }
}

/// Reads the sync password from the desktop Secret Service (`org.freedesktop.secrets`).
pub fn get_sync_password(service: &str, user: &str) -> io::Result<String> {
    secret_service::get_password(service, user)
}

/// Stores the sync password in the desktop Secret Service (`org.freedesktop.secrets`).
pub fn set_sync_password(service: &str, user: &str, password: &str) -> io::Result<()> {
    secret_service::set_password(service, user, password)
}

/// The admin side of an update, run as root: copies the installer into a new folder only root can
/// write, checks it there against the SHA-256 it was downloaded with, and runs its RPM install step
/// from that copy, so a file changed after the Configurator's check isn't run. Arguments: <sha256>
/// <installer>. Exit 3: the file isn't the release's.
const ROOT_INSTALL: &str = r#"set -eu
[ $# -eq 2 ] || { echo "expected sha256 and installer"; exit 2; }
d=$(mktemp -d)
chmod 700 "$d"
trap 'rm -rf "$d"' EXIT
f=$d/$(basename -- "$2")
cp -- "$2" "$f"
printf '%s  %s\n' "$1" "$f" | sha256sum --check --status - || { echo "$(basename -- "$2") isn't the release's"; exit 3; }
/bin/sh "$f" --install-rpms-only"#;

pub(crate) fn root_install(program: &[&str], files: &[crate::update::Download]) -> Command {
    let mut c = Command::new(program[0]);
    c.args(&program[1..]).args(["-c", ROOT_INSTALL, "sh"]);
    for (path, sha) in files {
        c.arg(sha).arg(path);
    }
    c
}

/// The last line a command printed, for its error.
pub(crate) fn last_line(out: &std::process::Output, or: &str) -> String {
    [&out.stderr, &out.stdout]
        .iter()
        .find_map(|o| {
            let o = String::from_utf8_lossy(o);
            o.lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .map(|l| l.trim().to_string())
        })
        .unwrap_or_else(|| or.to_string())
}

/// Runs the self-extracting installer's root RPM step through pkexec, verifying its SHA-256 inside
/// a root-only temp directory (TOCTOU-safe).
pub(crate) fn run_root_installer(installer: &Path) -> io::Result<()> {
    let sha = crate::update::sha256_file(installer)?;
    let files = vec![(installer.to_path_buf(), sha)];
    let out = root_install(&["pkexec", "/bin/sh"], &files).output()?;
    match out.status.code() {
        Some(0) => Ok(()),
        Some(126 | 127) => Err(io::Error::other(
            "not allowed: the admin prompt was cancelled",
        )),
        _ => Err(io::Error::other(last_line(&out, "installer failed"))),
    }
}

/// True when `sebtype-im` is running on the session bus (`dev.sebb.SebType`).
pub(crate) fn sebtype_active() -> bool {
    control::running()
}

/// True when KWin's `[Wayland] InputMethod` points to `dev.sebb.SebType.desktop` (or KWin is not running).
fn kwin_input_method_ok() -> bool {
    if !control::kwin_running() {
        return true;
    }
    if let Ok(out) = Command::new("kreadconfig6")
        .args([
            "--file",
            "kwinrc",
            "--group",
            "Wayland",
            "--key",
            "InputMethod",
        ])
        .output()
    {
        if out.status.success() {
            return String::from_utf8_lossy(&out.stdout).trim() == SEBTYPE_DESKTOP;
        }
    }
    let text = fs::read_to_string(config().join("kwinrc")).unwrap_or_default();
    conf::value(&text, "Wayland", "InputMethod") == Some(SEBTYPE_DESKTOP)
}

// --- The setup wizard's ready check (#445) ---

/// The files pc/linux/setup-ime.sh looks in for global `*_IM_MODULE` and stale `XMODIFIERS=@im=fcitx`.
fn env_files() -> Vec<PathBuf> {
    let home = home();
    let mut files = vec![
        PathBuf::from("/etc/environment"),
        PathBuf::from("/etc/profile"),
    ];
    for dir in [
        PathBuf::from("/etc/environment.d"),
        PathBuf::from("/usr/lib/environment.d"),
        config().join("environment.d"),
        config().join("plasma-workspace/env"),
        PathBuf::from("/etc/profile.d"),
    ] {
        let mut found: Vec<PathBuf> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "conf" || e == "sh"))
            .collect();
        found.sort();
        files.extend(found);
    }
    for f in [
        ".profile",
        ".bash_profile",
        ".bashrc",
        ".zshenv",
        ".zprofile",
    ] {
        files.push(home.join(f));
    }
    files
}

use crate::setup_common::{im_module_line, stale_fcitx_xmodifiers_line};

/// Scans `files` for global `*_IM_MODULE` lines and stale `XMODIFIERS=@im=fcitx` lines, excluding
/// `skip_xmod` (SebType's own `zz-sebtype-im.conf` and legacy `90-sebtype-im.conf`) from the stale
/// `XMODIFIERS` check to match `setup-ime.sh`.
fn im_modules(files: &[PathBuf], skip_xmod: &[&Path]) -> Vec<crate::setup::Need> {
    let mut out = Vec::new();
    for file in files {
        let Ok(text) = fs::read_to_string(file) else {
            continue;
        };
        let check_xmod = !skip_xmod.contains(&file.as_path());
        for (i, l) in text
            .lines()
            .enumerate()
            .filter(|(_, l)| im_module_line(l) || (check_xmod && stale_fcitx_xmodifiers_line(l)))
        {
            out.push(crate::setup::Need::ImModule {
                file: file.clone(),
                line: i + 1,
                text: l.trim().to_string(),
            });
        }
    }
    out
}

/// The apps Plasma starts get plasmashell's environment, which only a login sets: `XMODIFIERS` and
/// `IBUS_USE_PORTAL=1` for XWayland apps (including GTK3/Electron apps such as QQ), and no global IM
/// module. Without Plasma, this process's own.
fn session_env() -> String {
    procs("plasmashell")
        .first()
        .and_then(|pid| fs::read(format!("/proc/{pid}/environ")).ok())
        .map(|e| String::from_utf8_lossy(&e).replace('\0', "\n"))
        .unwrap_or_else(|| env::vars().map(|(k, v)| format!("{k}={v}\n")).collect())
}

fn session_ready(environ: &str) -> bool {
    environ.lines().any(|l| l == "XMODIFIERS=@im=sebtype")
        && environ.lines().any(|l| l == "IBUS_USE_PORTAL=1")
        && !environ.lines().any(im_module_line)
}

/// True when `zz-sebtype-im.conf` exists with both `XMODIFIERS=@im=sebtype` and `IBUS_USE_PORTAL=1`.
/// Without it (e.g. after a manual `dnf upgrade` that skipped `sebtype-setup`), logging out and back in
/// alone cannot populate the session environment, so `ready_checks` fails `Need::InputMethod` (whose
/// button runs `sebtype-setup`) instead of looping on `Need::LogIn` (#817).
fn im_env_conf_ready(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|text| {
        text.lines().any(|l| l.trim() == "XMODIFIERS=@im=sebtype")
            && text.lines().any(|l| l.trim() == "IBUS_USE_PORTAL=1")
    })
}

fn input_method_and_login_checks(
    daemon_ready: bool,
    im_conf_ready: bool,
    environ: &str,
) -> (bool, bool) {
    let input_method_ok = daemon_ready && im_conf_ready;
    let need_login = im_conf_ready && !session_ready(environ);
    (input_method_ok, need_login)
}

/// This account's processes named `name`.
fn procs(name: &str) -> Vec<u32> {
    use std::os::unix::fs::MetadataExt;
    let uid = |path: &str| fs::metadata(path).map(|m| m.uid()).ok();
    let me = uid("/proc/self");
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .filter(|pid: &u32| {
            fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|c| c.trim_end() == name)
                && uid(&format!("/proc/{pid}")) == me
        })
        .collect()
}

fn parent(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // After the command's closing parenthesis: state, then the parent's pid.
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// `sebtype-im` instances not started by KWin: Wayland apps reach only the one KWin runs
/// (System Settings → Virtual Keyboard).
fn sebtype_outside_kwin() -> Vec<u32> {
    if !control::kwin_running() {
        return Vec::new();
    }
    procs("sebtype-im")
        .into_iter()
        .filter(|&pid| {
            parent(pid)
                .and_then(|p| fs::read_to_string(format!("/proc/{p}/comm")).ok())
                .is_none_or(|c| c.trim_end() != "kwin_wayland")
        })
        .collect()
}

fn rpm_installed(pkg: &str) -> bool {
    Command::new("rpm")
        .args(["-q", "--quiet", pkg])
        .status()
        .is_ok_and(|s| s.success())
}

fn fcitx5_autostart_conflict(
    profile_d: &Path,
    autostart: &Path,
    running_fcitx5: bool,
    pkg_installed: bool,
) -> bool {
    profile_d.exists() || autostart.exists() || running_fcitx5 || pkg_installed
}

/// What the wizard's last page shows: `sebtype-im` running under KWin where every app reaches it, any
/// leftover `fcitx5-autostart` / running `fcitx5` conflict, any global IM module or stale Fcitx
/// `XMODIFIERS`, and a session started with what setup-ime.sh set (#445, #789, #810).
pub(crate) fn ready_checks() -> Vec<(crate::setup::Need, bool)> {
    use crate::setup::Need;
    let sebtype_im_conf = config().join("environment.d/zz-sebtype-im.conf");
    let legacy_im_conf = config().join("environment.d/90-sebtype-im.conf");
    let daemon_ready =
        sebtype_active() && kwin_input_method_ok() && sebtype_outside_kwin().is_empty();
    let im_conf_ready = im_env_conf_ready(&sebtype_im_conf);
    let (input_method_ok, need_login) =
        input_method_and_login_checks(daemon_ready, im_conf_ready, &session_env());
    let mut checks = vec![(Need::InputMethod, input_method_ok)];
    if fcitx5_autostart_conflict(
        Path::new("/etc/profile.d/fcitx5.sh"),
        Path::new("/etc/xdg/autostart/org.fcitx.Fcitx5.desktop"),
        !procs("fcitx5").is_empty(),
        rpm_installed("fcitx5-autostart"),
    ) {
        checks.push((Need::ConflictAutostart, false));
    }
    checks.extend(
        im_modules(&env_files(), &[&sebtype_im_conf, &legacy_im_conf])
            .into_iter()
            .map(|n| (n, false)),
    );
    // Only when setup's environment.d drop-in is in place and the live session hasn't picked it up yet.
    if need_login {
        checks.push((Need::LogIn, false));
    }
    checks
}

/// What a ready check's button does.
pub(crate) fn fix(need: &crate::setup::Need) -> io::Result<()> {
    use crate::setup::Need;
    match need {
        // A `sebtype-im` KWin didn't start goes, so setup's restart under KWin (#442) starts the one apps reach.
        Need::InputMethod => {
            let stray = sebtype_outside_kwin();
            for pid in &stray {
                let _ = Command::new("kill").arg(pid.to_string()).status();
            }
            let t = Instant::now();
            while stray
                .iter()
                .any(|p| Path::new(&format!("/proc/{p}")).exists())
                && t.elapsed() < Duration::from_secs(5)
            {
                std::thread::sleep(Duration::from_millis(100));
            }
            run_user_setup()
        }
        // Plasma's own Log out dialog, where the person confirms.
        Need::LogIn => control::prompt_logout(),
        Need::ImModule { file, line, text } => {
            if fs::OpenOptions::new().append(true).open(file).is_ok() {
                turn_off_line(file, *line, text)
            } else {
                // A system file: the person's editor, which asks for the admin password to save.
                Command::new("xdg-open").arg(file).spawn().map(|_| ())
            }
        }
        Need::ConflictAutostart => {
            if rpm_installed("fcitx5-autostart") {
                let out = Command::new("pkexec")
                    .args(["dnf", "remove", "-y", "fcitx5-autostart"])
                    .output()?;
                match out.status.code() {
                    Some(0) => {}
                    Some(126 | 127) => {
                        return Err(io::Error::other(
                            "cancelled — remove it manually with: sudo dnf remove fcitx5-autostart",
                        ));
                    }
                    _ => {
                        return Err(io::Error::other(format!(
                            "{} — run: sudo dnf remove fcitx5-autostart",
                            last_line(&out, "dnf remove fcitx5-autostart failed")
                        )));
                    }
                }
            }
            for pid in procs("fcitx5") {
                let _ = Command::new("kill").arg(pid.to_string()).status();
            }
            Ok(())
        }
        Need::Languages => Ok(()),
    }
}

/// Comments out the line, marked so it can be found and put back.
fn turn_off_line(file: &Path, line: usize, text: &str) -> io::Result<()> {
    let old = fs::read_to_string(file)?;
    let mut lines: Vec<String> = old.lines().map(str::to_string).collect();
    match lines.get_mut(line - 1) {
        Some(l) if l.trim() == text => *l = format!("# Turned off by SebType Setup (#445): {l}"),
        _ => {
            return Err(io::Error::other(format!(
                "{}:{line} changed",
                file.display()
            )))
        }
    }
    let mut new = lines.join("\n");
    if old.ends_with('\n') {
        new.push('\n');
    }
    // In place, not renamed over: a dotfile may be a link into the person's dotfiles.
    fs::write(file, new)
}

/// Runs `/usr/bin/sebtype-setup </dev/null` for the invoking user.
pub(crate) fn run_user_setup() -> io::Result<()> {
    let out = Command::new("/usr/bin/sebtype-setup")
        .stdin(std::process::Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "sebtype-setup: {}",
            last_line(&out, "failed")
        )));
    }
    Ok(())
}

const SYSTEM_CONFIGURATOR: &str = "/usr/libexec/sebtype/sebtype-configurator";

/// Executable written into the systemd sync units: prefer the RPM-managed binary when present so a
/// plain `dnf upgrade` never leaves scheduled syncs running a stale pre-upgrade per-user copy.
fn sync_configurator_exe() -> io::Result<PathBuf> {
    let sys_bin = Path::new(SYSTEM_CONFIGURATOR);
    if sys_bin.is_file() {
        return Ok(sys_bin.to_path_buf());
    }
    let user_bin = data().join("sebtype/configurator/sebtype-configurator");
    if user_bin.is_file() {
        return Ok(user_bin);
    }
    env::current_exe()
}

/// The installed Configurator binary (not the temporary one extracted during `--setup`), preferring
/// the RPM-managed copy when present so upgrades never launch a stale per-user copy.
pub(crate) fn installed_configurator() -> PathBuf {
    let sys_bin = PathBuf::from(SYSTEM_CONFIGURATOR);
    if sys_bin.is_file() {
        sys_bin
    } else {
        data().join("sebtype/configurator/sebtype-configurator")
    }
}

/// Installs the release's RPMs through the self-extracting installer with the system's admin prompt
/// (polkit), then sebtype-setup's part for this account, without one (pc/linux/README.md). sebtype-setup
/// restarts `sebtype-im` under KWin when its binary changed.
pub fn install_update(
    files: &[crate::update::Download],
    _on_elevating: impl FnMut(),
) -> io::Result<()> {
    if files.len() != 1 {
        return Err(io::Error::other("no installer"));
    }
    let out = root_install(&["pkexec", "/bin/sh"], files).output()?;
    match out.status.code() {
        Some(0) => {}
        Some(126 | 127) => {
            return Err(io::Error::other(
                "not allowed: the admin prompt was cancelled",
            ))
        }
        _ => return Err(io::Error::other(last_line(&out, "installer failed"))),
    }
    let out = Command::new("/usr/bin/sebtype-setup")
        .stdin(std::process::Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "sebtype-setup: {}",
            last_line(&out, "failed")
        )));
    }
    Ok(())
}

/// The install runs in the window, which shows its errors: none left over.
pub fn update_error() -> Option<String> {
    None
}

pub fn open_url(url: &str) {
    let _ = Command::new("xdg-open").arg(url).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The admin side of an update runs a copy of the installer it checked itself: a file changed
    /// after the Configurator's check makes it refuse; the stub installer runs from the copy with
    /// --install-rpms-only.
    #[test]
    fn an_update_installs_only_the_files_it_checked() {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "target/test-tmp/root-install-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let ran = d.join("installer-ran");
        let installer = d.join("SebType-setup-0.2.0-linux-x86_64.sh");
        fs::write(
            &installer,
            format!("#!/bin/sh\necho \"$0|$*\" > '{}'\n", ran.display()),
        )
        .unwrap();
        let files = vec![(
            installer.clone(),
            crate::update::sha256_file(&installer).unwrap(),
        )];
        let out = root_install(&["sh"], &files).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let got = fs::read_to_string(&ran).unwrap();
        let (path, args) = got.trim().split_once('|').unwrap();
        assert_ne!(Path::new(path), installer, "ran original instead of copy");
        assert!(path.ends_with("/SebType-setup-0.2.0-linux-x86_64.sh"));
        assert_eq!(args, "--install-rpms-only");
        fs::remove_file(&ran).unwrap();
        // replaced after the check
        fs::write(&installer, "#!/bin/sh\necho tampered\n").unwrap();
        let out = root_install(&["sh"], &files).output().unwrap();
        assert_eq!(out.status.code(), Some(3), "{out:?}");
        assert!(
            last_line(&out, "").contains("SebType-setup-0.2.0-linux-x86_64.sh isn't the release's")
        );
        assert!(!ran.exists(), "installer ran");
        fs::remove_dir_all(&d).unwrap();
    }

    /// Saving PinyinRow in `sebtype.conf` preserves `[Candidates] PageSize` and `[Chinese]` settings.
    #[test]
    fn set_candidates_preserves_chinese_page_size_and_settings() {
        let conf_text =
            "[Languages]\nOrder=en,zh,wb,ja\n[Chinese]\nTraditional=true\n[Candidates]\nPageSize=8\n";
        let updated = conf::set_key(conf_text, "Candidates", "PinyinRow", Some("0"));
        assert_eq!(conf::value(&updated, "Candidates", "PinyinRow"), Some("0"));
        assert_eq!(conf::value(&updated, "Candidates", "PageSize"), Some("8"));
        assert!(conf::chinese(&updated).traditional);
        assert_eq!(conf::chinese(&updated).page_size, 8);
    }

    #[test]
    fn langs_from_conf_defaults_wubi_off_and_migrates_legacy_scheme() {
        let on = |v: &[(&str, bool)]| {
            v.iter()
                .map(|(i, b)| (i.to_string(), *b))
                .collect::<Vec<_>>()
        };
        // Fresh install: Wubi is off by default.
        assert_eq!(
            langs_from_conf(""),
            on(&[("en", true), ("zh", true), ("ja", true), ("wb", false)])
        );
        // Explicit wb ordering.
        assert_eq!(
            langs_from_conf("[Languages]\nOrder=en,wb,zh,ja\n"),
            on(&[("en", true), ("wb", true), ("zh", true), ("ja", true)])
        );
        // Legacy [Chinese] Scheme=wubi86 reflects zh -> wb when wb is not in Order.
        assert_eq!(
            langs_from_conf("[Languages]\nOrder=en,zh,ja\n[Chinese]\nScheme=wubi86\n"),
            on(&[("en", true), ("wb", true), ("ja", true), ("zh", false)])
        );
        // When wb is already listed alongside zh, both remain on.
        assert_eq!(
            langs_from_conf("[Languages]\nOrder=en,zh,wb,ja\n[Chinese]\nScheme=wubi86\n"),
            on(&[("en", true), ("zh", true), ("wb", true), ("ja", true)])
        );
    }

    /// #445, #817: the ready check finds a global IM module as setup-ime.sh does, and its button turns off
    /// only that line; a session counts as started for SebType with XMODIFIERS=@im=sebtype, IBUS_USE_PORTAL=1,
    /// and no global IM module.
    #[test]
    fn global_im_module_found_and_turned_off() {
        let d = std::env::temp_dir().join(format!("sebtype-im-module-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let f = d.join(".profile");
        let own_conf = d.join("zz-sebtype-im.conf");
        let legacy_conf = d.join("90-sebtype-im.conf");
        fs::write(
            &f,
            "# QT_IM_MODULE=fcitx\n# XMODIFIERS=@im=fcitx\nexport PATH=$PATH:~/bin\n  export QT_IM_MODULE=fcitx\nGTK_IM_MODULE=ibus\nMY_GTK_IM_MODULE_X=1\nXMODIFIERS=@im=sebtype\nXMODIFIERS=@im=fcitx\n  export XMODIFIERS=\"@im=fcitx5\" # old\nXMODIFIERS=@im=fcitx some-app\nXMODIFIERS=@im=fcitx; some-app\nXMODIFIERS=@im=fcitx; export XMODIFIERS\n",
        )
        .unwrap();
        fs::write(&own_conf, "XMODIFIERS=@im=fcitx\n").unwrap();
        fs::write(&legacy_conf, "XMODIFIERS=@im=fcitx\n").unwrap();
        let files = [f.clone(), own_conf.clone(), legacy_conf.clone()];
        let skip = [own_conf.as_path(), legacy_conf.as_path()];
        let found = im_modules(&files, &skip);
        let crate::setup::Need::ImModule { line, text, .. } = &found[0] else {
            panic!()
        };
        assert_eq!(
            (found.len(), *line, text.as_str()),
            (5, 4, "export QT_IM_MODULE=fcitx")
        );
        assert!(matches!(
            &found[2],
            crate::setup::Need::ImModule { line: 8, text, .. } if text == "XMODIFIERS=@im=fcitx"
        ));
        assert!(matches!(
            &found[3],
            crate::setup::Need::ImModule { line: 9, text, .. } if text == "export XMODIFIERS=\"@im=fcitx5\" # old"
        ));
        assert!(matches!(
            &found[4],
            crate::setup::Need::ImModule { line: 12, text, .. } if text == "XMODIFIERS=@im=fcitx; export XMODIFIERS"
        ));
        turn_off_line(&f, *line, text).unwrap();
        assert_eq!(im_modules(&files, &skip).len(), 4);
        assert!(fs::read_to_string(&f).unwrap().contains(
            "\n# Turned off by SebType Setup (#445):   export QT_IM_MODULE=fcitx\nGTK_IM_MODULE=ibus\n"
        ));
        // A line that moved since the check isn't touched.
        assert!(turn_off_line(&f, 1, "GTK_IM_MODULE=ibus").is_err());
        assert!(!stale_fcitx_xmodifiers_line("XMODIFIERS=@im=fcitx-custom"));
        assert!(!stale_fcitx_xmodifiers_line("XMODIFIERS='@im=fcitx\""));
        assert!(!stale_fcitx_xmodifiers_line(
            "XMODIFIERS=\"@im=fcitx custom\""
        ));
        assert!(!stale_fcitx_xmodifiers_line(
            "XMODIFIERS=@im=fcitx some-app"
        ));
        assert!(!stale_fcitx_xmodifiers_line(
            "XMODIFIERS=@im=fcitx; some-app"
        ));
        assert!(!stale_fcitx_xmodifiers_line(
            "export XMODIFIERS=@im=fcitx; export OTHER=1"
        ));
        let _ = fs::remove_dir_all(&d);

        assert!(session_ready(
            "HOME=/home/a\nXMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n"
        ));
        assert!(!session_ready("HOME=/home/a\nXMODIFIERS=@im=sebtype\n"));
        assert!(!session_ready(
            "HOME=/home/a\nXMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=0\n"
        ));
        assert!(!session_ready("HOME=/home/a\nIBUS_USE_PORTAL=1\n"));
        assert!(!session_ready(
            "HOME=/home/a\nXMODIFIERS=@im=fcitx\nIBUS_USE_PORTAL=1\n"
        ));
        assert!(!session_ready("HOME=/home/a\n"));
        assert!(!session_ready(
            "XMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\nGTK_IM_MODULE=ibus\n"
        ));

        // #817: manual RPM upgraders without zz-sebtype-im.conf must get Need::InputMethod (runs
        // sebtype-setup) instead of an unfixable Need::LogIn loop.
        let ed = std::env::temp_dir().join(format!("sebtype-im-env-conf-{}", std::process::id()));
        fs::create_dir_all(&ed).unwrap();
        let zz = ed.join("zz-sebtype-im.conf");
        assert!(!im_env_conf_ready(&zz));
        assert_eq!(
            input_method_and_login_checks(true, im_env_conf_ready(&zz), "XMODIFIERS=@im=sebtype\n"),
            (false, false)
        );
        fs::write(&zz, "XMODIFIERS=@im=sebtype\n").unwrap();
        assert!(!im_env_conf_ready(&zz));
        fs::write(
            &zz,
            "# Managed by SebType\nXMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n",
        )
        .unwrap();
        assert!(im_env_conf_ready(&zz));
        assert_eq!(
            input_method_and_login_checks(true, im_env_conf_ready(&zz), "XMODIFIERS=@im=sebtype\n"),
            (true, true)
        );
        assert_eq!(
            input_method_and_login_checks(
                true,
                im_env_conf_ready(&zz),
                "XMODIFIERS=@im=sebtype\nIBUS_USE_PORTAL=1\n"
            ),
            (true, false)
        );
        let _ = fs::remove_dir_all(&ed);

        let cd =
            std::env::temp_dir().join(format!("sebtype-fcitx-conflict-{}", std::process::id()));
        fs::create_dir_all(&cd).unwrap();
        let prof = cd.join("fcitx5.sh");
        let auto = cd.join("org.fcitx.Fcitx5.desktop");
        assert!(!fcitx5_autostart_conflict(&prof, &auto, false, false));
        assert!(fcitx5_autostart_conflict(&prof, &auto, true, false));
        assert!(fcitx5_autostart_conflict(&prof, &auto, false, true));
        fs::write(&prof, "export XMODIFIERS=@im=fcitx\n").unwrap();
        assert!(fcitx5_autostart_conflict(&prof, &auto, false, false));
        let _ = fs::remove_file(&prof);
        fs::write(&auto, "[Desktop Entry]\n").unwrap();
        assert!(fcitx5_autostart_conflict(&prof, &auto, false, false));
        let _ = fs::remove_dir_all(&cd);
    }

    /// The network coming back plans a sync (#377): the path unit's service only plans it, so it never
    /// blocks the trigger.
    #[test]
    fn sync_runs_when_the_network_comes_back() {
        let units = sync_units(Path::new("/opt/sebtype/sebtype-configurator"));
        let text = |name: &str| &units.iter().find(|(n, _)| *n == name).unwrap().1;
        let path = text(SYNC_PATH);
        assert!(path.contains("\n[Path]\nPathChanged=/run/systemd/resolve/resolv.conf\n"));
        assert!(path.contains("\nPathChanged=/run/NetworkManager/resolv.conf\n"));
        assert!(path.contains("\nUnit=sebtype-sync-network.service\n"));
        assert!(path.ends_with("\n[Install]\nWantedBy=paths.target\n"));
        let network = text("sebtype-sync-network.service");
        assert!(
            network.contains("\nStartLimitIntervalSec=0\n"),
            "a burst would stop the trigger"
        );
        assert!(
            network.contains("ExecStart=\"/opt/sebtype/sebtype-configurator\" --network-changed\n")
        );
        assert!(text("sebtype-sync.service")
            .contains("ExecStart=\"/opt/sebtype/sebtype-configurator\" --sync\n"));

        let special = sync_units(Path::new(r#"/opt/a"b\c%d/sebtype-configurator"#));
        let special_svc = &special
            .iter()
            .find(|(n, _)| *n == "sebtype-sync.service")
            .unwrap()
            .1;
        assert!(
            special_svc.contains(r#"ExecStart="/opt/a\"b\\c%%d/sebtype-configurator" --sync"#),
            "{special_svc}"
        );
    }

    /// A network sync waits for the change to settle, and starts at least 2 minutes after the last.
    #[test]
    fn network_state_counts_on_the_boot_clock() {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "target/test-tmp/network-state-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        assert_eq!(NetworkState::load(&d), NetworkState::default());
        let at = |boot: &str, t: f64| Some((boot.to_string(), Duration::from_secs_f64(t)));
        let s = NetworkState {
            changes: 3,
            last_sync: at("b1", 100.5),
        };
        s.save(&d).unwrap();
        assert_eq!(NetworkState::load(&d), s);
        for bad in ["NaN", "-1.0", "inf"] {
            fs::write(
                d.join(NETWORK_STATE),
                format!("changes 2\nlast-sync b1 {bad}\n"),
            )
            .unwrap();
            assert_eq!(
                NetworkState::load(&d),
                NetworkState {
                    changes: 2,
                    last_sync: None,
                },
                "invalid duration {bad:?} must not panic"
            );
        }
        fs::remove_dir_all(&d).unwrap();
        assert_eq!(
            since(&at("b1", 100.5), &at("b1", 130.5)),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            since(&at("b1", 100.0), &at("b2", 130.0)),
            None,
            "another boot"
        );
        assert_eq!(since(&None, &at("b1", 130.0)), None);
        let now = boot_time().unwrap();
        assert_eq!(boot_time().unwrap().0, now.0);
    }

    #[test]
    fn network_syncs_start_apart() {
        let s = Duration::from_secs;
        assert_eq!(network_sync_delay(None), s(15));
        assert_eq!(network_sync_delay(Some(s(30))), s(90));
        assert_eq!(network_sync_delay(Some(s(110))), s(15));
        assert_eq!(network_sync_delay(Some(s(3600))), s(15));
    }

    #[test]
    fn mozc_profile_prefers_legacy_folder_like_mozc() {
        // In the crate's target/, not /tmp (#211); removed when the test passes.
        let home = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "target/test-tmp/mozc-profile-{}",
            std::process::id()
        ));
        let config = home.join(".config");
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(config.join("mozc")).unwrap();
        assert_eq!(mozc_profile(&home, &config), config.join("mozc"));
        fs::create_dir(home.join(".mozc")).unwrap();
        assert_eq!(mozc_profile(&home, &config), home.join(".mozc"));
        fs::remove_dir_all(&home).unwrap();
    }

    /// The real `sebtype-im` daemon takes what the app writes: run by test.sh in a
    /// private D-Bus session with its own `sebtype-im`, never the desktop's.
    #[test]
    #[ignore]
    fn private_sebtype_takes_languages_and_chinese_settings() {
        use crate::rime::{self, Chinese};
        assert!(control::running(), "no sebtype-im on this bus");
        let on = |v: &[(&str, bool)]| {
            v.iter()
                .map(|(i, b)| (i.to_string(), *b))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            langs().unwrap(),
            on(&[("en", true), ("zh", true), ("ja", true), ("wb", false)])
        );
        set_langs(&on(&[
            ("zh", true),
            ("wb", true),
            ("en", true),
            ("ja", false),
        ]))
        .unwrap();
        assert_eq!(
            langs().unwrap(),
            on(&[("zh", true), ("wb", true), ("en", true), ("ja", false)])
        );

        let c = Chinese {
            traditional: true,
            full_width_punctuation: false,
            emoji: false,
            fuzzy: [vec![true], vec![false; rime::FUZZY.len() - 1]].concat(),
            page_size: 8,
            wubi_pinyin_fallback: false,
            wubi_dynamic_freq: true,
        };
        save_chinese_settings(&c).unwrap();
        assert_eq!(chinese_settings(), c);
        let conf_text = fs::read_to_string(settings()).unwrap();
        assert!(conf_text.contains("Traditional=true"), "{conf_text}");
        assert!(
            conf_text.contains("FullWidthPunctuation=false"),
            "{conf_text}"
        );
        assert!(conf_text.contains("Emoji=false"), "{conf_text}");
        assert!(conf_text.contains("Fuzzy=z_zh"), "{conf_text}");
        assert!(conf_text.contains("PinyinFallback=false"), "{conf_text}");
        assert!(conf_text.contains("DynamicFreq=true"), "{conf_text}");
        assert!(!conf_text.contains("Scheme="), "{conf_text}");
        assert!(conf_text.contains("PageSize=8"), "{conf_text}");

        // Learning off is sebtype.conf's (#374): keeps languages and Chinese settings intact.
        set_learning(false).unwrap();
        assert!(!learning());
        assert!(
            langs().unwrap()[0] == ("zh".into(), true),
            "the languages kept"
        );
        assert_eq!(chinese_settings(), c);
        set_learning(true).unwrap();
        assert!(learning());

        // Picnic with SebType's pig (#94) and 中文's pinyin row off and on again (#447), preserving PageSize.
        assert!(!candidates_chosen());
        let mut picnic = Candidates {
            vertical: false,
            font_size: 14,
            picnic: true,
            pinyin_row: false,
        };
        assert!(set_candidates(&picnic).unwrap());
        assert!(candidates_chosen());
        assert!(!candidates().pinyin_row);
        assert_eq!(
            conf::value(
                &fs::read_to_string(settings()).unwrap(),
                "Candidates",
                "PinyinRow"
            ),
            Some("0")
        );
        assert_eq!(chinese_settings().page_size, 8);
        picnic.pinyin_row = true;
        set_candidates(&picnic).unwrap();
        assert!(candidates().pinyin_row);
        assert!(candidates().picnic);
        assert_eq!(chinese_settings().page_size, 8);

        // Back to default Chinese settings (Scheme=pinyin omitted).
        save_chinese_settings(&Chinese::default()).unwrap();
        assert!(!fs::read_to_string(settings()).unwrap().contains("Scheme="));
    }

    /// The Configurator's forget while `sebtype-im` has Chinese and Japanese open: run by
    /// pc/linux/test-forget.py in test.sh's private `sebtype-im`, which types before and after (#375).
    #[test]
    #[ignore]
    fn private_sebtype_forgets() {
        assert!(control::running(), "no sebtype-im on this bus");
        let (rime, wubi, mozc) = (forget_rime(), forget_wubi(), forget_mozc());
        println!("Rime: {rime:?}, Wubi: {wubi:?}, Mozc: {mozc:?}");
        assert!(rime.is_ok() && wubi.is_ok() && mozc.is_ok());
    }
}
