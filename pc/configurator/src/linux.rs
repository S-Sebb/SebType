//! Linux: Fcitx5 with SebType's input method (linux/, #190), which hosts SebType's own zero-GPL
//! Pinyin/Wubi Chinese and Japanese KanaKanjiEngine, set up by pc/linux/setup-ime.sh. A running
//! Fcitx5 is told over D-Bus (busctl); without one, the files are written and read when it starts.

use crate::{conf, mozc, rime, write_file, Candidates};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

pub const SYSTEM: &str = "Linux";
/// Noto's CJK font in the window's language, so 日本語 gets Japanese kanji shapes.
pub fn ui_font(lang: &str) -> &'static str {
    if lang == "ja" {
        "Noto Sans CJK JP"
    } else {
        "Noto Sans CJK SC"
    }
}
const PICNIC: &str = "sebtype-picnic";
/// SebType's pig (logo.svg) at the start of the Picnic window (#94), inside its top left corner as Windows
/// draws it, so the window is one flat rectangle (#461). Fcitx5 scales theme images with the DPI but not
/// with the font, so the pig and the margins are sized here, in px at 96 dpi.
fn picnic_files(font_size: i32) -> [(&'static str, String); 6] {
    // A line of Noto Sans CJK is 1.448 em, 2 px taller than Microsoft YaHei's on Windows: the pig is
    // Windows' (its row and the 12 px margin, by 10/7), 52 px at 14 pt, at the 12 px margin, and the rows
    // start 6 + 9 px right of it. Its 3 px TextMargin is the content's too. The arrows' images are as
    // tall as the pinyin row (TextMargin 4 + 4), so they sit on its middle.
    let line = (f64::from(font_size) * 4.0 / 3.0 * 1.448).round() as i32;
    let height = (line - 2 + 12) * 10 / 7;
    let width = height * 158 / 160; // the logo image is 158x160
    let row = line + 8;
    let arrow = |svg: &str| {
        svg.replace("@ROW@", &row.to_string())
            .replace("@MIDDLE@", &(f64::from(row) / 2.0).to_string())
    };
    [
        (
            "theme.conf",
            include_str!("../fcitx5-theme/theme.conf")
                .replace("@CONTENT_LEFT@", &(12 + width + 6 + 9 - 3).to_string()),
        ),
        (
            "logo.svg",
            include_str!("../fcitx5-theme/logo.svg")
                .replace("@WIDTH@", &width.to_string())
                .replace("@HEIGHT@", &height.to_string()),
        ),
        (
            "panel.svg",
            include_str!("../fcitx5-theme/panel.svg").into(),
        ),
        (
            "highlight.svg",
            include_str!("../fcitx5-theme/highlight.svg").into(),
        ),
        ("prev.svg", arrow(include_str!("../fcitx5-theme/prev.svg"))),
        ("next.svg", arrow(include_str!("../fcitx5-theme/next.svg"))),
    ]
}

/// SebType's languages, as its settings name them.
const LANGS: [&str; 3] = ["en", "zh", "ja"];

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
/// Sync bridge folder used with `sebtype_sync.py --rime-dir` so sync stays wire-compatible with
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
/// Legacy Mozc's profile rule (which `linux/src/sebtype.cpp` follows for one-time migration):
/// ~/.mozc when an older Mozc made it, else XDG's mozc folder.
fn mozc_profile(home: &Path, config: &Path) -> PathBuf {
    let old = home.join(".mozc");
    if old.is_dir() {
        old
    } else {
        config.join("mozc")
    }
}
/// SebType's own settings, which its input method reads (core/: Settings).
pub fn conf_path() -> PathBuf {
    config().join("sebtype/sebtype.conf")
}
fn settings() -> PathBuf {
    conf_path()
}
fn classicui() -> PathBuf {
    config().join("fcitx5/conf/classicui.conf")
}
fn theme_dir() -> PathBuf {
    data().join("fcitx5/themes").join(PICNIC)
}

fn busctl(args: &[&str]) -> io::Result<String> {
    let out = Command::new("busctl").arg("--user").args(args).output()?;
    if !out.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
/// Calls the running Fcitx5's controller. Never starts one: D-Bus would start it outside KWin, where
/// Wayland apps don't reach it.
fn controller(method: &str, args: &[&str]) -> io::Result<String> {
    let mut a = vec![
        "--json=short",
        "--auto-start=no",
        "call",
        "org.fcitx.Fcitx5",
        "/controller",
        "org.fcitx.Fcitx.Controller1",
        method,
    ];
    a.extend_from_slice(args);
    busctl(&a)
}
fn fcitx_running() -> bool {
    busctl(&["status", "org.fcitx.Fcitx5"]).is_ok()
}
fn reload_addon(addon: &str) {
    if fcitx_running() {
        let _ = controller("ReloadAddonConfig", &["s", addon]);
    }
}

// --- INI files (Fcitx5's addon configs) ---

fn ini_get(text: &str, key: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .map(|v| v.trim().trim_matches('"').to_string())
}
/// Sets a key of a section-less config (classicui.conf), keeping its comments.
fn ini_set(text: &str, key: &str, value: &str) -> String {
    let line = format!("{key}={value}");
    let mut found = false;
    let mut out: Vec<String> = text
        .lines()
        .map(|l| {
            if !found && l.strip_prefix(key).is_some_and(|r| r.starts_with('=')) {
                found = true;
                line.clone()
            } else {
                l.to_string()
            }
        })
        .collect();
    if !found {
        out.push(line);
    }
    out.join("\n") + "\n"
}

// --- Languages: SebType's settings, in Super+Space order (the first is home) ---

/// SebType's three languages, those on first in their order, then those off. Without settings all are on.
pub fn langs() -> io::Result<Vec<(String, bool)>> {
    let text = fs::read_to_string(settings()).unwrap_or_default();
    let order =
        conf::value(&text, "Languages", "Order").map_or_else(|| LANGS.join(","), str::to_string);
    let mut out: Vec<(String, bool)> = Vec::new();
    for id in order.split(',').filter(|id| LANGS.contains(id)) {
        if !out.iter().any(|(i, _)| i == id) {
            out.push((id.to_string(), true));
        }
    }
    for id in LANGS {
        if !out.iter().any(|(i, _)| i == id) {
            out.push((id.to_string(), false));
        }
    }
    Ok(out)
}

pub fn set_langs(langs: &[(String, bool)]) -> io::Result<()> {
    let on: Vec<&str> = langs
        .iter()
        .filter(|(_, on)| *on)
        .map(|(id, _)| id.as_str())
        .collect();
    let order = format!("Order={}\n", on.join(","));
    set_settings(|old| conf::set_section(old, "Languages", &order)).map(|_| ())
}

/// sebtype.conf with `change` made; the input method reads it again when it changed.
fn set_settings(change: impl FnOnce(&str) -> String) -> io::Result<bool> {
    let old = fs::read_to_string(settings()).unwrap_or_default();
    let changed = write_file(&settings(), &change(&old))?;
    if changed {
        reload_addon("sebtype");
    }
    Ok(changed)
}

// --- Chinese settings & My words (sebtype.conf + ~/.local/share/sebtype/chinese) ---

pub fn chinese_settings() -> rime::Chinese {
    conf::chinese(&fs::read_to_string(settings()).unwrap_or_default())
}

/// Saves Chinese settings (including `[Chinese] Scheme=` and `[Candidates] PageSize=`) into
/// `sebtype.conf` and reloads SebType's Fcitx5 addon immediately. Always reloads when Fcitx5 is
/// running so a retry after a transient failure still applies. Returns `Ok(false)`.
pub fn save_chinese_settings(c: &rime::Chinese) -> io::Result<bool> {
    let path = settings();
    write_file(
        &path,
        &conf::set_chinese(&fs::read_to_string(&path).unwrap_or_default(), c),
    )?;
    if fcitx_running() {
        controller("ReloadAddonConfig", &["s", "sebtype"])?;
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

/// Saves Japanese settings (`[Japanese] HalfWidthSpace`) into `sebtype.conf` and reloads SebType's
/// Fcitx5 addon immediately. Returns `Ok(false)` (instant apply, no restart needed).
pub fn save_japanese_settings(j: &mozc::Japanese) -> io::Result<bool> {
    let path = settings();
    write_file(
        &path,
        &conf::set_japanese(&fs::read_to_string(&path).unwrap_or_default(), j),
    )?;
    if fcitx_running() {
        controller("ReloadAddonConfig", &["s", "sebtype"])?;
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
/// Fcitx5 has applied it when this returns. Told again on a retry, as the file may already say so while the
/// add-on doesn't (#374); Fcitx5 not running reads it when it starts.
pub fn set_learning(on: bool) -> io::Result<()> {
    let path = settings();
    write_file(
        &path,
        &conf::set_learning(&fs::read_to_string(&path).unwrap_or_default(), on),
    )?;
    if fcitx_running() {
        controller("ReloadAddonConfig", &["s", "sebtype"])?;
    }
    Ok(())
}

// --- The candidate window: Fcitx5's classic UI draws it for Chinese and Japanese alike ---

pub fn candidates() -> Candidates {
    let ui = fs::read_to_string(classicui()).unwrap_or_default();
    let font = ini_get(&ui, "Font").unwrap_or_else(|| "Sans 10".into());
    Candidates {
        vertical: ini_get(&ui, "Vertical Candidate List").as_deref() == Some("True"),
        font_size: font
            .rsplit(' ')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(10),
        picnic: ini_get(&ui, "Theme").as_deref() == Some(PICNIC),
        pinyin_row: conf::value(
            &fs::read_to_string(settings()).unwrap_or_default(),
            "Candidates",
            "PinyinRow",
        ) != Some("0"),
    }
}

/// Whether a candidate window style was ever chosen: Picnic now, or once (it remembered the look it
/// replaced). Before that, setup offers Picnic (#471).
pub fn candidates_chosen() -> bool {
    candidates().picnic || theme_dir().join("previous").exists()
}

/// The pinyin row is sebtype.conf's (the input method's); the rest classicui's.
pub fn set_candidates(c: &Candidates) -> io::Result<bool> {
    set_settings(|old| {
        conf::set_key(
            old,
            "Candidates",
            "PinyinRow",
            if c.pinyin_row { None } else { Some("0") },
        )
    })?;
    let path = classicui();
    let mut ui = fs::read_to_string(&path).unwrap_or_default();
    let tf = |b: bool| if b { "True" } else { "False" };
    ui = ini_set(&ui, "Vertical Candidate List", tf(c.vertical));
    let font = ini_get(&ui, "Font").unwrap_or_else(|| "Sans 10".into());
    let family = font
        .rsplit_once(' ')
        .filter(|(_, n)| n.parse::<f32>().is_ok())
        .map_or(font.as_str(), |(f, _)| f);
    ui = ini_set(&ui, "Font", &format!("\"{family} {}\"", c.font_size));

    let saved = theme_dir().join("previous");
    let current = (ini_get(&ui, "Theme"), ini_get(&ui, "DarkTheme"));
    let mut theme_changed = false;
    if c.picnic {
        theme_changed = write_picnic(c.font_size)?;
        if current.0.as_deref() != Some(PICNIC) {
            // Remember the system look, for 系统样式 and for setup-ime.sh --undo-configurator.
            let (t, d) = (
                current.0.unwrap_or("default".into()),
                current.1.unwrap_or("default".into()),
            );
            fs::write(&saved, format!("Theme={t}\nDarkTheme={d}\n"))?;
        }
        ui = ini_set(&ui, "Theme", PICNIC);
        ui = ini_set(&ui, "DarkTheme", PICNIC);
    } else if current.0.as_deref() == Some(PICNIC) {
        let prev = fs::read_to_string(&saved).unwrap_or_default();
        ui = ini_set(
            &ui,
            "Theme",
            &ini_get(&prev, "Theme").unwrap_or("default".into()),
        );
        ui = ini_set(
            &ui,
            "DarkTheme",
            &ini_get(&prev, "DarkTheme").unwrap_or("default".into()),
        );
    }
    let changed = write_file(&path, &ui)? | theme_changed;
    if changed {
        reload_addon("classicui");
    }
    Ok(changed)
}

/// Picnic's files for the font size; whether any changed.
fn write_picnic(font_size: i32) -> io::Result<bool> {
    fs::create_dir_all(theme_dir())?;
    // SebType's input method swaps theme.conf for the switch popup's pill under the same lock
    // (linux/src/sebtype.cpp, setPill), so neither writes over the other's (#628).
    let lock = fs::File::create(theme_dir().join("theme.lock"))?;
    lock.lock()?;
    let mut changed = false;
    for (name, text) in picnic_files(font_size) {
        changed |= write_file(&theme_dir().join(name), &text)?;
    }
    Ok(changed)
}

/// Setup's step on an upgrade (--migrate): a window already in Picnic takes this version's files, which
/// the Configurator otherwise writes only when its style or size is applied, so 0.2.0's corners came
/// back only on Apply (#695).
pub fn refresh_picnic() -> io::Result<()> {
    let c = candidates();
    if c.picnic && write_picnic(c.font_size)? {
        reload_addon("classicui");
    }
    Ok(())
}

// --- Engines ---

/// Rime's deploy, by SebType's input method: Rime rereads its files and rebuilds what changed.
pub fn redeploy_rime() -> io::Result<()> {
    if fcitx_running() {
        controller(
            "SetConfig",
            &["sv", "fcitx://config/addon/sebtype/deploy", "s", ""],
        )?;
    }
    Ok(())
}

/// SebType's input method forgets before it answers (#375): the engine closes its files, deletes what it
/// learned and opens new ones, between two keys. Its answer is what it couldn't delete, and why. Without
/// Fcitx5 nothing has them open.
fn forget(lang: &str) -> io::Result<()> {
    let out = busctl(&[
        "--json=short",
        "call",
        "org.fcitx.Fcitx5",
        "/sebtype",
        "org.sebtype.Core1",
        "Forget",
        "s",
        lang,
    ])?;
    let answer: serde_json::Value = serde_json::from_str(&out).map_err(io::Error::other)?;
    match answer["data"][0].as_str() {
        Some("") => Ok(()),
        Some(left) => Err(io::Error::other(left.to_string())),
        None => Err(io::Error::other(format!("Forget answered {out}"))),
    }
}

pub fn forget_rime() -> io::Result<usize> {
    crate::sync::words_locked(|| {
        let dir = zh_dir();
        let bridge = rime::bridge_snapshots(&sync_bridge_dir())?;
        if !fcitx_running() {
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
        // snapshot written since Fcitx5 last loaded is never resurrected on the next sync.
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

/// Reloads Japanese user words and synced learned files in SebType's Fcitx5 add-on immediately.
pub fn restart_mozc() {
    if fcitx_running() {
        let _ = controller(
            "SetConfig",
            &["sv", "fcitx://config/addon/sebtype/japanese", "s", ""],
        );
    }
}
/// Forgets SebType's native Japanese learned words (`ja_learned.{tsv,wal,forgotten}`, `ja_bigrams.tsv`,
/// and synced/bridge peer snapshots) under `sync::words_locked`, recording per-device watermarks before
/// deleting snapshots and propagating any snapshot read error so nothing is resurrected on the next sync.
pub fn forget_mozc() -> io::Result<usize> {
    crate::sync::words_locked(|| {
        let dir = ja_dir();
        let bridge_mozc = sync_bridge_dir().join("mozc");
        if !fcitx_running() {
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

/// SebType's own folder: sync's server, username and last outcome, and its client.
pub fn sebtype_dir() -> PathBuf {
    data().join("sebtype")
}

pub fn python() -> Command {
    Command::new("python3")
}

/// Rime's deploy and Mozc's restart for a sync's pull: the input method does them once typing is idle,
/// as they drop what is being typed (#373). The Configurator's own changes and forgetting do them at once.
pub fn redeploy_rime_when_idle() -> io::Result<()> {
    if fcitx_running() {
        controller(
            "SetConfig",
            &[
                "sv",
                "fcitx://config/addon/sebtype/deploy-when-idle",
                "s",
                "",
            ],
        )?;
    }
    Ok(())
}
/// Fcitx5 returns once it has the request.
pub fn queue_rime_redeploy() -> io::Result<()> {
    redeploy_rime_when_idle()
}
pub fn restart_mozc_when_idle() -> io::Result<()> {
    if fcitx_running() {
        controller(
            "SetConfig",
            &["sv", "fcitx://config/addon/sebtype/japanese-when-idle", "s", ""],
        )?;
    }
    Ok(())
}

/// Asks a running Fcitx5 to flush SebType's engines before sync exports learned entries.
/// `rime::read_store_learned` already replays any uncompacted `.wal` entries, so there is no
/// need to block waiting for idle compaction.
pub fn sync_rime(_own: &Path) -> io::Result<()> {
    if fcitx_running() {
        let _ = controller("Save", &[]);
    }
    Ok(())
}

const SYNC_TIMER: &str = "sebtype-sync.timer";
const SYNC_PATH: &str = "sebtype-sync.path";
/// The one sync planned after the network changed: a transient timer (network_changed).
const SYNC_SOON: &str = "sebtype-sync-soon";
const NETWORK_STATE: &str = "network-state";

fn sync_units(exe: &Path) -> [(&'static str, String); 4] {
    let exe = exe.display();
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
                        .map(|t| (boot.to_string(), Duration::from_secs_f64(t)))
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
    Some((boot.trim().to_string(), Duration::from_secs_f64(up)))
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
    match rpm.as_deref().and_then(crate::update::parse) {
        Some(v) if crate::update::parse(&built).is_none_or(|b| v > b) => rpm.unwrap(),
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
    std::thread::spawn(move || {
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
            let mut iter =
                MessageIterator::for_match_rule(rule, &self.conn, Some(8)).map_err(io::Error::other)?;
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
                .call_method(
                    Some(DEST),
                    ROOT,
                    Some(IFACE_SERVICE),
                    "Unlock",
                    &(objects,),
                )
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
                    props.insert("org.freedesktop.Secret.Collection.Label", Value::from("Default"));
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
                        return Err(io::Error::other("could not create default keyring collection"));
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
        let (_session, _params, value, _content_type): (
            OwnedObjectPath,
            Vec<u8>,
            Vec<u8>,
            String,
        ) = reply.body().deserialize().map_err(io::Error::other)?;
        String::from_utf8(value).map_err(|e| {
            let mut bytes = e.into_bytes();
            zeroize_bytes(&mut bytes);
            io::Error::new(io::ErrorKind::InvalidData, "keyring secret is not valid UTF-8")
        })
    }

    pub fn set_password(service: &str, user: &str, password: &str) -> io::Result<()> {
        let ss = Session::open()?;
        let secret: (ObjectPath<'_>, &[u8], &[u8], &str) = (
            ss.path.as_ref(),
            &[],
            password.as_bytes(),
            "text/plain",
        );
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
        props.insert("org.freedesktop.Secret.Item.Label", Value::from(label.as_str()));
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

/// Parses a string reply, e.g. `busctl --json=short call ... CurrentInputMethodGroup`
/// (`{"type":"s","data":["Default"]}`).
fn parse_string(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v.get("data")?.get(0)?.as_str().map(str::to_string)
}

/// True when Fcitx5 is running on the session bus and every app types with `sebtype` (#442): its current
/// group starts on it, and Fcitx5's state, which all apps share (setup-ime.sh, step 8), isn't switched to the
/// group's other input methods. Not CurrentInputMethod: it answers for the last text field focused,
/// keyboard-us for a password field such as the install's admin prompt, until another takes focus (#693).
pub(crate) fn sebtype_active() -> bool {
    let Some(ims) = controller("CurrentInputMethodGroup", &[])
        .ok()
        .and_then(|out| parse_string(&out))
        .and_then(|g| controller("InputMethodGroupInfo", &["s", &g]).ok())
        .and_then(|out| parse_group(&out))
        .map(|(_, ims)| ims)
    else {
        return false;
    };
    // State 2: switched to another input method of the group, which every app then types with.
    let other = || controller("State", &[]).is_ok_and(|out| out.contains(r#""data":[2]"#));
    ims.first().is_some_and(|(im, _)| im == "sebtype") && (ims.len() == 1 || !other())
}

/// Parses `... InputMethodGroupInfo s <group>`
/// (`{"type":"sa(ss)","data":["us",[["sebtype",""],["rime",""]]]}`): its layout and input methods.
fn parse_group(json: &str) -> Option<(String, Vec<(String, String)>)> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let layout = v["data"][0].as_str()?.to_string();
    let ims = v["data"][1]
        .as_array()?
        .iter()
        .map(|im| Some((im[0].as_str()?.to_string(), im[1].as_str()?.to_string())))
        .collect::<Option<_>>()?;
    Some((layout, ims))
}

// --- The setup wizard's ready check (#445) ---

/// The files pc/linux/setup-ime.sh looks in for a global `*_IM_MODULE`.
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

/// `GTK_IM_MODULE=…` or `export QT_IM_MODULE=…`: a global IM module, which overrides Wayland text-input.
fn im_module_line(line: &str) -> bool {
    let l = line.trim_start();
    let l = l
        .strip_prefix("export")
        .filter(|r| r.starts_with(char::is_whitespace))
        .map_or(l, str::trim_start);
    l.split_once('=').is_some_and(|(name, _)| {
        name.strip_suffix("_IM_MODULE").is_some_and(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        })
    })
}

fn im_modules(files: &[PathBuf]) -> Vec<crate::setup::Need> {
    let mut out = Vec::new();
    for file in files {
        let Ok(text) = fs::read_to_string(file) else {
            continue;
        };
        for (i, l) in text.lines().enumerate().filter(|(_, l)| im_module_line(l)) {
            out.push(crate::setup::Need::ImModule {
                file: file.clone(),
                line: i + 1,
                text: l.trim().to_string(),
            });
        }
    }
    out
}

/// The apps Plasma starts get plasmashell's environment, which only a login sets: XMODIFIERS for XWayland
/// apps, and no global IM module. Without Plasma, this process's own.
fn session_env() -> String {
    procs("plasmashell")
        .first()
        .and_then(|pid| fs::read(format!("/proc/{pid}/environ")).ok())
        .map(|e| String::from_utf8_lossy(&e).replace('\0', "\n"))
        .unwrap_or_else(|| env::vars().map(|(k, v)| format!("{k}={v}\n")).collect())
}

fn session_ready(environ: &str) -> bool {
    environ.lines().any(|l| l == "XMODIFIERS=@im=fcitx") && !environ.lines().any(im_module_line)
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

/// Fcitx5s not started by KWin: Wayland apps reach only the one KWin runs (System Settings → Virtual Keyboard).
fn fcitx_outside_kwin() -> Vec<u32> {
    if busctl(&["status", "org.kde.KWin"]).is_err() {
        return Vec::new();
    }
    procs("fcitx5")
        .into_iter()
        .filter(|&pid| {
            parent(pid)
                .and_then(|p| fs::read_to_string(format!("/proc/{p}/comm")).ok())
                .is_none_or(|c| c.trim_end() != "kwin_wayland")
        })
        .collect()
}

/// What the wizard's last page shows: SebType's input method running where every app reaches it, any
/// global IM module, and a session started with what setup-ime.sh set (#445).
pub(crate) fn ready_checks() -> Vec<(crate::setup::Need, bool)> {
    use crate::setup::Need;
    let mut checks = vec![(
        Need::InputMethod,
        sebtype_active() && fcitx_outside_kwin().is_empty(),
    )];
    checks.extend(im_modules(&env_files()).into_iter().map(|n| (n, false)));
    // Only when it's needed: most sessions have what setup set from the start.
    if !session_ready(&session_env()) {
        checks.push((Need::LogIn, false));
    }
    checks
}

/// What a ready check's button does.
pub(crate) fn fix(need: &crate::setup::Need) -> io::Result<()> {
    use crate::setup::Need;
    match need {
        // An Fcitx5 KWin didn't start goes, so setup's restart under KWin (#442) starts the one apps reach.
        Need::InputMethod => {
            let stray = fcitx_outside_kwin();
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
        Need::LogIn => busctl(&[
            "call",
            "org.kde.LogoutPrompt",
            "/LogoutPrompt",
            "org.kde.LogoutPrompt",
            "promptLogout",
        ])
        .map(|_| ()),
        Need::ImModule { file, line, text } => {
            if fs::OpenOptions::new().append(true).open(file).is_ok() {
                turn_off_line(file, *line, text)
            } else {
                // A system file: the person's editor, which asks for the admin password to save.
                Command::new("xdg-open").arg(file).spawn().map(|_| ())
            }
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
/// (polkit), then sebtype-setup's part for this account, without one (pc/linux/README.md). The input
/// method runs the new version once Fcitx5 restarts, at the next login: never restarted here.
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

    /// Saving PinyinRow in `sebtype.conf` preserves `[Candidates] PageSize` and `[Chinese] Scheme`.
    #[test]
    fn set_candidates_preserves_chinese_page_size_and_scheme() {
        let conf_text = "[Languages]\nOrder=en,zh,ja\n[Chinese]\nScheme=wubi86\n[Candidates]\nPageSize=8\n";
        let updated = conf::set_key(conf_text, "Candidates", "PinyinRow", Some("0"));
        assert_eq!(conf::value(&updated, "Candidates", "PinyinRow"), Some("0"));
        assert_eq!(conf::value(&updated, "Candidates", "PageSize"), Some("8"));
        assert_eq!(conf::chinese(&updated).scheme, rime::Scheme::Wubi86);
        assert_eq!(conf::chinese(&updated).page_size, 8);
    }

    /// #445: the ready check finds a global IM module as setup-ime.sh does, and its button turns off only
    /// that line; a session counts as started for SebType with XMODIFIERS and no IM module.
    #[test]
    fn global_im_module_found_and_turned_off() {
        let d = std::env::temp_dir().join(format!("sebtype-im-module-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let f = d.join(".profile");
        fs::write(
            &f,
            "# QT_IM_MODULE=fcitx\nexport PATH=$PATH:~/bin\n  export QT_IM_MODULE=fcitx\nGTK_IM_MODULE=ibus\nMY_GTK_IM_MODULE_X=1\n",
        )
        .unwrap();
        let found = im_modules(std::slice::from_ref(&f));
        let crate::setup::Need::ImModule { line, text, .. } = &found[0] else {
            panic!()
        };
        assert_eq!(
            (found.len(), *line, text.as_str()),
            (2, 3, "export QT_IM_MODULE=fcitx")
        );
        turn_off_line(&f, *line, text).unwrap();
        assert_eq!(im_modules(std::slice::from_ref(&f)).len(), 1);
        assert!(fs::read_to_string(&f).unwrap().contains(
            "\n# Turned off by SebType Setup (#445):   export QT_IM_MODULE=fcitx\nGTK_IM_MODULE=ibus\n"
        ));
        // A line that moved since the check isn't touched.
        assert!(turn_off_line(&f, 1, "GTK_IM_MODULE=ibus").is_err());
        let _ = fs::remove_dir_all(&d);

        assert!(session_ready("HOME=/home/a\nXMODIFIERS=@im=fcitx\n"));
        assert!(!session_ready("HOME=/home/a\n"));
        assert!(!session_ready(
            "XMODIFIERS=@im=fcitx\nGTK_IM_MODULE=fcitx\n"
        ));
    }

    #[test]
    fn parses_a_string_from_busctl_json() {
        assert_eq!(
            parse_string(r#"{"type":"s","data":["Default"]}"#).as_deref(),
            Some("Default")
        );
        assert_eq!(parse_string(r#"{"type":"s","data":[]}"#), None);
        assert_eq!(parse_string("not json"), None);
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
    fn picnic_logo_follows_the_font_size() {
        for (size, w, h, margin) in [(9, 37, 38, 61), (14, 51, 52, 75), (24, 79, 80, 103)] {
            let files = picnic_files(size);
            let text = |name: &str| &files.iter().find(|(n, _)| *n == name).unwrap().1;
            assert!(text("logo.svg").starts_with(&format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{w}\" height=\"{h}\" "
            )), "logo at {size} pt");
            assert!(
                text("theme.conf")
                    .contains(&format!("[InputPanel/ContentMargin]\nLeft={margin}\n")),
                "margin at {size} pt"
            );
            assert!(
                files.iter().all(|(_, t)| !t.contains('@')),
                "a placeholder left at {size} pt"
            );
        }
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

    #[test]
    fn ini_set_replaces_or_appends_and_keeps_comments() {
        let t = "# Theme\nTheme=plasma\n# Font\nFont=\"Noto Sans 10\"\n";
        assert_eq!(
            ini_set(t, "Theme", PICNIC),
            "# Theme\nTheme=sebtype-picnic\n# Font\nFont=\"Noto Sans 10\"\n"
        );
        assert_eq!(ini_get(t, "Font").as_deref(), Some("Noto Sans 10"));
        assert!(ini_set(t, "DarkTheme", "x").ends_with("DarkTheme=x\n"));
    }

    /// Picnic's files are written under theme.lock, which SebType's input method takes with flock(2) while it
    /// swaps theme.conf for the switch popup's pill (#628); flock(1) stands in for it. A write waits while the
    /// lock is held and then goes through whole, and a lock file its killed holder left doesn't hold one up.
    /// Run alone (test.sh's theme-lock): it points XDG_DATA_HOME and XDG_CONFIG_HOME at a folder of its own.
    #[test]
    #[ignore]
    fn picnic_write_waits_for_the_input_methods_lock() {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "target/test-tmp/theme-lock-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        env::set_var("XDG_DATA_HOME", d.join("data"));
        env::set_var("XDG_CONFIG_HOME", d.join("config"));
        fs::create_dir_all(theme_dir()).unwrap();
        let (lock, held) = (theme_dir().join("theme.lock"), d.join("held"));
        // -o: the lock is flock's own, as the input method's is its process's, so a kill frees it.
        let hold = |secs: &str| {
            let _ = fs::remove_file(&held);
            let holder = Command::new("flock")
                .arg("-o")
                .arg(&lock)
                .args(["sh", "-c"])
                .arg(format!("touch '{}'; sleep {secs}", held.display()))
                .spawn()
                .unwrap();
            let start = Instant::now();
            while !held.exists() {
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "flock never held it"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            holder
        };
        let theme = |size| {
            picnic_files(size)
                .into_iter()
                .find(|(n, _)| *n == "theme.conf")
                .unwrap()
                .1
        };
        let mut picnic = Candidates {
            vertical: false,
            font_size: 12,
            picnic: true,
            pinyin_row: true,
        };

        let mut holder = hold("2");
        let start = Instant::now();
        assert!(set_candidates(&picnic).unwrap());
        let waited = start.elapsed();
        holder.wait().unwrap();
        assert!(
            waited >= Duration::from_millis(1500),
            "wrote under the held lock after {waited:?}"
        );
        assert_eq!(
            fs::read_to_string(theme_dir().join("theme.conf")).unwrap(),
            theme(12)
        );

        let mut holder = hold("30");
        holder.kill().unwrap();
        holder.wait().unwrap();
        assert!(lock.exists());
        picnic.font_size = 14;
        let start = Instant::now();
        assert!(set_candidates(&picnic).unwrap());
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "a killed holder's lock held it {:?}",
            start.elapsed()
        );
        assert_eq!(
            fs::read_to_string(theme_dir().join("theme.conf")).unwrap(),
            theme(14)
        );

        // An upgrade's setup step rewrites an older version's files (#695), and leaves a window that
        // isn't Picnic alone.
        let panel = theme_dir().join("panel.svg");
        fs::write(&panel, "0.3.0's").unwrap();
        refresh_picnic().unwrap();
        assert_eq!(
            fs::read_to_string(&panel).unwrap(),
            include_str!("../fcitx5-theme/panel.svg")
        );
        picnic.picnic = false;
        set_candidates(&picnic).unwrap();
        fs::write(&panel, "0.3.0's").unwrap();
        refresh_picnic().unwrap();
        assert_eq!(fs::read_to_string(&panel).unwrap(), "0.3.0's");
        fs::remove_dir_all(&d).unwrap();
    }

    /// The real Fcitx5 and SebType's Chinese engine take what the app writes: run by test.sh in a
    /// private D-Bus session with its own Fcitx5 with SebType's input method, never the desktop's.
    #[test]
    #[ignore]
    fn private_fcitx5_takes_languages_and_chinese_settings() {
        use crate::rime::{self, Chinese, Scheme};
        assert!(fcitx_running(), "no Fcitx5 on this bus");
        let on = |v: &[(&str, bool)]| {
            v.iter()
                .map(|(i, b)| (i.to_string(), *b))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            langs().unwrap(),
            on(&[("en", true), ("zh", true), ("ja", true)])
        );
        set_langs(&on(&[("zh", true), ("en", true), ("ja", false)])).unwrap();
        assert_eq!(
            langs().unwrap(),
            on(&[("zh", true), ("en", true), ("ja", false)])
        );

        let c = Chinese {
            traditional: true,
            full_width_punctuation: false,
            emoji: false,
            fuzzy: [vec![true], vec![false; rime::FUZZY.len() - 1]].concat(),
            page_size: 8,
            scheme: Scheme::Wubi86,
        };
        save_chinese_settings(&c).unwrap();
        assert_eq!(chinese_settings(), c);
        let conf_text = fs::read_to_string(settings()).unwrap();
        assert!(conf_text.contains("Traditional=true"), "{conf_text}");
        assert!(conf_text.contains("FullWidthPunctuation=false"), "{conf_text}");
        assert!(conf_text.contains("Emoji=false"), "{conf_text}");
        assert!(conf_text.contains("Fuzzy=z_zh"), "{conf_text}");
        assert!(conf_text.contains("Scheme=wubi86"), "{conf_text}");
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

        // Picnic with SebType's pig (#94); test.sh then draws this window in a nested KWin.
        // 中文's pinyin row off and on again (#447): preserves [Candidates] PageSize.
        let mut picnic = Candidates {
            vertical: false,
            font_size: 14,
            picnic: true,
            pinyin_row: false,
        };
        assert!(set_candidates(&picnic).unwrap());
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
        assert_eq!(chinese_settings().page_size, 8);
        assert!(fs::read_to_string(theme_dir().join("logo.svg"))
            .unwrap()
            .contains(" width=\"51\" height=\"52\" "));
        assert!(candidates().picnic);

        // Back to default Chinese settings (Scheme=pinyin omitted).
        save_chinese_settings(&Chinese::default()).unwrap();
        assert!(!fs::read_to_string(settings()).unwrap().contains("Scheme="));
    }

    /// The Configurator's forget while SebType's input method has Chinese and Mozc open: run by
    /// pc/linux/test-forget.py in test.sh's private Fcitx5, which types before and after (#375).
    #[test]
    #[ignore]
    fn private_fcitx5_forgets() {
        assert!(fcitx_running(), "no Fcitx5 on this bus");
        // Mozc may hold what it learned in memory only: it saves every few minutes.
        let (rime, mozc) = (forget_rime(), forget_mozc());
        println!("Rime: {rime:?}, Mozc: {mozc:?}");
        assert!(rime.is_ok() && mozc.is_ok());
    }
}
