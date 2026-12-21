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
/// Windows' UI font for the window's language, so 日本語 gets Japanese kanji shapes.
pub fn ui_font(lang: &str) -> &'static str {
    if lang == "ja" {
        "Yu Gothic UI"
    } else {
        "Microsoft YaHei UI"
    }
}
const NO_WINDOW: u32 = 0x0800_0000; // CREATE_NO_WINDOW: no console flashes up for helper programs
/// SebType's text services: English passthrough, 中文, and 日本語 profiles (windows/src/tip/guids.h).
const EN_TIP: &str =
    "0409:{5F3A9C1E-2B74-4D8A-9E61-7C4B8A1D3E05}{9C6E4D12-7A3B-4E8F-B251-3D8C6F9E1A42}";
const ZH_TIP: &str =
    "0804:{D4E5C593-4F73-475F-936C-0E29A6FE7A02}{8AA7DDAC-A4B8-4437-9C0B-8698879EC987}";
const JA_TIP: &str =
    "0411:{D4E5C593-4F73-475F-936C-0E29A6FE7A02}{B148FB02-C235-45D6-996C-672C783ECD48}";
const US_TIP: &str = "0409:00000409";
/// SebType's languages as Windows language tags.
const TAGS: [(&str, &str); 3] = [("en", "en-US"), ("zh", "zh-Hans-CN"), ("ja", "ja")];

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
/// Sync bridge folder used with `sebtype_sync.py --rime-dir` so sync stays wire-compatible with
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
    let list = language_list()?;
    let mut out: Vec<(String, bool)> = list
        .iter()
        .filter_map(|(t, _)| TAGS.iter().find(|(_, tag)| tag == t))
        .map(|(id, _)| (id.to_string(), true))
        .collect();
    for (id, _) in TAGS {
        if !out.iter().any(|(i, _)| i == id) {
            out.push((id.to_string(), false));
        }
    }
    Ok(out)
}

/// Windows' language list as given: each language tag with its input methods, comma-separated.
fn write_language_list(list: &[(String, String)]) -> io::Result<()> {
    let mut lines = vec!["$l = New-WinUserLanguageList en-US; $l.Clear()".to_string()];
    for (tag, tips) in list {
        lines.push(format!(
            "$x = New-Object Microsoft.InternationalSettings.Commands.WinUserLanguage '{tag}'"
        ));
        if !tips.is_empty() {
            lines.push("$x.InputMethodTips.Clear()".into());
            for tip in tips.split(',') {
                lines.push(format!("$x.InputMethodTips.Add('{tip}')"));
            }
        }
        lines.push("$l.Add($x)".into());
    }
    lines.push("Set-WinUserLanguageList $l -Force".into());
    powershell(&lines.join("; ")).map(|_| ())
}

pub fn set_langs(langs: &[(String, bool)]) -> io::Result<()> {
    let list = language_list()?;
    let mut out: Vec<(String, String)> = Vec::new();
    let mut add = |tag: &str, tips: &str| out.push((tag.to_string(), tips.to_string()));
    for (id, _) in langs.iter().filter(|(_, on)| *on) {
        let tag = TAGS.iter().find(|(i, _)| i == id).unwrap().1;
        // A language turned back on gets SebType's text service.
        let tips = list
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, tips)| tips.clone());
        let tips = tips.unwrap_or_else(|| match id.as_str() {
            "en" => EN_TIP.into(),
            "zh" => ZH_TIP.into(),
            "ja" => JA_TIP.into(),
            _ => String::new(),
        });
        add(tag, &tips);
    }
    for (tag, tips) in list
        .iter()
        .filter(|(t, _)| !TAGS.iter().any(|(_, tag)| tag == t))
    {
        add(tag, tips);
    }
    write_language_list(&out)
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

/// The list with SebType's text service on each chosen English, 中文, and 日本語, the language added
/// where it's gone; None when nothing is missing.
fn with_text_service(
    list: &[(String, String)],
    chosen: &[String],
) -> Option<Vec<(String, String)>> {
    let mut out = list.to_vec();
    for (id, tip) in [("en", EN_TIP), ("zh", ZH_TIP), ("ja", JA_TIP)] {
        if !chosen.iter().any(|c| c == id) {
            continue;
        }
        let tag = TAGS.iter().find(|(i, _)| *i == id).unwrap().1;
        match out.iter_mut().find(|(t, _)| t == tag) {
            Some((_, tips)) => {
                let has_tip = tips.split(',').any(|t| t.eq_ignore_ascii_case(tip));
                // For English, also strip the default US layout even when EN_TIP is already present
                // so Win+Space never cycles through two US English entries (#846).
                let has_us = id == "en" && tips.split(',').any(|t| t.eq_ignore_ascii_case(US_TIP));
                if !has_tip || has_us {
                    let mut kept: Vec<&str> = tips
                        .split(',')
                        .filter(|t| {
                            !t.is_empty() && !(id == "en" && t.eq_ignore_ascii_case(US_TIP))
                        })
                        .collect();
                    if !has_tip {
                        kept.insert(0, tip);
                    }
                    *tips = kept.join(",");
                }
            }
            None => out.push((tag.to_string(), tip.to_string())),
        }
    }
    (out != list).then_some(out)
}

