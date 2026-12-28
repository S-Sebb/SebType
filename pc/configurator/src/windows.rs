//! Windows: SebType's text service (windows/, #190) with SebType's own Pinyin / Wubi 86 engines
//! for Chinese and Kana-Kanji engine for Japanese, set up by SebType's installer (pc/windows/setup, #73).
//! The candidate window's look is sebtype.conf's [Candidates], Chinese settings its [Chinese],
//! Japanese settings its [Japanese], learning its [Learning]; the languages are the Windows user language list.

use crate::{conf, mozc, rime, write_file, Candidates};
use std::{
    env, fs, io,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

pub const SYSTEM: &str = "Windows";
const NO_WINDOW: u32 = 0x0800_0000; // CREATE_NO_WINDOW: no console flashes up for helper programs
/// SebType's text services: English passthrough, 中文 (拼音), 中文 (五笔), and 日本語 profiles.
#[cfg(test)]
const EN_TIP: &str = crate::setup_common::WIN_EN_TIP;
#[cfg(test)]
const ZH_TIP: &str = crate::setup_common::WIN_ZH_TIP;
#[cfg(test)]
const WB_TIP: &str = crate::setup_common::WIN_WB_TIP;
#[cfg(test)]
const JA_TIP: &str = crate::setup_common::WIN_JA_TIP;
#[cfg(test)]
const US_TIP: &str = crate::setup_common::WIN_US_TIP;

fn appdata(var: &str) -> PathBuf {
    PathBuf::from(env::var_os(var).unwrap_or_default())
}
pub fn rime_dir() -> PathBuf {
    appdata("APPDATA").join("Rime")
}
/// SebType's own Chinese user folder (`zh_learned.tsv`, `wb86_learned.tsv`, `zh_my_words.tsv`, `sync/`),
/// matching `windows/src/server.cpp::chineseUserDir()`.
pub fn zh_dir() -> PathBuf {
    appdata("APPDATA").join("SebType\\chinese")
}
/// SebType's own Japanese user folder (`ja_learned.tsv`, `ja_my_words.tsv`, `ja_learned/`, `mozc_learned/`),
/// matching `windows/src/server.cpp::japaneseUserDir()`.
pub fn ja_dir() -> PathBuf {
    appdata("APPDATA").join("SebType\\japanese")
}
/// Sync bridge folder used by the sync client so sync stays wire-compatible with
/// Linux and Android without double-counting this PC's own snapshot in `zh_dir()/sync/`.
pub fn sync_bridge_dir() -> PathBuf {
    sebtype_dir().join("sync-bridge")
}
pub fn zh_available() -> bool {
    true
}
pub fn ja_available() -> bool {
    true
}
/// Legacy Windows Mozc profile folder (`LocalLow\Mozc` first, else `%LOCALAPPDATA%\Mozc`),
/// matching `windows/src/server.cpp::legacyMozcDir()`. Used only for one-time v0.3.x migration.
pub fn mozc_dir() -> PathBuf {
    mozc::legacy_mozc_dir_in(
        &appdata("USERPROFILE").join("AppData\\LocalLow\\Mozc"),
        &appdata("LOCALAPPDATA").join("Mozc"),
    )
}
/// sebtype.conf, which the text service reads its candidate window from and the server its learning.
pub fn conf_path() -> PathBuf {
    appdata("APPDATA").join("SebType\\sebtype.conf")
}

fn run(program: &str, args: &[&str]) -> io::Result<String> {
    let out = Command::new(program)
        .args(args)
        .creation_flags(NO_WINDOW)
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "{program}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
fn powershell(script: &str) -> io::Result<String> {
    // Windows PowerShell: its language cmdlets are the ones that can change the list (pc/windows/setup/setup.ps1).
    // Its own modules, not those of a PowerShell 7 the Configurator was started from (#299).
    run(
        "powershell.exe",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "$env:PSModulePath = [Environment]::GetEnvironmentVariable('PSModulePath', 'Machine'); \
                 [Console]::OutputEncoding = [Text.Encoding]::UTF8; {script}"
            ),
        ],
    )
}

/// SebType's server, next to the Configurator: it hosts SebType's Chinese and Japanese engines for the text service.
fn server(arg: &str) -> io::Result<()> {
    let status = Command::new(env::current_exe()?.with_file_name("sebtype-server.exe"))
        .arg(arg)
        .creation_flags(NO_WINDOW)
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "sebtype-server.exe {arg}: {status}"
        )));
    }
    Ok(())
}

// --- Languages ---

fn language_list() -> io::Result<Vec<(String, String)>> {
    // In parentheses: Windows PowerShell passes the cmdlet's list down a pipe as one object, not each language.
    let out = powershell("(Get-WinUserLanguageList) | ForEach-Object { $_.LanguageTag + '|' + ($_.InputMethodTips -join ',') }")?;
    Ok(out
        .lines()
        .filter_map(|l| l.split_once('|'))
        .map(|(t, tips)| (t.to_string(), tips.to_string()))
        .collect())
}

pub fn langs() -> io::Result<Vec<(String, bool)>> {
    Ok(crate::setup_common::win_langs_from_list(&language_list()?))
}

fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn language_list_script(list: &[(String, String)]) -> String {
    let mut lines = vec!["$l = New-WinUserLanguageList en-US; $l.Clear()".to_string()];
    for (tag, tips) in list {
        lines.push(format!(
            "$x = New-Object Microsoft.InternationalSettings.Commands.WinUserLanguage {}",
            ps_single_quote(tag)
        ));
        if !tips.is_empty() {
            lines.push("$x.InputMethodTips.Clear()".into());
            for tip in tips.split(',') {
                lines.push(format!("$x.InputMethodTips.Add({})", ps_single_quote(tip)));
            }
        }
        lines.push("$l.Add($x)".into());
    }
    lines.push("Set-WinUserLanguageList $l -Force".into());
    lines.join("; ")
}

/// Windows' language list as given: each language tag with its input methods, comma-separated.
fn write_language_list(list: &[(String, String)]) -> io::Result<()> {
    powershell(&language_list_script(list)).map(|_| ())
}

pub fn set_langs(langs: &[(String, bool)]) -> io::Result<Vec<(String, bool)>> {
    for (id, on) in langs {
        if *on {
            crate::setup_windows::enable_tsf_profile(id)?;
        }
    }
    let list = language_list()?;
    let out = crate::setup_common::win_apply_langs(&list, langs);
    write_language_list(&out)?;
    let actual = crate::setup_common::win_langs_from_list(&out);
    let _ = crate::setup_windows::update_setup_json_chosen(&actual);
    Ok(actual)
}

/// One-time migration of legacy `[Chinese] Scheme=wubi86` on Windows:
/// if `sebtype.conf` has `Scheme=wubi86` and `zh-Hans-CN` has `WIN_ZH_TIP` without `WIN_WB_TIP`,
/// enables `WIN_WB_PROFILE`, replaces `WIN_ZH_TIP -> WIN_WB_TIP`, updates `setup.json`, and
/// strips `Scheme=` from `sebtype.conf`.
pub fn migrate_legacy_wubi() -> io::Result<bool> {
    let path = conf_path();
    let old = fs::read_to_string(&path).unwrap_or_default();
    if conf::value(&old, "Chinese", "Scheme").is_none() {
        return Ok(false);
    }
    if conf::is_legacy_wubi(&old) {
        let list = language_list()?;
        if let Some(updated) = crate::setup_common::win_migrate_legacy_wubi_list(&list) {
            crate::setup_windows::enable_tsf_profile("wb")?;
            write_language_list(&updated)?;
            let _ = crate::setup_windows::migrate_setup_json_zh_to_wb();
        }
    }
    let changed = write_file(&path, conf::strip_legacy_scheme(&old))?;
    if changed {
        let _ = server("/settings");
    }
    Ok(changed)
}

// --- The setup wizard's ready check (#445) ---