/// The wizard's last page: SebType's text service on each language Setup set up. Setup does that itself, so
/// this fails only when something took it off since (#445).
pub(crate) fn ready_checks() -> Vec<(crate::setup::Need, bool)> {
    let ok = language_list().is_ok_and(|list| with_text_service(&list, &chosen()).is_none());
    vec![(crate::setup::Need::Languages, ok)]
}

pub(crate) fn fix(need: &crate::setup::Need) -> io::Result<()> {
    match need {
        crate::setup::Need::Languages => match with_text_service(&language_list()?, &chosen()) {
            Some(list) => write_language_list(&list),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}

// --- The candidate window: sebtype.conf's [Candidates], which the text service reads ---

pub fn candidates() -> Candidates {
    conf::candidates(&fs::read_to_string(conf_path()).unwrap_or_default(), true, false)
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

/// Saves Chinese settings (including `[Chinese] Scheme=` and `[Candidates] PageSize=`) into
/// `sebtype.conf` and tells `sebtype-server.exe /settings` to apply them immediately (swapping
/// Pinyin/Wubi 86 when `Scheme` changes). Always notifies `/settings` even if the file bytes
/// already match so a retry after a transient failure still applies. Returns `Ok(false)`.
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

pub fn forget_rime() -> io::Result<usize> {
    crate::sync::words_locked(|| {
        let dir = zh_dir();
        let bridge = rime::bridge_snapshots(&sync_bridge_dir())?;
        let snaps = rime::store_synced_snapshots(&dir)?;
        let n = rime::store_learned(&dir)?.len() + bridge.len();
        forget("zh")?;
        // Record on-disk snapshot watermarks under words_locked before removing snapshots so a
        // snapshot written since the server last loaded (or in sync-bridge) is never resurrected.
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

/// SebType's own folder, next to Setup's setup.json: sync's server, username and last outcome, and its
/// client.
pub fn sebtype_dir() -> PathBuf {
    appdata("LOCALAPPDATA").join("SebType")
}

/// The Python the installer puts next to the Configurator (Python's embeddable package, sebtype.iss):
/// Windows has none of its own.
pub fn python() -> Command {
    let exe = env::current_exe().unwrap_or_default();
    let mut c = Command::new(exe.with_file_name("python").join("python.exe"));
    c.creation_flags(NO_WINDOW);
    c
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
            if cred.credential_blob.is_null() || len % 2 != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "credential blob is not valid UTF-16",
                ));
            }
            // SAFETY: `credential_blob` points to `len` readable/writable bytes owned by `cred_ptr`.
            let blob = unsafe { std::slice::from_raw_parts_mut(cred.credential_blob, len) };
            let mut words: Vec<u16> = blob
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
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
        let ready = list(&[
            ("en-US", EN_TIP),
            ("zh-Hans-CN", ZH_TIP),
            ("ja", JA_TIP),
        ]);
        assert_eq!(with_text_service(&ready, &all), None);
        assert_eq!(
            with_text_service(
                &list(&[("en-US", US_TIP), ("zh-Hans-CN", ms_pinyin)]),
                &all,
            ),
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
        assert!(args.windows(2).any(|w| w[0] == "-OwnerPid" && w[1] == "1234"));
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
    /// (including `Scheme=wubi86`, `Traditional=true`, `Fuzzy=...`), and `[Japanese] HalfWidthSpace`.
    #[test]
    fn set_candidates_preserves_chinese_settings_and_page_size() {
        let mut ch = rime::Chinese {
            traditional: true,
            full_width_punctuation: false,
            emoji: false,
            page_size: 8,
            scheme: rime::Scheme::Wubi86,
            ..rime::Chinese::default()
        };
        ch.fuzzy[0] = true;
        let ja = mozc::Japanese {
            half_width_space: true,
        };
        let with_zh = conf::set_chinese("", &ch);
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

        // Switching back to Pinyin and turning HalfWidthSpace off keeps all [Candidates] look keys intact.
        ch.scheme = rime::Scheme::Pinyin;
        let back = conf::set_chinese(&combined, &ch);
        let back = conf::set_japanese(&back, &mozc::Japanese::default());
        assert_eq!(conf::chinese(&back), ch);
        assert_eq!(conf::japanese(&back), mozc::Japanese::default());
        assert!(!back.contains("Scheme="));
        assert!(!back.contains("HalfWidthSpace="));
        assert_eq!(conf::value(&back, "Candidates", "FontSize"), Some("16"));
        assert_eq!(conf::value(&back, "Candidates", "Picnic"), Some("1"));
    }
}