/// The languages Setup set up last (setup.ps1's state, `Chosen`).
fn chosen() -> Vec<String> {
    let text =
        fs::read_to_string(appdata("LOCALAPPDATA").join("SebType\\setup.json")).unwrap_or_default();
    let v: serde_json::Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or_default();
    match &v["Chosen"] {
        serde_json::Value::String(one) => vec![one.clone()],
        serde_json::Value::Array(all) => all
            .iter()
            .filter_map(|l| Some(l.as_str()?.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

/// The list with SebType's text service on each chosen English, 中文 (拼音), 中文 (五笔), and 日本語,
/// the language added where it's gone; None when nothing is missing.
fn with_text_service(
    list: &[(String, String)],
    chosen: &[String],
) -> Option<Vec<(String, String)>> {
    crate::setup_common::win_with_text_service(list, chosen)
}

/// The wizard's last page: SebType's text service on each language Setup set up. Setup does that itself, so
/// this fails only when something took it off since (#445).
pub(crate) fn ready_checks() -> Vec<(crate::setup::Need, bool)> {
    let ok = language_list().is_ok_and(|list| with_text_service(&list, &chosen()).is_none());
    vec![(crate::setup::Need::Languages, ok)]
}

pub(crate) fn fix(need: &crate::setup::Need) -> io::Result<()> {
    match need {
        crate::setup::Need::Languages => {
            let want = chosen();
            for id in &want {
                crate::setup_windows::enable_tsf_profile(id)?;
            }
            match with_text_service(&language_list()?, &want) {
                Some(list) => write_language_list(&list),
                None => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

// --- The candidate window: sebtype.conf's [Candidates], which the text service reads ---

fn candidates_from_conf(text: &str) -> Candidates {
    conf::candidates_with_default_font(text, false, false, 12)
}

pub fn candidates() -> Candidates {
    candidates_from_conf(&fs::read_to_string(conf_path()).unwrap_or_default())
}

/// Whether a candidate window style was ever saved: before that, setup offers Picnic (#471).
pub fn candidates_chosen() -> bool {
    conf::has_candidates_picnic(&fs::read_to_string(conf_path()).unwrap_or_default())
}

/// sebtype.conf with `change` made; true when it changed.
fn edit_conf(change: impl FnOnce(&str) -> String) -> io::Result<bool> {
    let old = fs::read_to_string(conf_path()).unwrap_or_default();
    write_file(&conf_path(), change(&old))
}

/// Writes the candidate-window visual keys into `[Candidates]`, preserving `[Candidates] PageSize`
/// and every other section (`[Chinese]`, `[Learning]`, etc.).
fn set_candidates_conf(old: &str, c: &Candidates) -> String {
    conf::set_candidates(old, c)
}

/// The text service reads the window's look when it next shows it: nothing to restart.
pub fn set_candidates(c: &Candidates) -> io::Result<bool> {
    edit_conf(|old| set_candidates_conf(old, c))
}

// --- Chinese settings & My words (sebtype.conf + %APPDATA%\SebType\chinese) ---

pub fn chinese_settings() -> rime::Chinese {
    conf::chinese(&fs::read_to_string(conf_path()).unwrap_or_default())
}

/// Saves Chinese settings (including `[Candidates] PageSize=`) into `sebtype.conf` (stripping
/// any legacy `Scheme=` key) and tells `sebtype-server.exe /settings` to apply them immediately.
/// Always notifies `/settings` even if the file bytes already match so a retry after a transient
/// failure still applies. Returns `Ok(false)`.
pub fn save_chinese_settings(c: &rime::Chinese) -> io::Result<bool> {
    edit_conf(|old| conf::set_chinese(old, c))?;
    server("/settings")?;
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

// --- Japanese settings & My words (sebtype.conf + %APPDATA%\SebType\japanese) ---

pub fn japanese_settings() -> mozc::Japanese {
    conf::japanese(&fs::read_to_string(conf_path()).unwrap_or_default())
}

/// Saves Japanese settings (`[Japanese] HalfWidthSpace`) into `sebtype.conf` and tells
/// `sebtype-server.exe /settings` to apply them immediately. Always notifies `/settings` even if
/// the file bytes already match so a retry after a transient failure still applies. Returns `Ok(false)`.
pub fn save_japanese_settings(j: &mozc::Japanese) -> io::Result<bool> {
    edit_conf(|old| conf::set_japanese(old, j))?;
    server("/settings")?;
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

// --- Learning: sebtype.conf's [Learning], which the server reads ---

pub fn learning() -> bool {
    conf::learning(&fs::read_to_string(conf_path()).unwrap_or_default())
}
/// The server applies it before /settings returns; a server that can't (one before #374) or didn't answer
/// fails it. Told again on a retry, as the file may already say so while the server doesn't (#374).
pub fn set_learning(on: bool) -> io::Result<()> {
    edit_conf(|old| conf::set_learning(old, on))?;
    server("/settings")
}

// --- Engines ---

/// Reloads Chinese user stores (`zh_my_words.tsv` and synced snapshots) and settings in the server.
pub fn redeploy_rime() -> io::Result<()> {
    server("/deploy")
}

/// The server's engine forgets before it returns (#375): it closes its files, deletes what it learned and
/// opens new ones, with no key in between; with no server, sebtype-server.exe does it itself.
fn forget(lang: &str) -> io::Result<()> {
    let status = Command::new(env::current_exe()?.with_file_name("sebtype-server.exe"))
        .arg(format!("/forget:{lang}"))
        .creation_flags(NO_WINDOW)
        .status()?;
    match status.code() {
        Some(0) => {}
        Some(7) => {
            return Err(io::Error::other(
                "the SebType server running is too old to forget: sign out and in, then try again",
            ))
        }
        Some(6) => {
            return Err(io::Error::other(format!(
                "something learned couldn't be deleted (sebtype-server.exe /forget:{lang}; server.log says what)"
            )))
        }
        _ => {
            return Err(io::Error::other(format!(
                "sebtype-server.exe /forget:{lang}: {status}"
            )))
        }
    }
    Ok(())
}

fn read_optional_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn restore_optional_bytes(path: &Path, prev: Option<&[u8]>) -> io::Result<()> {
    match prev {
        Some(bytes) => fs::write(path, bytes),
        None => match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        },
    }
}

fn forget_with_watermarks(
    dir: &Path,
    forgotten_file: &str,
    all_snaps: &[PathBuf],
    run_forget: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let forgotten_path = dir.join(forgotten_file);
    let prev_forgotten = read_optional_bytes(&forgotten_path)?;
    // Validate and record on-disk snapshot watermarks BEFORE calling destructive /forget:<lang>
    // so an unreadable snapshot or write failure aborts safely and the store merges these
    // watermarks on success (mirroring mozc::forget_with).
    rime::record_snapshot_watermarks(dir, all_snaps)?;
    if let Err(err) = run_forget() {
        if let Err(restore_err) = restore_optional_bytes(&forgotten_path, prev_forgotten.as_deref())
        {
            return Err(io::Error::new(
                err.kind(),
                format!(
                    "{err} (and failed to restore {}: {restore_err})",
                    forgotten_path.display()
                ),
            ));
        }
        return Err(err);
    }
    Ok(())
}

pub fn forget_rime() -> io::Result<usize> {
    crate::sync::words_locked(|| {
        let dir = zh_dir();
        let bridge = rime::bridge_snapshots(&sync_bridge_dir())?;
        let snaps = rime::store_synced_snapshots(&dir)?;
        let n = rime::store_learned(&dir)?.len() + bridge.len();
        let mut all_snaps = snaps.clone();
        all_snaps.extend(bridge.iter().cloned());
        forget_with_watermarks(&dir, rime::LEARNED_FORGOTTEN, &all_snaps, || forget("zh"))?;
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
        let snaps = rime::wubi_store_synced_snapshots(&dir)?;
        let n = rime::wubi_store_learned(&dir)?.len() + bridge.len();
        let mut all_snaps = snaps.clone();
        all_snaps.extend(bridge.iter().cloned());
        forget_with_watermarks(&dir, rime::WUBI_LEARNED_FORGOTTEN, &all_snaps, || {
            forget("wb")
        })?;
        for p in &snaps {
            rime::remove_if_present(p)?;
        }
        for p in &bridge {
            rime::remove_if_present(p)?;
        }
        Ok(n)
    })?
}

/// Reloads Japanese user words and synced learned files in SebType's server immediately.
pub fn restart_mozc() {
    let _ = server("/mozc");
}
/// Forgets SebType's native Japanese learned words (`ja_learned.{tsv,wal,forgotten}`, `ja_bigrams.tsv`,
/// and synced/bridge peer snapshots) under `sync::words_locked`, reading & validating all snapshot
/// watermarks BEFORE calling `/forget:ja` so an unreadable snapshot aborts cleanly.
pub fn forget_mozc() -> io::Result<usize> {
    crate::sync::words_locked(|| {
        let dir = ja_dir();
        let bridge_mozc = sync_bridge_dir().join("mozc");
        mozc::forget_with(&dir, &bridge_mozc, || forget("ja"), restart_mozc)
    })?
}

// --- Sync (#180) ---

/// SebType's own folder, next to Setup's setup.json: sync's server, username and last outcome.
pub fn sebtype_dir() -> PathBuf {
    appdata("LOCALAPPDATA").join("SebType")
}

/// Flushes SebType's Chinese learned WAL (`zh_learned.wal` / `wb86_learned.wal`) in the server
/// before sync exports this PC's snapshot. Returns when it is done.
pub fn sync_rime(_own: &Path) -> io::Result<()> {
    server("/sync")
}

/// Chinese and Japanese store reloads for a sync's pull: the server does them once typing is idle, as they
/// drop what is being typed (#373). The Configurator's own changes and forgetting do them at once.
pub fn redeploy_rime_when_idle() -> io::Result<()> {
    server("/deploy-when-idle")
}
/// The same, returning once the server has it: an idle wait could last as long as someone types.
pub fn queue_rime_redeploy() -> io::Result<()> {
    let status = Command::new(env::current_exe()?.with_file_name("sebtype-server.exe"))
        .args(["/deploy-when-idle", "/queue"])
        .creation_flags(NO_WINDOW)
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "sebtype-server.exe /deploy-when-idle /queue: {status}"
        )));
    }
    Ok(())
}
pub fn restart_mozc_when_idle() -> io::Result<()> {
    server("/mozc-when-idle")
}

const SYNC_TASK: &str = "SebType sync";

/// The sync task: every half hour, and half a minute after Windows connects to a network (#377), as the
/// user and only while they are logged on, which Credential Manager needs. A run while one still runs is
/// skipped (IgnoreNew), so a network that comes and goes doesn't stack them.
fn sync_task(exe: &Path) -> String {
    let exe = exe
        .display()
        .to_string()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    // NetworkProfile's event 10000: connected to a network.
    let connected = "<QueryList><Query Id=\"0\" Path=\"Microsoft-Windows-NetworkProfile/Operational\">\
        <Select Path=\"Microsoft-Windows-NetworkProfile/Operational\">\
        *[System[Provider[@Name='Microsoft-Windows-NetworkProfile'] and EventID=10000]]</Select></Query></QueryList>";
    let connected = connected.replace('<', "&lt;").replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <TimeTrigger>
      <StartBoundary>2026-01-01T00:00:00</StartBoundary>
      <Repetition><Interval>PT30M</Interval></Repetition>
    </TimeTrigger>
    <EventTrigger>
      <Subscription>{connected}</Subscription>
      <Delay>PT30S</Delay>
    </EventTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author"><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT1H</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author">
    <Exec><Command>{exe}</Command><Arguments>--sync</Arguments></Exec>
  </Actions>
</Task>
"#
    )
}

pub fn schedule(on: bool) -> io::Result<()> {
    if on {
        // schtasks reads a task with more than one trigger only from a UTF-16 file.
        let file = env::temp_dir().join(format!("sebtype-sync-task-{}.xml", std::process::id()));
        let utf16: Vec<u8> = "\u{feff}"
            .chars()
            .chain(sync_task(&env::current_exe()?).chars())
            .collect::<String>()
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        fs::write(&file, utf16)?;
        let made = run(
            "schtasks",
            &[
                "/create",
                "/tn",
                SYNC_TASK,
                "/xml",
                &file.to_string_lossy(),
                "/f",
            ],
        );
        let _ = fs::remove_file(&file);
        return made.map(|_| ());
    }
    // No task (sync was never on) is fine.
    let _ = run("schtasks", &["/delete", "/tn", SYNC_TASK, "/f"]);
    Ok(())
}

/// Task Scheduler runs the task for each network connection (sync_task): nothing more to plan.
pub fn sync_started() -> u64 {
    0
}
pub fn after_sync(_seen: u64, _enabled: bool) {}

// --- Updates (#422) ---

pub fn installed_version() -> String {
    crate::update::BUILT.into()
}

/// The downloads, in SebType's folder, which uninstalling removes.
pub fn updates_dir() -> PathBuf {
    sebtype_dir().join("updates")
}

/// The Start menu shortcut's AppUserModelID (sebtype.iss), which Windows shows a toast under.
const AUMID: &str = "SebType.Configurator";

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A toast. A click on it or its button opens sebtype-configurator:update, which Setup registers to open
/// the About page (sebtype.iss), so nothing waits here.
fn toast_xml(summary: &str, body: &str, action: &str) -> String {
    let open = "sebtype-configurator:update";
    format!(
        "<toast activationType=\"protocol\" launch=\"{open}\"><visual><binding template=\"ToastGeneric\">\
         <text>{}</text><text>{}</text></binding></visual><actions>\
         <action content=\"{}\" activationType=\"protocol\" arguments=\"{open}\"/></actions></toast>",
        xml(summary),
        xml(body),
        xml(action)
    )
}

/// `shown` runs once Windows took the toast.
pub fn notify_update(
    summary: &str,
    body: &str,
    action: &str,
    shown: &mut dyn FnMut(),
) -> io::Result<()> {
    let out = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "$ErrorActionPreference = 'Stop'; \
                 $null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]; \
                 $null = [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom, ContentType = WindowsRuntime]; \
                 $x = New-Object Windows.Data.Xml.Dom.XmlDocument; $x.LoadXml($env:SEBTYPE_TOAST); \
                 [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{AUMID}').Show([Windows.UI.Notifications.ToastNotification]::new($x))"
            ),
        ])
        .env("SEBTYPE_TOAST", toast_xml(summary, body, action))
        .creation_flags(NO_WINDOW)
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "toast: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    shown();
    Ok(())
}

#[link(name = "user32")]
extern "system" {
    fn AllowSetForegroundWindow(dwProcessId: u32) -> i32;
}

mod credential_manager {
    use std::{ffi::c_void, io, ptr};

    const CRED_TYPE_GENERIC: u32 = 1;
    const CRED_PERSIST_ENTERPRISE: u32 = 3;
    const CRED_MAX_CREDENTIAL_BLOB_SIZE: usize = 5 * 512;

    #[repr(C)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    #[repr(C)]
    struct CredentialW {
        flags: u32,
        cred_type: u32,
        target_name: *mut u16,
        comment: *mut u16,
        last_written: FileTime,
        credential_blob_size: u32,
        credential_blob: *mut u8,
        persist: u32,
        attribute_count: u32,
        attributes: *mut c_void,
        target_alias: *mut u16,
        user_name: *mut u16,
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn CredReadW(
            target_name: *const u16,
            cred_type: u32,
            flags: u32,
            credential: *mut *mut CredentialW,
        ) -> i32;
        fn CredWriteW(credential: *const CredentialW, flags: u32) -> i32;
        fn CredFree(buffer: *mut c_void);
    }

    fn zeroize_bytes(bytes: &mut [u8]) {
        for b in bytes {
            // SAFETY: `b` is a valid, aligned mutable reference to a `u8` in `bytes`.
            unsafe { ptr::write_volatile(b, 0) };
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }

    fn zeroize_u16(words: &mut [u16]) {
        for w in words {
            // SAFETY: `w` is a valid, aligned mutable reference to a `u16` in `words`.
            unsafe { ptr::write_volatile(w, 0) };
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }

    fn to_wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// TargetName convention shared with setup.ps1: `<user>.<service>`.
    fn target_name(service: &str, user: &str) -> Vec<u16> {
        to_wide_z(&format!("{user}.{service}"))
    }

    pub fn get_password(service: &str, user: &str) -> io::Result<String> {
        let target = target_name(service, user);
        let mut cred_ptr: *mut CredentialW = ptr::null_mut();
        // SAFETY: `target` is NUL-terminated UTF-16 and `cred_ptr` receives a CredFree-owned pointer on success.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let result = (|| {
            // SAFETY: `CredReadW` succeeded so `cred_ptr` is non-null and valid until `CredFree`.
            let cred = unsafe { &*cred_ptr };
            let len = cred.credential_blob_size as usize;
            if len == 0 {
                return Ok(String::new());
            }
            if cred.credential_blob.is_null() || !len.is_multiple_of(2) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "credential blob is not valid UTF-16",
                ));
            }
            // SAFETY: `credential_blob` points to `len` readable/writable bytes owned by `cred_ptr`.
            let blob = unsafe { std::slice::from_raw_parts_mut(cred.credential_blob, len) };
            let mut words: Vec<u16> = blob
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            zeroize_bytes(blob);
            let decoded = String::from_utf16(&words)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
            zeroize_u16(&mut words);
            decoded
        })();
        // SAFETY: `cred_ptr` was allocated by `CredReadW`.
        unsafe { CredFree(cred_ptr.cast()) };
        result
    }

    pub fn set_password(service: &str, user: &str, password: &str) -> io::Result<()> {
        let mut words: Vec<u16> = password.encode_utf16().collect();
        let byte_len = words.len() * 2;
        if byte_len > CRED_MAX_CREDENTIAL_BLOB_SIZE {
            zeroize_u16(&mut words);
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sync password exceeds Windows Credential Manager limit",
            ));
        }
        let mut blob = Vec::with_capacity(byte_len);
        for &w in &words {
            blob.extend_from_slice(&w.to_le_bytes());
        }
        zeroize_u16(&mut words);

        let mut target = target_name(service, user);
        let mut user_w = to_wide_z(user);
        let mut comment_w = to_wide_z("SebType sync");
        let cred = CredentialW {
            flags: 0,
            cred_type: CRED_TYPE_GENERIC,
            target_name: target.as_mut_ptr(),
            comment: comment_w.as_mut_ptr(),
            last_written: FileTime {
                dw_low_date_time: 0,
                dw_high_date_time: 0,
            },
            credential_blob_size: blob.len() as u32,
            credential_blob: if blob.is_empty() {
                ptr::null_mut()
            } else {
                blob.as_mut_ptr()
            },
            persist: CRED_PERSIST_ENTERPRISE,
            attribute_count: 0,
            attributes: ptr::null_mut(),
            target_alias: ptr::null_mut(),
            user_name: user_w.as_mut_ptr(),
        };
        // SAFETY: All non-null pointers in `cred` remain valid for the duration of `CredWriteW`.
        let ok = unsafe { CredWriteW(&cred, 0) };
        zeroize_bytes(&mut blob);
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// Reads the sync password from Windows Credential Manager (`<user>.<service>`).
pub fn get_sync_password(service: &str, user: &str) -> io::Result<String> {
    credential_manager::get_password(service, user)
}

/// Stores the sync password in Windows Credential Manager (`<user>.<service>`).
pub fn set_sync_password(service: &str, user: &str, password: &str) -> io::Result<()> {
    credential_manager::set_password(service, user, password)
}

/// Bounds only the pre-UAC steps in update-user.ps1 (server stop <= 18s + setup.ps1 -Save <= 60s).
const UPDATE_PRE_UAC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

/// update-user.ps1's command line, installed next to this exe in Program Files (only admins can write
/// there): short, whatever the paths.
fn update_user_command(
    app: &Path,
    setup: &Path,
    sha: &str,
    owner_pid: u32,
) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = [
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
    ]
    .map(Into::into)
    .into();
    args.extend([
        app.join("update-user.ps1").into(),
        "-Setup".into(),
        setup.into(),
        "-Sha".into(),
        sha.into(),
        "-OwnerPid".into(),
        owner_pid.to_string().into(),
    ]);
    args
}

/// Installs the release's Setup (pc/windows/README.md) through update-user.ps1, which runs Setup with
/// one UAC prompt from a copy start-setup.ps1 checked where only admins can write, and this person's
/// steps as them. Returns once UAC is approved; the caller then quits, so Setup can replace this exe,
/// and the About page opens again afterwards. The download stays: update-user.ps1 removes it.
pub fn install_update(
    files: &[crate::update::Download],
    on_elevating: impl FnMut(),
) -> io::Result<()> {
    let (setup, sha) = files.first().ok_or_else(|| io::Error::other("no setup"))?;
    let exe = env::current_exe()?;
    let app = exe.parent().ok_or_else(|| io::Error::other("no folder"))?;
    let mut user = Command::new("powershell.exe")
        .args(update_user_command(app, setup, sha, std::process::id()))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .creation_flags(NO_WINDOW)
        .spawn()?;
    // Grant update-user.ps1 permission to surface the UAC prompt in front of Configurator (#768).
    unsafe {
        AllowSetForegroundWindow(user.id());
    }
    crate::update::await_approval(&mut user, UPDATE_PRE_UAC_TIMEOUT, on_elevating)
}

/// What a finished update's own side couldn't do, once (update-user.ps1).
pub fn update_error() -> Option<String> {
    let file = sebtype_dir().join("update-error.txt");
    let e = fs::read_to_string(&file).ok()?;
    let _ = fs::remove_file(file);
    Some(e)
}

pub fn open_url(url: &str) {
    let _ = Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .creation_flags(NO_WINDOW)
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #445: a chosen language whose SebType input method was taken off gets it back, first; a language
    /// removed comes back with it; a language not chosen, or one that has it, stays as it is.
    #[test]
    fn the_ready_check_puts_back_sebtypes_input_method() {
        let ms_pinyin =
            "0804:{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}{FA550B04-5AD7-411F-A5AC-CA038EC515D7}";
        let list = |l: &[(&str, &str)]| -> Vec<(String, String)> {
            l.iter()
                .map(|(t, tips)| (t.to_string(), tips.to_string()))
                .collect()
        };
        let all = ["en".to_string(), "zh".to_string(), "ja".to_string()];
        let ready = list(&[("en-US", EN_TIP), ("zh-Hans-CN", ZH_TIP), ("ja", JA_TIP)]);
        assert_eq!(with_text_service(&ready, &all), None);
        assert_eq!(
            with_text_service(&list(&[("en-US", US_TIP), ("zh-Hans-CN", ms_pinyin)]), &all,),
            Some(list(&[
                ("en-US", EN_TIP),
                ("zh-Hans-CN", &format!("{ZH_TIP},{ms_pinyin}")),
                ("ja", JA_TIP)
            ]))
        );
        // Custom non-US English layouts (e.g. Dvorak) stay beside SebType's English profile.
        assert_eq!(
            with_text_service(
                &list(&[
                    ("en-US", "0409:00000409,0409:00010409"),
                    ("zh-Hans-CN", ZH_TIP),
                    ("ja", JA_TIP),
                ]),
                &all,
            ),
            Some(list(&[
                ("en-US", &format!("{EN_TIP},0409:00010409")),
                ("zh-Hans-CN", ZH_TIP),
                ("ja", JA_TIP),
            ]))
        );
        // If Windows re-adds 0409:00000409 alongside EN_TIP, normalize it away while keeping Dvorak.
        assert_eq!(
            with_text_service(
                &list(&[
                    ("en-US", &format!("{EN_TIP},{US_TIP}")),
                    ("zh-Hans-CN", ZH_TIP),
                    ("ja", JA_TIP),
                ]),
                &all,
            ),
            Some(ready.clone())
        );
        assert_eq!(
            with_text_service(
                &list(&[
                    ("en-US", &format!("{US_TIP},{EN_TIP},0409:00010409")),
                    ("zh-Hans-CN", ZH_TIP),
                    ("ja", JA_TIP),
                ]),
                &all,
            ),
            Some(list(&[
                ("en-US", &format!("{EN_TIP},0409:00010409")),
                ("zh-Hans-CN", ZH_TIP),
                ("ja", JA_TIP),
            ]))
        );
        // English and 中文 kept as the person had them when Setup didn't set them up.
        let own = list(&[("en-US", US_TIP), ("zh-Hans-CN", ms_pinyin), ("ja", JA_TIP)]);
        assert_eq!(with_text_service(&own, &["ja".to_string()]), None);
        // Both Pinyin (zh) and Wubi (wb) share one zh-Hans-CN entry.
        let with_wb = [
            "en".to_string(),
            "zh".to_string(),
            "wb".to_string(),
            "ja".to_string(),
        ];
        assert_eq!(
            with_text_service(&ready, &with_wb),
            Some(list(&[
                ("en-US", EN_TIP),
                ("zh-Hans-CN", &format!("{ZH_TIP},{WB_TIP}")),
                ("ja", JA_TIP),
            ]))
        );
    }

    /// A click on the toast or its button opens the About page through Setup's protocol; the text is escaped.
    #[test]
    fn the_toast_opens_the_about_page() {
        let t = toast_xml("SebType 0.2.0 <is> available", "A & B", "Update…");
        assert!(t.starts_with(
            "<toast activationType=\"protocol\" launch=\"sebtype-configurator:update\">"
        ));
        assert!(t.contains("<text>SebType 0.2.0 &lt;is&gt; available</text><text>A &amp; B</text>"));
        assert!(t.contains("activationType=\"protocol\" arguments=\"sebtype-configurator:update\""));
    }

    /// The admin side (here not elevated, from a copy in a folder of the test's) starts Setup from its
    /// own copy once that has the release's SHA-256, and nothing when the download isn't the release's.
    #[test]
    fn an_update_starts_only_a_checked_copy_of_the_setup() {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "target/test-tmp/start-setup-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("app")).unwrap();
        let script = d.join("app/start-setup.ps1");
        fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../windows/setup/start-setup.ps1"
            ),
            &script,
        )
        .unwrap();
        // a stand-in for Setup that needs no admin (it refuses Setup's switches, and exits)
        let setup = d.join("SebType setup.exe");
        fs::copy(r"C:\Windows\System32\PING.EXE", &setup).unwrap();
        let sha = crate::update::sha256_file(&setup).unwrap();
        let run = |sha: &str| {
            Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(&script)
                .arg("-Setup")
                .arg(&setup)
                .args(["-Sha", sha])
                .output()
                .unwrap()
        };
        let root = d.join("app/updates");
        let out = run(&sha);
        let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert!(!matches!(out.status.code(), Some(90 | 91)), "{out:?}");
        let copy = said
            .splitn(3, ' ')
            .nth(2)
            .map(PathBuf::from)
            .unwrap_or_default();
        assert!(
            said.starts_with("started ") && copy.starts_with(&root),
            "{said}"
        );
        assert_eq!(crate::update::sha256_file(&copy).unwrap(), sha);
        let out = run(&"0".repeat(64));
        assert_eq!(out.status.code(), Some(90), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("SebType setup.exe isn't the release's")
        );
        // nothing of the refused copy left (the first one may be: Windows holds an exe just run a moment)
        let first = copy.parent().and_then(Path::file_name).unwrap();
        let left: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert!(left.iter().all(|n| n == first), "{left:?}");
        let _ = fs::remove_dir_all(&d);
    }

    /// The admin side runs Setup without the person's steps: an administrator approving UAC for them
    /// would get those (update-user.ps1 runs them as the person).
    #[test]
    fn an_update_runs_setup_without_the_persons_steps() {
        let script = include_str!("../../windows/setup/start-setup.ps1");
        assert!(script
            .lines()
            .any(|l| l.starts_with("$Arguments = @(") && l.contains("'/NOUSERSTEPS'")));
    }

    /// Windows takes 32,767 characters on a command line: the update's stays far from that with a long
    /// account folder.
    #[test]
    fn an_updates_command_line_is_short() {
        let long = format!(
            r"C:\Users\{}\AppData\Local\SebType\updates\update-1",
            "a".repeat(200)
        );
        let args = update_user_command(
            Path::new(r"C:\Program Files\SebType"),
            &Path::new(&long).join("SebType-setup-0.2.0.exe"),
            &"0".repeat(64),
            1234,
        );
        let length: usize = args.iter().map(|a| a.len() + 3).sum();
        assert!(length < 1000, "{length}");
        assert!(args
            .windows(2)
            .any(|w| w[0] == "-OwnerPid" && w[1] == "1234"));
    }

    #[test]
    fn sync_task_runs_when_the_network_comes_back() {
        let task = sync_task(Path::new(r"C:\Program Files\A&B\sebtype-configurator.exe"));
        assert!(task.contains("<Interval>PT30M</Interval>"));
        assert!(task.contains(
            "Path=\"Microsoft-Windows-NetworkProfile/Operational\"&gt;*[System[Provider[@Name='Microsoft-Windows-NetworkProfile'] and EventID=10000]]&lt;/Select&gt;"
        ));
        assert!(task.contains("<Delay>PT30S</Delay>"));
        assert!(task.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
        assert!(task.contains(
            r"<Command>C:\Program Files\A&amp;B\sebtype-configurator.exe</Command><Arguments>--sync</Arguments>"
        ));
    }

    /// Saving candidate window appearance on Windows preserves `[Candidates] PageSize`, `[Chinese]`
    /// (`Traditional=true`, `Fuzzy=...`), and `[Japanese] HalfWidthSpace`, while stripping legacy `Scheme=`.
    #[test]
    fn set_candidates_preserves_chinese_settings_and_page_size() {
        let mut ch = rime::Chinese {
            traditional: true,
            full_width_punctuation: false,
            emoji: false,
            page_size: 8,
            ..rime::Chinese::default()
        };
        ch.fuzzy[0] = true;
        let ja = mozc::Japanese {
            half_width_space: true,
        };
        let with_zh = conf::set_chinese("[Chinese]\nScheme=wubi86\n", &ch);
        assert!(!with_zh.contains("Scheme="));
        let with_both = conf::set_japanese(&with_zh, &ja);
        let cand = Candidates {
            vertical: true,
            font_size: 16,
            picnic: true,
            pinyin_row: false,
        };
        let combined = set_candidates_conf(&with_both, &cand);
        assert_eq!(conf::chinese(&combined), ch);
        assert_eq!(conf::japanese(&combined), ja);
        assert_eq!(conf::value(&combined, "Candidates", "Vertical"), Some("1"));
        assert_eq!(conf::value(&combined, "Candidates", "FontSize"), Some("16"));
        assert_eq!(conf::value(&combined, "Candidates", "Picnic"), Some("1"));
        assert_eq!(conf::value(&combined, "Candidates", "PinyinRow"), Some("0"));
        assert_eq!(conf::value(&combined, "Candidates", "PageSize"), Some("8"));

        // Turning HalfWidthSpace off keeps all [Candidates] look keys intact.
        let back = conf::set_chinese(&combined, &ch);
        let back = conf::set_japanese(&back, &mozc::Japanese::default());
        assert_eq!(conf::chinese(&back), ch);
        assert_eq!(conf::japanese(&back), mozc::Japanese::default());
        assert!(!back.contains("Scheme="));
        assert!(!back.contains("HalfWidthSpace="));
        assert_eq!(conf::value(&back, "Candidates", "FontSize"), Some("16"));
        assert_eq!(conf::value(&back, "Candidates", "Picnic"), Some("1"));
    }

    #[test]
    fn empty_conf_defaults_to_horizontal_candidates() {
        let c = candidates_from_conf("");
        assert!(!c.vertical);
        assert!(!c.picnic);
        assert_eq!(c.font_size, 12);
    }

    #[test]
    fn language_list_script_escapes_single_quotes() {
        let script = language_list_script(&[(
            "en-US';calc;'".to_string(),
            "0409:00000409,tip'with'quotes".to_string(),
        )]);
        assert!(script.contains(
            "New-Object Microsoft.InternationalSettings.Commands.WinUserLanguage 'en-US'';calc;'''"
        ));
        assert!(script.contains("$x.InputMethodTips.Add('0409:00000409')"));
        assert!(script.contains("$x.InputMethodTips.Add('tip''with''quotes')"));
    }

    #[test]
    fn forget_with_watermarks_rolls_back_on_error_and_fails_on_corrupt_snapshot() {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("target/test-tmp/forget-wm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let snap_dir = d.join("sync/phone");
        fs::create_dir_all(&snap_dir).unwrap();
        let snap = snap_dir.join("rime_ice.userdb.txt");
        fs::write(
            &snap,
            "# Rime user dictionary\npu lu mo \t普噜莫\tc=2 d=1 t=1700000123\n",
        )
        .unwrap();
        let forg = d.join(rime::LEARNED_FORGOTTEN);

        // 1. Corrupt snapshot aborts before calling run_forget and leaves .forgotten absent.
        let corrupt = snap_dir.join("corrupt.userdb.txt");
        fs::write(&corrupt, [0xff, 0xfe]).unwrap();
        let mut called = false;
        let err = forget_with_watermarks(
            &d,
            rime::LEARNED_FORGOTTEN,
            &[snap.clone(), corrupt.clone()],
            || {
                called = true;
                Ok(())
            },
        );
        assert!(err.is_err());
        assert!(!called);
        assert!(!forg.exists());
        fs::remove_file(&corrupt).unwrap();

        // 2. When .forgotten did not exist before and run_forget fails, remove the written file.
        let err = forget_with_watermarks(
            &d,
            rime::LEARNED_FORGOTTEN,
            std::slice::from_ref(&snap),
            || {
                assert!(forg.is_file());
                Err(io::Error::other("boom"))
            },
        );
        assert!(err.is_err());
        assert!(!forg.exists());

        // 3. When .forgotten existed before and run_forget fails, restore the previous bytes.
        let prev = b"1700000001\nother\t1700000002\n";
        fs::write(&forg, prev).unwrap();
        let err = forget_with_watermarks(
            &d,
            rime::LEARNED_FORGOTTEN,
            std::slice::from_ref(&snap),
            || {
                let mid = fs::read_to_string(&forg).unwrap();
                assert!(mid.contains("phone\t1700000123"));
                Err(io::Error::other("boom"))
            },
        );
        assert!(err.is_err());
        assert_eq!(fs::read(&forg).unwrap(), prev);

        // 4. When run_forget succeeds, recorded watermarks stay on disk.
        forget_with_watermarks(&d, rime::LEARNED_FORGOTTEN, &[snap], || Ok(())).unwrap();
        let after = fs::read_to_string(&forg).unwrap();
        assert!(after.contains("phone\t1700000123"));

        let _ = fs::remove_dir_all(&d);
    }
}
