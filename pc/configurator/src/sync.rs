//! Sync with the user's own server (#12, #180, #870), as the phone does (#14): 中文's learned words
//! through Rime's sync folder, its My words (#272) and the Japanese dictionary, using the native Rust
//! sync client ([`crate::sync_client`]). The server and username are kept in SebType's folder
//! (`sync.json`, with the last sync's outcome); the password only in the system's keyring (Secret
//! Service, Credential Manager). The schedule (`platform::schedule`) runs `sebtype-configurator --sync`
//! every half hour, and on Linux the network trigger runs `--network-changed` (`network_changed`).

use crate::{mozc, platform, rime, sync_client};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const KEYRING_SERVICE: &str = "SebType sync";
/// Credential Manager names the entry `<user>.<service>`: setup.ps1 deletes it at uninstall.
const KEYRING_USER: &str = "login";

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    #[default]
    NotYet,
    Synced,
    Offline,
    LoginFailed,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sync {
    pub enabled: bool,
    /// Sync was on at some point since the last delete on the server: Setup then syncs before it deletes
    /// this PC's learned words (setup.ps1, Decisions #2).
    pub ever_on: bool,
    pub server: String,
    pub user: String,
    pub status: Status,
    /// When the last sync went through, in seconds since 1970.
    pub at: i64,
}

fn dir() -> PathBuf {
    platform::sebtype_dir()
}

pub fn load() -> Sync {
    load_in(&dir())
}
fn load_in(dir: &Path) -> Sync {
    fs::read_to_string(dir.join("sync.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save(s: &Sync) -> io::Result<()> {
    save_in(&dir(), s)
}
fn save_in(dir: &Path, s: &Sync) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join("sync.json.new");
    fs::write(&tmp, serde_json::to_string_pretty(s)?)?;
    fs::rename(tmp, dir.join("sync.json"))
}

/// Runs f with the schedule to itself, across processes: schedule changes (two Configurators may be
/// open), the network trigger's plans, a sync's outcome and setup-ime.sh's uninstall (#377). Each reads
/// sync's state inside it, so none puts back a schedule just turned off.
pub fn schedule_locked<T>(f: impl FnOnce() -> T) -> io::Result<T> {
    schedule_locked_in(&dir(), f)
}
fn schedule_locked_in<T>(dir: &Path, f: impl FnOnce() -> T) -> io::Result<T> {
    fs::create_dir_all(dir)?;
    locked_in(&dir.join("schedule.lock"), f)
}

fn change_schedule(
    dir: &Path,
    change: impl FnOnce(&mut Sync),
    schedule: impl FnOnce(bool) -> io::Result<()>,
) -> io::Result<Sync> {
    schedule_locked_in(dir, || {
        let mut s = load_in(dir);
        let before = s.clone();
        change(&mut s);
        if s != before {
            save_in(dir, &s)?;
        }
        schedule(s.enabled)?;
        Ok(s)
    })?
}

/// The network changed (the path unit's --network-changed, #377): plans a sync if sync is on.
#[cfg(target_os = "linux")]
pub fn network_changed() -> io::Result<()> {
    schedule_locked(|| platform::network_changed(load().enabled))?
}

/// Makes the schedule again as this Configurator makes it, so one made by an older version gets what
/// this one adds (the network trigger, #377).
pub fn refresh_schedule() -> io::Result<Sync> {
    change_schedule(&dir(), |_| {}, platform::schedule)
}

fn get_password() -> io::Result<String> {
    platform::get_sync_password(KEYRING_SERVICE, KEYRING_USER)
}

fn set_password(password: &str) -> io::Result<()> {
    platform::set_sync_password(KEYRING_SERVICE, KEYRING_USER, password)
}

/// "host", "host:port/path" or "https://…" as an https URL without a trailing slash, as the phone takes
/// it; plain http only to this PC itself (a server on the same PC, and the tests).
pub fn normalize_server(text: &str) -> Option<String> {
    let t = text.trim();
    let url = if t.contains("://") {
        t.to_string()
    } else {
        format!("https://{t}")
    };
    let url = url.trim_end_matches('/').to_string();
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) || url.contains(['?', '#']) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?;
    // Reject embedded credentials/userinfo (`http://127.0.0.1:80@evil.com` must never look loopback).
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host = if let Some(after_open) = authority.strip_prefix('[') {
        let (v6, tail) = after_open.split_once(']')?;
        if v6.is_empty() || v6.contains(['[', ']']) {
            return None;
        }
        if !tail.is_empty() {
            let port_str = tail.strip_prefix(':')?;
            let port: u16 = port_str.parse().ok()?;
            if port == 0 {
                return None;
            }
        }
        v6
    } else {
        if authority.contains(['[', ']']) {
            return None;
        }
        match authority.split_once(':') {
            Some((h, port_str)) => {
                if h.is_empty() || port_str.contains(':') {
                    return None;
                }
                let port: u16 = port_str.parse().ok()?;
                if port == 0 {
                    return None;
                }
                h
            }
            None => authority,
        }
    };
    let ok = !host.is_empty()
        && match scheme {
            "https" => true,
            "http" => {
                host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
            }
            _ => false,
        };
    ok.then_some(url)
}

/// Saves a login. A first one turns sync on; a changed one keeps sync as it was (as the phone).
pub fn save_login(server: String, user: String, password: &str) -> Result<Sync, String> {
    set_password(password).map_err(|e| e.to_string())?;
    let login = |s: &mut Sync| {
        let first = s.user.is_empty();
        (s.server, s.user, s.status) = (server, user, Status::NotYet);
        if first {
            s.enabled = true;
        }
        s.ever_on |= s.enabled;
    };
    let on = |on| if on { platform::schedule(true) } else { Ok(()) };
    change_schedule(&dir(), login, on).map_err(|e| e.to_string())
}

pub fn set_enabled(on: bool) -> io::Result<Sync> {
    change_schedule(
        &dir(),
        |s| {
            s.enabled = on;
            s.ever_on |= on;
        },
        platform::schedule,
    )
}

enum Failed {
    Login,
    Offline,
}

/// What a connection check found (#452): the address and the login, apart from the last sync's outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Connected,
    LoginFailed,
    Unreachable,
    NotSebType,
    Tls,
}

/// Checks a login with one `GET /v1/files` (the lightest request that needs the login), to that
/// address only (no redirects followed).
pub fn check(server: &str, user: &str, password: &str) -> Check {
    let Some(server) = normalize_server(server) else {
        return Check::Unreachable;
    };
    sync_client::check(&sync_client::Client::new(&server, user, password).with_max_time(15))
}

/// [check] with the saved login; None without one.
pub fn check_saved() -> Option<Check> {
    let s = load();
    if s.user.is_empty() {
        return None;
    }
    Some(match get_password() {
        Ok(password) => check(&s.server, &s.user, &password),
        Err(_) => Check::LoginFailed,
    })
}

fn client_for(s: &Sync) -> Result<sync_client::Client, Failed> {
    let server = normalize_server(&s.server).ok_or(Failed::Offline)?;
    let password = get_password().map_err(|_| Failed::Login)?;
    Ok(sync_client::Client::new(&server, &s.user, &password))
}

fn map_client_err(err: sync_client::ClientError) -> Failed {
    match err {
        sync_client::ClientError::Login => Failed::Login,
        _ => Failed::Offline,
    }
}

/// Runs f holding the lock file at path, which other processes wait for.
fn locked_in<T>(path: &Path, f: impl FnOnce() -> T) -> io::Result<T> {
    locked(fs::File::create(path), f)
}
fn locked<T>(file: io::Result<fs::File>, f: impl FnOnce() -> T) -> io::Result<T> {
    let file = file?;
    file.lock()?;
    Ok(f())
}

/// Runs f with My words to itself: the window's word edits and a sync's pull each read the words and
/// write them back, so one done in the middle of the other would be lost (#272).
pub fn words_locked<T>(f: impl FnOnce() -> T) -> io::Result<T> {
    fs::create_dir_all(dir())?;
    locked_in(&dir().join("words.lock"), f)
}

/// Rime reads My words when it deploys. A pull that changed them leaves the flag file, which only a
/// deploy that went through removes, so a failed deploy or a sync cut off after the pull is retried.
fn deploy_if_pending(flag: &Path, deploy: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    if flag.exists() {
        deploy()?;
        fs::remove_file(flag)?;
    }
    Ok(())
}

fn read_optional_bytes(path: &Path) -> io::Result<Vec<u8>> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Seeds `sync-bridge/mozc/user_dictionary.db` from legacy Mozc's `user_dictionary.db` on the first
/// sync so non-SebType Mozc dictionaries are preserved instead of stamped as deleted on peer devices.
fn seed_bridge_mozc_db(bridge_mozc_db: &Path, legacy_mozc: &Path) -> io::Result<bool> {
    if bridge_mozc_db.exists() {
        return Ok(false);
    }
    let legacy_db = legacy_mozc.join(mozc::DICTIONARIES);
    match fs::read(&legacy_db) {
        Ok(bytes) => {
            crate::write_file(bridge_mozc_db, bytes)?;
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Recovers a Japanese My-words merge if a previous sync pull wrote `bridge_mozc/user_dictionary.db`
/// (and updated `sebtype_sync.py`'s baseline) before committing the merged words into `ja_my_words.tsv`.
/// Performs a 3-way reconciliation against the pre-pull snapshot stored in `pending` so concurrent local
/// additions/deletions made between the interrupted pull and the next sync are preserved too.
fn recover_pending_ja_merge(ja_dir: &Path, bridge_mozc: &Path, pending: &Path) -> io::Result<bool> {
    if !pending.is_file() {
        return Ok(false);
    }
    if bridge_mozc.join("user_dictionary.db").is_file() {
        let pre_text = fs::read_to_string(pending)?;
        let pre_local = mozc::parse_store_words(&pre_text);
        let cur_local = mozc::try_store_words(ja_dir)?;
        let mut merged = mozc::words(bridge_mozc)?;
        // Apply any local additions made since the interrupted pull started.
        for w in &cur_local {
            if !pre_local.iter().any(|p| p.same(w)) && !merged.iter().any(|m| m.same(w)) {
                merged.push(w.clone());
            }
        }
        // Apply any local removals made since the interrupted pull started.
        for p in &pre_local {
            if !cur_local.iter().any(|w| w.same(p)) {
                merged.retain(|m| !m.same(p));
            }
        }
        mozc::save_store_words(ja_dir, &merged)?;
        rime::remove_if_present(pending)?;
        return Ok(true);
    }
    rime::remove_if_present(pending)?;
    Ok(false)
}

/// Mirrors other devices' pulled Chinese learned snapshots (`zh_learned.userdb.txt`,
/// `rime_ice.userdb.txt`, and `wb86_learned.userdb.txt`) from `bridge/sync/<dev>/` into
/// `zh_dir/sync/<dev>/` (`zh_learned.txt`, `rime_ice.userdb.txt`, `wb86_learned.txt`) for
/// `PinyinStore::reload()` and `WubiStore::reload()`. Returns `true` if any file changed.
fn mirror_chinese_pulled_snapshots(bridge: &Path, zh_dir: &Path, own_id: &str) -> io::Result<bool> {
    let mut changed = false;
    let Ok(devs) = fs::read_dir(bridge.join("sync")) else {
        return Ok(false);
    };
    for dev in devs.flatten() {
        let dp = dev.path();
        if !dp.is_dir() {
            continue;
        }
        let dev_name = dp
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if dev_name.is_empty() || dev_name == own_id {
            continue;
        }
        for (src_name, dst_name) in [
            (rime::ZH_LEARNED_SYNC_FILE, rime::ZH_LEARNED_LOCAL_SYNC),
            ("rime_ice.userdb.txt", "rime_ice.userdb.txt"),
            (rime::WUBI_SYNC_FILE, rime::WUBI_LOCAL_SYNC),
        ] {
            let src = dp.join(src_name);
            if src.is_file() {
                if let Ok(bytes) = fs::read(&src) {
                    let dst = zh_dir.join("sync").join(&dev_name).join(dst_name);
                    if crate::write_file(&dst, bytes)? {
                        changed = true;
                    }
                }
            }
        }
    }
    Ok(changed)
}

/// Exports this PC's Pinyin (`zh_learned.tsv` -> `rime_ice.userdb.txt`) and Wubi 86
/// (`wb86_learned.tsv` -> `wb86_learned.userdb.txt`, respecting `wb86_learned.forgotten`)
/// learned snapshots into `own_sync` for upload.
fn export_chinese_own_snapshots(zh_dir: &Path, own_sync: &Path, own_id: &str) -> io::Result<()> {
    let entries = rime::read_store_learned(zh_dir);
    let snap = rime::export_learned_as_rime_userdb(own_id, &entries);
    crate::write_file(&own_sync.join("rime_ice.userdb.txt"), snap)?;

    let wb_entries = rime::read_store_wubi_learned(zh_dir)?;
    let wb_dst = own_sync.join(rime::WUBI_SYNC_FILE);
    if !wb_entries.is_empty()
        || zh_dir.join(rime::WUBI_LEARNED_FORGOTTEN).is_file()
        || wb_dst.is_file()
    {
        let wb_snap = rime::format_wubi_learned_tsv(&wb_entries);
        crate::write_file(&wb_dst, wb_snap)?;
    }
    Ok(())
}

/// One sync on Linux and Windows: other devices' changes come down via `sync-bridge`, SebType's native
/// Chinese (`zh_dir`) and Japanese (`ja_dir`) stores merge them and export this PC's own snapshots in
/// the wire format compatible with v0.3.x+ peers (`rime_ice.userdb.txt`, `wb86_learned.userdb.txt`,
/// `zh_my_words.userdb.txt`, `mozc_dictionary.txt`, `mozc_learned.txt`).
fn sync_with(s: &Sync) -> Result<(), Failed> {
    let zh_dir = platform::zh_dir();
    let ja_dir = platform::ja_dir();
    let bridge = platform::sync_bridge_dir();
    let bridge_mozc = bridge.join("mozc");
    let bridge_mozc_db = bridge_mozc.join("user_dictionary.db");
    let ja_merge_pending = bridge_mozc.join(".pull-merge-pending");
    let legacy_rime = platform::rime_dir();
    let legacy_mozc = platform::mozc_dir();
    let sync_client = client_for(s)?;
    let bridge_phrases = bridge.join(rime::PHRASES);
    let zh_flag = dir().join("rime-deploy-pending");
    let ja_flag = dir().join("ja-reload-pending");
    let (own_id, pulled) = words_locked(|| {
        let own_id = rime::prepare_sync_bridge(&bridge, &zh_dir, &legacy_rime)
            .map_err(|_| Failed::Offline)?;
        fs::create_dir_all(&bridge_mozc).map_err(|_| Failed::Offline)?;
        // Seed mozc_learned.own so pull never pulls back this device's own older records.
        let bridge_own = bridge_mozc.join(mozc::MOZC_LEARNED_OWN);
        if !bridge_own.exists() {
            for candidate in [
                ja_dir.join(mozc::MOZC_LEARNED_OWN),
                legacy_mozc.join(mozc::MOZC_LEARNED_OWN),
            ] {
                if candidate.is_file() {
                    if let Ok(bytes) = fs::read(&candidate) {
                        let _ = crate::write_file(&bridge_own, bytes);
                        break;
                    }
                }
            }
        }
        let mut zh_changed = false;
        let mut ja_changed = recover_pending_ja_merge(&ja_dir, &bridge_mozc, &ja_merge_pending)
            .map_err(|_| Failed::Offline)?;
        // Preserve non-SebType dictionaries from legacy Mozc before writing SebType's own words.
        seed_bridge_mozc_db(&bridge_mozc_db, &legacy_mozc).map_err(|_| Failed::Offline)?;
        let local_zh_words = rime::store_words(&zh_dir);
        rime::save_words(&bridge, &local_zh_words).map_err(|_| Failed::Offline)?;
        if ja_dir.join(mozc::JA_MY_WORDS).exists() || bridge_mozc_db.exists() {
            let local_ja_words = mozc::try_store_words(&ja_dir).map_err(|_| Failed::Offline)?;
            mozc::save_words(&bridge_mozc, &local_ja_words).map_err(|_| Failed::Offline)?;
        }
        let zh_before = fs::read(&bridge_phrases).ok();
        let ja_db_before = fs::read(&bridge_mozc_db).ok();
        // Record pre-pull ja_my_words.tsv before pull can update bridge_mozc_db and its
        // baseline, so a crash or write error before save_store_words completes is recovered on retry.
        let ja_pre_pull =
            read_optional_bytes(&ja_dir.join(mozc::JA_MY_WORDS)).map_err(|_| Failed::Offline)?;
        crate::write_file(&ja_merge_pending, ja_pre_pull).map_err(|_| Failed::Offline)?;
        let pulled = sync_client::pull_rime_dir(&sync_client, &bridge, Some(&bridge_mozc_db))
            .map_err(map_client_err);
        if fs::read(&bridge_phrases).ok() != zh_before {
            let merged_words = rime::words(&bridge);
            rime::save_store_words(&zh_dir, &merged_words).map_err(|_| Failed::Offline)?;
            zh_changed = true;
        }
        if fs::read(&bridge_mozc_db).ok() != ja_db_before {
            let merged_ja = mozc::words(&bridge_mozc).map_err(|_| Failed::Offline)?;
            mozc::save_store_words(&ja_dir, &merged_ja).map_err(|_| Failed::Offline)?;
            ja_changed = true;
        }
        rime::remove_if_present(&ja_merge_pending).map_err(|_| Failed::Offline)?;
        // Mirror other devices' pulled Chinese snapshots (Pinyin and Wubi 86) into zh_dir/sync/<dev>/.
        let mirrored_zh = mirror_chinese_pulled_snapshots(&bridge, &zh_dir, &own_id)
            .map_err(|_| Failed::Offline)?;
        zh_changed |= mirrored_zh;
        // Mirror other devices' pulled Japanese learned snapshots into ja_dir/mozc_learned/<dev>.txt.
        for (fname, bytes) in mozc::others_learned(&bridge_mozc) {
            let dev_name = Path::new(&fname)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy();
            if dev_name.is_empty() || dev_name == own_id.as_str() {
                continue;
            }
            let dst = ja_dir.join("mozc_learned").join(&fname);
            if crate::write_file(&dst, bytes).map_err(|_| Failed::Offline)? {
                ja_changed = true;
            }
        }
        if zh_changed {
            fs::write(&zh_flag, "").map_err(|_| Failed::Offline)?;
        }
        if ja_changed {
            fs::write(&ja_flag, "").map_err(|_| Failed::Offline)?;
        }
        Ok::<_, Failed>((own_id, pulled))
    })
    .map_err(|_| Failed::Offline)??;
    deploy_if_pending(&ja_flag, platform::restart_mozc_when_idle).map_err(|_| Failed::Offline)?;
    deploy_if_pending(&zh_flag, platform::redeploy_rime_when_idle).map_err(|_| Failed::Offline)?;
    pulled?;
    let own_sync = bridge.join("sync").join(&own_id);
    platform::sync_rime(&own_sync).map_err(|_| Failed::Offline)?;
    words_locked(|| {
        let local_zh_words = rime::store_words(&zh_dir);
        rime::save_words(&bridge, &local_zh_words).map_err(|_| Failed::Offline)?;
        export_chinese_own_snapshots(&zh_dir, &own_sync, &own_id).map_err(|_| Failed::Offline)?;

        if ja_dir.join(mozc::JA_MY_WORDS).exists() || bridge_mozc_db.exists() {
            let local_ja_words = mozc::try_store_words(&ja_dir).map_err(|_| Failed::Offline)?;
            mozc::save_words(&bridge_mozc, &local_ja_words).map_err(|_| Failed::Offline)?;
        }
        if let Some(ja_learned_txt) =
            mozc::export_learned_as_mozc_txt(&ja_dir).map_err(|_| Failed::Offline)?
        {
            crate::write_file(&bridge_mozc.join("mozc_learned.txt"), ja_learned_txt)
                .map_err(|_| Failed::Offline)?;
        }
        Ok::<_, Failed>(())
    })
    .map_err(|_| Failed::Offline)??;
    sync_client::push_rime_dir(&sync_client, &bridge, Some(&bridge_mozc_db))
        .map_err(map_client_err)?;
    let bridge_own = bridge_mozc.join(mozc::MOZC_LEARNED_OWN);
    if bridge_own.is_file() {
        if let Ok(bytes) = fs::read(&bridge_own) {
            let _ = crate::write_file(&ja_dir.join(mozc::MOZC_LEARNED_OWN), bytes);
        }
    }
    Ok(())
}

/// One sync at a time, between the window and the schedule.
fn lock() -> io::Result<fs::File> {
    fs::create_dir_all(dir())?;
    let f = fs::File::create(dir().join("sync.lock"))?;
    f.lock()?;
    Ok(f)
}

/// Syncs if sync is on (or, before Setup deletes the learned words, was ever on), and keeps the
/// outcome for the window. Err when a sync was due and didn't go through: Setup then keeps the words
/// (setup.ps1).
pub fn run(before_removal: bool) -> Result<Sync, Sync> {
    let due = |s: &Sync| (s.enabled || before_removal && s.ever_on) && !s.user.is_empty();
    let lock = lock();
    let mut s = load();
    if !due(&s) {
        return Ok(s);
    }
    if lock.is_err() {
        return Err(s);
    }
    // Again with the schedule to itself: an uninstall this waited for has removed sync.json (#401).
    let seen = match schedule_locked(|| due(&load()).then(platform::sync_started)) {
        Ok(None) => return Ok(load()),
        started => started.ok().flatten().unwrap_or_default(),
    };
    let result = sync_with(&s);
    s.status = match result {
        Ok(()) => {
            s.at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64);
            Status::Synced
        }
        Err(Failed::Login) => Status::LoginFailed,
        Err(Failed::Offline) => Status::Offline,
    };
    // Only the outcome: sync may have been turned off, or SebType removed, while this one ran. Not
    // schedule_locked: that would make the lock file again after an uninstall removed it (#401).
    let _ = locked(
        fs::File::options()
            .write(true)
            .open(dir().join("schedule.lock")),
        || {
            let mut now = load();
            if !now.user.is_empty() {
                (now.status, now.at) = (s.status, s.at);
                let _ = save(&now);
            }
            platform::after_sync(seen, now.enabled);
        },
    );
    if s.status == Status::Synced {
        Ok(s)
    } else {
        Err(s)
    }
}

/// Deletes every device's learned words and dictionaries on the server, and turns sync off; the words
/// on this PC stay. False if the server couldn't be reached (nothing deleted, sync stays as it was).
pub fn delete_on_server() -> bool {
    let Ok(_lock) = lock() else { return false };
    let s = load();
    let Ok(client) = client_for(&s) else {
        return false;
    };
    if s.user.is_empty() || client.delete_all().is_err() {
        return false;
    }
    drop(_lock);
    let Ok(mut s) = set_enabled(false) else {
        return false;
    };
    s.ever_on = false; // nothing of this PC's is on the server any more
    save(&s).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, process::Stdio};

    #[test]
    fn server_addresses_are_https_except_to_this_pc() {
        let n = |t: &str| normalize_server(t);
        assert_eq!(
            n(" sync.example.com/ ").as_deref(),
            Some("https://sync.example.com")
        );
        assert_eq!(
            n("sync.example.com:8443/sebtype").as_deref(),
            Some("https://sync.example.com:8443/sebtype")
        );
        assert_eq!(
            n("http://127.0.0.1:8740").as_deref(),
            Some("http://127.0.0.1:8740")
        );
        assert_eq!(n("http://[::1]:8740").as_deref(), Some("http://[::1]:8740"));
        assert_eq!(
            n("http://LOCALHOST:8740").as_deref(),
            Some("http://LOCALHOST:8740")
        );
        for bad in [
            "http://sync.example.com",
            "http://127.0.0.1:80@evil.com",
            "http://localhost@evil.com",
            "http://[::1]@evil.com",
            "https://user:pass@sync.example.com",
            "http://127.0.0.1:0",
            "http://127.0.0.1:99999",
            "http://127.0.0.1:80:80",
            "http://127.0.0.1?@evil.com",
            "http://127.0.0.1#frag",
            "ftp://x",
            "",
            "https://",
            "a b",
        ] {
            assert_eq!(n(bad), None, "{bad:?}");
        }
    }

    /// The client against a real sebtype_sync.py server, both ways, with a private keyring and sebtype-im,
    /// and Mozc: run by test.sh in a private D-Bus session on a sandbox account, never the desktop's.
    /// Made-up words and a throwaway login only.
    #[test]
    #[ignore]
    #[cfg(target_os = "linux")]
    fn private_server_syncs_both_ways_and_delete_clears_it() {
        use crate::mozc;
        let var = |n: &str| std::env::var(n).unwrap_or_else(|_| panic!("{n} not set"));
        let (server, user, password) = (
            var("SEBTYPE_TEST_SYNC_SERVER"),
            var("SEBTYPE_TEST_SYNC_USER"),
            var("SEBTYPE_TEST_SYNC_PASSWORD"),
        );
        // The server as another device sees it; the login goes to curl on stdin, never on a command line.
        let http = |method: &str, path: &str, body: &str| {
            let mut c = std::process::Command::new("curl")
                .args(["-sSf", "-K", "-", "-X", method, "--data-binary", body])
                .arg(format!("{server}{path}"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stdin = c.stdin.take().unwrap();
            writeln!(stdin, "user = \"{user}:{password}\"").unwrap();
            drop(stdin);
            let out = c.wait_with_output().unwrap();
            assert!(out.status.success(), "{method} {path}");
            String::from_utf8(out.stdout).unwrap()
        };
        let get = |path: &str| http("GET", path, "");

        let zh_dir = platform::zh_dir();
        let device = rime::ensure_installation_id(&zh_dir, Some(&platform::rime_dir())).unwrap();
        let snapshot = |device: &str, line: &str| {
            format!(
                "# Rime user dictionary\n#@/db_name\trime_ice\n#@/db_type\tuserdb\n#@/rime_version\t1.16.1\n\
                 #@/tick\t3\n#@/user_id\t{device}\n{line}\n"
            )
        };

        // A word this PC learned in SebType's PinyinStore (`zh_learned.tsv`).
        let pc_entry = rime::LearnedEntry {
            code: "mo fu ji".into(),
            text: "莫福姬".into(),
            commits: 3,
            last_time: rime::EARLIEST_TIME + 3,
            deleted: false,
        };
        crate::write_file(
            &zh_dir.join(rime::LEARNED_TSV),
            rime::format_learned_tsv(&[pc_entry]),
        )
        .unwrap();
        let ja_dir = platform::ja_dir();
        let pc_ja = mozc::Word {
            reading: "もふてすと".into(),
            word: "モフ試験語".into(),
            pos: 0,
            ..Default::default()
        };
        mozc::save_store_words(&ja_dir, &[pc_ja]).unwrap();
        let pc_zh = rime::Word {
            word: "莫噗试词".into(),
            pinyin: "mopushici".into(),
            ..Default::default()
        };
        rime::save_store_words(&zh_dir, &[pc_zh]).unwrap();

        // Another device's words on the server.
        http("DELETE", "/v1/files", "");
        http(
            "PUT",
            "/v1/files/sebtype-test-phone/rime_ice.userdb.txt",
            &snapshot("sebtype-test-phone", "pu lu mo \t普噜莫\tc=2 d=1 t=3"),
        );
        http(
            "PUT",
            "/v1/files/sebtype-test-phone/mozc_dictionary.txt",
            "ぷるもて\tプルモ試験語\t名詞\n",
        );
        http(
            "PUT",
            "/v1/files/sebtype-test-phone/zh_my_words.userdb.txt",
            "pulumoci\t普噜莫词\t名詞\t\t1000\n",
        );

        set_password(&password).unwrap();
        let on = Sync {
            enabled: true,
            server: server.clone(),
            user: user.clone(),
            ever_on: true,
            ..Sync::default()
        };
        save(&on).unwrap();
        assert_eq!(run(false).unwrap().status, Status::Synced);

        // A word on the PC reaches the server.
        assert!(get(&format!("/v1/files/{device}/rime_ice.userdb.txt")).contains("莫福姬"));
        assert!(get(&format!("/v1/files/{device}/mozc_dictionary.txt"))
            .contains("もふてすと\tモフ試験語"));
        assert!(get(&format!("/v1/files/{device}/zh_my_words.userdb.txt"))
            .contains("mopushici\t莫噗试词"));
        // A word from another device reaches SebType's PinyinStore sync dir and Mozc.
        let phone_snap = zh_dir.join("sync/sebtype-test-phone/rime_ice.userdb.txt");
        assert!(
            fs::read_to_string(&phone_snap).unwrap().contains("普噜莫"),
            "PinyinStore got the phone's learned word"
        );
        assert!(
            mozc::store_words(&ja_dir)
                .iter()
                .any(|w| w.word == "プルモ試験語"),
            "Japanese My words got the phone's word (#273)"
        );
        assert!(
            rime::store_words(&zh_dir)
                .iter()
                .any(|w| w.word == "普噜莫词"),
            "Chinese My words got the phone's word (#272)"
        );

        // A wrong password is the status line's, and touches nothing.
        set_password("made-up-wrong-password").unwrap();
        assert_eq!(run(false).unwrap_err().status, Status::LoginFailed);
        set_password(&password).unwrap();

        // Turned off, the schedule's sync does nothing; Setup's, before it deletes learned words, still
        // syncs, since sync was on.
        set_enabled(false).unwrap();
        assert_eq!(run(false).map(|s| s.status), Ok(Status::LoginFailed));
        assert_eq!(run(true).unwrap().status, Status::Synced);

        // Delete clears the server and turns sync off; the PC's words stay.
        assert!(delete_on_server());
        assert_eq!(get("/v1/files").replace(' ', ""), "{\"files\":[]}");
        assert!(!load().enabled && !load().ever_on);
        assert!(fs::read_to_string(zh_dir.join(rime::LEARNED_TSV))
            .unwrap()
            .contains("莫福姬"));
    }

    /// The login for pc/linux/test-learned-sync.py's `--sync`s (#409), from the same variables, in the private
    /// keyring of test.sh's sandbox; sync.json as a login saves it, without the schedule (no systemd there).
    #[test]
    #[ignore]
    #[cfg(target_os = "linux")]
    fn private_login() {
        let var = |n: &str| std::env::var(n).unwrap_or_else(|_| panic!("{n} not set"));
        set_password(&var("SEBTYPE_TEST_SYNC_PASSWORD")).unwrap();
        save(&Sync {
            enabled: true,
            ever_on: true,
            server: var("SEBTYPE_TEST_SYNC_SERVER"),
            user: var("SEBTYPE_TEST_SYNC_USER"),
            ..Sync::default()
        })
        .unwrap();
    }

    /// Setup deletes learned words only when this says nothing is left unsynced (#271): a due sync that
    /// doesn't go through is an error, and a sync that was never on is not. A private profile, a server
    /// nobody listens on, and no keyring to read: never the account's own login.
    #[test]
    fn a_due_sync_that_fails_is_an_error() {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../target/test-tmp/sync-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        for var in [
            "LOCALAPPDATA",
            "APPDATA",
            "USERPROFILE",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
        ] {
            std::env::set_var(var, &d);
        }
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);

        let never_on = Sync {
            server,
            user: "made-up".into(),
            ..Sync::default()
        };
        save(&never_on).unwrap();
        assert!(run(true).is_ok(), "never on: nothing to sync");

        save(&Sync {
            ever_on: true,
            ..never_on.clone()
        })
        .unwrap();
        assert!(
            run(false).is_ok(),
            "off: the schedule's sync has nothing to do"
        );
        let failed = run(true).unwrap_err();
        assert_ne!(failed.status, Status::Synced);
        assert_eq!(load().status, failed.status, "kept for the window");

        save(&Sync {
            enabled: true,
            ..never_on
        })
        .unwrap();
        assert!(run(false).is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    /// The connection check (#452) with the native Rust client against a real `sebtype-sync` server
    /// on a free local port and a made-up login (runs on both Linux and Windows with zero Python).
    #[test]
    fn a_check_tells_a_wrong_password_from_an_unreachable_server() {
        let d = temp("check");
        sebtype_sync::add_user(&d, "alice", "made-up-pass").unwrap();
        let mut opts = sebtype_sync::ServerOptions::new(d.clone());
        opts.port = 0;
        opts.auth_fail_delay = std::time::Duration::ZERO;
        opts.quiet = true;
        let server = sebtype_sync::ServerHandle::start(opts).unwrap();
        let port = server.port();
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = closed.local_addr().unwrap().port();
        drop(closed);
        let run_check = |port: u16, password: &str| {
            check(&format!("http://127.0.0.1:{port}"), "alice", password)
        };
        let results = (
            run_check(port, "made-up-pass"),
            run_check(port, "wrong-pass"),
            run_check(closed_port, "made-up-pass"),
        );
        server.shutdown();
        assert_eq!(
            results,
            (Check::Connected, Check::LoginFailed, Check::Unreachable)
        );
        fs::remove_dir_all(&d).unwrap();
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// A pull that changed My words deploys Rime until a deploy goes through (#272).
    #[test]
    fn a_pending_deploy_stays_until_one_goes_through() {
        let d = temp("deploy");
        let flag = d.join("rime-deploy-pending");
        let mut deploys = 0;
        deploy_if_pending(&flag, || {
            deploys += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(deploys, 0, "nothing pending");
        fs::write(&flag, "").unwrap();
        assert!(deploy_if_pending(&flag, || Err(io::Error::other("made up"))).is_err());
        assert!(flag.exists(), "a failed deploy is tried again");
        deploy_if_pending(&flag, || Ok(())).unwrap();
        assert!(!flag.exists());
        fs::remove_dir_all(&d).unwrap();
    }

    /// The startup refresh of one Configurator, slow to make the schedule, and sync turned off in another
    /// meanwhile: the schedule ends off (#377). The refresh runs in a second process, this test's own
    /// executable running slow_refresh_in_another_process.
    #[test]
    fn a_refresh_in_another_configurator_cant_bring_back_a_schedule_turned_off() {
        let d = temp("schedule");
        let on = Sync {
            enabled: true,
            ..Default::default()
        };
        save_in(&d, &on).unwrap();
        let mut other = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "sync::tests::slow_refresh_in_another_process",
            ])
            .env("SEBTYPE_TEST_SCHEDULE_DIR", &d)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !d.join("refreshing").exists() {
            assert!(
                std::time::Instant::now() < end,
                "the other process never refreshed"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let off = change_schedule(&d, |s| s.enabled = false, |on| made(&d, on)).unwrap();
        assert!(other.wait().unwrap().success());
        assert!(!off.enabled);
        assert_eq!(
            fs::read_to_string(d.join("made")).unwrap(),
            "true\nfalse\n",
            "the schedule ends off"
        );
        fs::remove_dir_all(&d).unwrap();
    }

    fn made(d: &Path, on: bool) -> io::Result<()> {
        let mut f = fs::File::options()
            .create(true)
            .append(true)
            .open(d.join("made"))?;
        writeln!(f, "{on}")
    }

    #[test]
    #[ignore]
    fn slow_refresh_in_another_process() {
        let d = PathBuf::from(std::env::var_os("SEBTYPE_TEST_SCHEDULE_DIR").unwrap());
        change_schedule(
            &d,
            |_| {},
            |on| {
                fs::write(d.join("refreshing"), "")?;
                std::thread::sleep(std::time::Duration::from_millis(500));
                made(&d, on)
            },
        )
        .unwrap();
    }

    /// A word edit waits for a pull that holds the words, and the other way round (#272).
    #[test]
    fn word_edits_wait_for_each_other() {
        let d = temp("words-lock");
        let lock = d.join("words.lock");
        let (held, release) = (
            std::sync::mpsc::channel::<()>(),
            std::sync::mpsc::channel::<()>(),
        );
        let path = lock.clone();
        let holder = std::thread::spawn(move || {
            locked_in(&path, || {
                held.0.send(()).unwrap();
                release.1.recv().unwrap();
                std::time::Instant::now()
            })
            .unwrap()
        });
        held.1.recv().unwrap();
        let waiter = std::thread::spawn(move || locked_in(&lock, std::time::Instant::now).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(200));
        release.0.send(()).unwrap();
        let released = holder.join().unwrap();
        assert!(
            waiter.join().unwrap() >= released,
            "ran only after the release"
        );
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn interrupted_ja_pull_recovers_merged_words_and_preserves_local_edits() {
        let d = temp("ja-pull-recover");
        let ja_dir = d.join("ja");
        let bridge_mozc = d.join("bridge/mozc");
        let pending = bridge_mozc.join(".pull-merge-pending");
        fs::create_dir_all(&ja_dir).unwrap();
        fs::create_dir_all(&bridge_mozc).unwrap();

        let word = |r: &str, w: &str| mozc::Word {
            reading: r.into(),
            word: w.into(),
            pos: 0,
            ..Default::default()
        };
        // Pre-pull local state: [keep, removed_locally]
        let pre = vec![word("きーぷ", "維持"), word("けす", "削除予定")];
        mozc::save_store_words(&ja_dir, &pre).unwrap();
        let pre_bytes = fs::read(ja_dir.join(mozc::JA_MY_WORDS)).unwrap();
        fs::write(&pending, &pre_bytes).unwrap();

        // Interrupted pull wrote merged bridge DB containing peer word "ぴあ" alongside pre-pull words,
        // before committing back to ja_my_words.tsv.
        let bridge_merged = vec![
            word("きーぷ", "維持"),
            word("けす", "削除予定"),
            word("ぴあ", "端末語"),
        ];
        mozc::save_words(&bridge_mozc, &bridge_merged).unwrap();

        // Before the next sync retries, the user deleted "けす" and added "ろーかる" locally.
        let after_local_edit = vec![word("きーぷ", "維持"), word("ろーかる", "現地語")];
        mozc::save_store_words(&ja_dir, &after_local_edit).unwrap();

        assert!(recover_pending_ja_merge(&ja_dir, &bridge_mozc, &pending).unwrap());
        assert!(!pending.exists(), "pending marker cleared after recovery");
        assert_eq!(
            mozc::store_words(&ja_dir),
            vec![
                word("きーぷ", "維持"),
                word("ぴあ", "端末語"),
                word("ろーかる", "現地語")
            ],
            "peer word recovered, local deletion respected, local addition preserved"
        );
        // Second call is a no-op once marker is cleared.
        assert!(!recover_pending_ja_merge(&ja_dir, &bridge_mozc, &pending).unwrap());

        // Fail-closed: corrupt/unreadable ja_my_words.tsv must error without clearing pending marker.
        fs::write(&pending, &pre_bytes).unwrap();
        fs::write(ja_dir.join(mozc::JA_MY_WORDS), [0xffu8, 0xfe]).unwrap();
        assert!(recover_pending_ja_merge(&ja_dir, &bridge_mozc, &pending).is_err());
        assert!(pending.is_file(), "pending marker preserved on read error");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn seed_bridge_mozc_db_preserves_non_sebtype_dictionaries() {
        let d = temp("ja-seed-bridge");
        let legacy_mozc = d.join("legacy-mozc");
        let bridge_mozc = d.join("bridge/mozc");
        let bridge_db = bridge_mozc.join(mozc::DICTIONARIES);
        fs::create_dir_all(&legacy_mozc).unwrap();
        fs::create_dir_all(&bridge_mozc).unwrap();

        // Build legacy user_dictionary.db with a non-SebType dictionary ("Custom") + a "SebType" dict.
        let mut custom_entry = crate::proto::bytes_field(1, "ねこ".as_bytes());
        custom_entry.extend(crate::proto::bytes_field(2, "猫".as_bytes()));
        custom_entry.extend(crate::proto::varint_field(5, 1));
        let mut custom_dict = crate::proto::varint_field(1, 77);
        custom_dict.extend(crate::proto::bytes_field(3, "Custom".as_bytes()));
        custom_dict.extend(crate::proto::bytes_field(4, &custom_entry));

        let mut seb_entry = crate::proto::bytes_field(1, "ふるい".as_bytes());
        seb_entry.extend(crate::proto::bytes_field(2, "古い".as_bytes()));
        seb_entry.extend(crate::proto::varint_field(5, 1));
        let mut seb_dict = crate::proto::varint_field(1, 88);
        seb_dict.extend(crate::proto::bytes_field(3, "SebType".as_bytes()));
        seb_dict.extend(crate::proto::bytes_field(4, &seb_entry));

        let mut storage = crate::proto::varint_field(1, 1);
        storage.extend(crate::proto::bytes_field(2, &custom_dict));
        storage.extend(crate::proto::bytes_field(2, &seb_dict));
        fs::write(legacy_mozc.join(mozc::DICTIONARIES), &storage).unwrap();

        // First sync seeds bridge_db from legacy_mozc, then save_words writes SebType's words while
        // preserving the non-SebType "Custom" dictionary verbatim.
        assert!(seed_bridge_mozc_db(&bridge_db, &legacy_mozc).unwrap());
        let new_words = vec![mozc::Word {
            reading: "あたらしい".into(),
            word: "新しい".into(),
            pos: 0,
            ..Default::default()
        }];
        mozc::save_words(&bridge_mozc, &new_words).unwrap();

        let out_bytes = fs::read(&bridge_db).unwrap();
        let dicts: Vec<_> = crate::proto::fields(&out_bytes)
            .unwrap()
            .into_iter()
            .filter(|f| f.number == 2)
            .collect();
        assert_eq!(dicts.len(), 2, "Custom + SebType dictionaries both present");
        let has_custom = dicts.iter().any(|d_field| {
            let inner = crate::proto::fields(d_field.bytes).unwrap();
            inner.iter().any(|g| g.number == 3 && g.bytes == b"Custom")
                && inner.iter().any(|g| {
                    g.number == 4
                        && crate::proto::fields(g.bytes)
                            .unwrap()
                            .iter()
                            .any(|e| e.number == 2 && e.bytes == "猫".as_bytes())
                })
        });
        assert!(
            has_custom,
            "non-SebType Custom dictionary must be preserved"
        );
        assert_eq!(mozc::words(&bridge_mozc).unwrap(), new_words);

        // Subsequent syncs must NOT overwrite the existing bridge_db with legacy data.
        assert!(!seed_bridge_mozc_db(&bridge_db, &legacy_mozc).unwrap());
        assert_eq!(mozc::words(&bridge_mozc).unwrap(), new_words);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn wubi_learned_sync_round_trip_and_forget_watermark() {
        let d = temp("wubi-sync");
        let server_dir = d.join("server");
        sebtype_sync::add_user(&server_dir, "alice", "made-up-pass").unwrap();
        let mut opts = sebtype_sync::ServerOptions::new(server_dir);
        opts.port = 0;
        opts.auth_fail_delay = std::time::Duration::ZERO;
        opts.quiet = true;
        let server = sebtype_sync::ServerHandle::start(opts).unwrap();
        let client = sync_client::Client::new(&server.url(), "alice", "made-up-pass");

        // PC A has Wubi learned words (one before and one after a forget watermark).
        let pc_a_zh = d.join("pc-a/chinese");
        let pc_a_bridge = d.join("pc-a/bridge");
        fs::create_dir_all(pc_a_bridge.join("sync/pc-a")).unwrap();
        fs::write(
            pc_a_bridge.join("installation.yaml"),
            "installation_id: \"pc-a\"\n",
        )
        .unwrap();
        let old_entry = rime::LearnedEntry {
            code: "aaaa".into(),
            text: "旧五笔词".into(),
            commits: 2,
            last_time: rime::EARLIEST_TIME + 10,
            deleted: false,
        };
        let new_entry = rime::LearnedEntry {
            code: "ggll".into(),
            text: "新五笔词".into(),
            commits: 3,
            last_time: rime::EARLIEST_TIME + 100,
            deleted: false,
        };
        crate::write_file(
            &pc_a_zh.join(rime::WUBI_LEARNED_TSV),
            rime::format_wubi_learned_tsv(&[old_entry, new_entry.clone()]),
        )
        .unwrap();
        crate::write_file(
            &pc_a_zh.join(rime::WUBI_LEARNED_FORGOTTEN),
            format!("{}\n", rime::EARLIEST_TIME + 50),
        )
        .unwrap();

        export_chinese_own_snapshots(&pc_a_zh, &pc_a_bridge.join("sync/pc-a"), "pc-a").unwrap();
        let pushed = sync_client::push_rime_dir(&client, &pc_a_bridge, None).unwrap();
        assert!(pushed >= 2, "expected rime_ice + wb86_learned push");

        // Server received wb86_learned.userdb.txt with only the post-watermark entry.
        let uploaded = String::from_utf8(
            client
                .request("GET", "/v1/files/pc-a/wb86_learned.userdb.txt", None)
                .unwrap(),
        )
        .unwrap();
        assert!(uploaded.contains("新五笔词"), "{uploaded}");
        assert!(!uploaded.contains("旧五笔词"), "{uploaded}");

        // PC B pulls from the server and mirrors pc-a's wb86_learned.userdb.txt to sync/pc-a/wb86_learned.txt.
        let pc_b_zh = d.join("pc-b/chinese");
        let pc_b_bridge = d.join("pc-b/bridge");
        fs::create_dir_all(pc_b_bridge.join("sync/pc-b")).unwrap();
        fs::write(
            pc_b_bridge.join("installation.yaml"),
            "installation_id: \"pc-b\"\n",
        )
        .unwrap();
        sync_client::pull_rime_dir(&client, &pc_b_bridge, None).unwrap();
        assert!(mirror_chinese_pulled_snapshots(&pc_b_bridge, &pc_b_zh, "pc-b").unwrap());
        let mirrored =
            fs::read_to_string(pc_b_zh.join("sync/pc-a").join(rime::WUBI_LOCAL_SYNC)).unwrap();
        assert_eq!(rime::parse_learned_tsv(&mirrored), vec![new_entry]);
        // Second mirror with no new changes reports false (no redundant deploy).
        assert!(!mirror_chinese_pulled_snapshots(&pc_b_bridge, &pc_b_zh, "pc-b").unwrap());

        // PC B never used Wubi locally: exporting does not create an empty wb86_learned.userdb.txt.
        export_chinese_own_snapshots(&pc_b_zh, &pc_b_bridge.join("sync/pc-b"), "pc-b").unwrap();
        assert!(!pc_b_bridge
            .join("sync/pc-b")
            .join(rime::WUBI_SYNC_FILE)
            .exists());

        // After PC A forgets Wubi, exporting writes an empty wb86_learned.userdb.txt to clear server state.
        fs::remove_file(pc_a_zh.join(rime::WUBI_LEARNED_TSV)).unwrap();
        export_chinese_own_snapshots(&pc_a_zh, &pc_a_bridge.join("sync/pc-a"), "pc-a").unwrap();
        sync_client::push_rime_dir(&client, &pc_a_bridge, None).unwrap();
        let cleared = String::from_utf8(
            client
                .request("GET", "/v1/files/pc-a/wb86_learned.userdb.txt", None)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(cleared, "# SebType wb86_learned 1\n");

        // Unreadable wb86_learned.forgotten or wb86_learned.tsv aborts export instead of
        // uploading forgotten words or overwriting an existing snapshot with empty data.
        let bad_dir = d.join("bad-wubi/chinese");
        let bad_sync = d.join("bad-wubi/sync");
        fs::create_dir_all(&bad_dir).unwrap();
        fs::create_dir_all(&bad_sync).unwrap();
        let existing_snap = "# SebType wb86_learned 1\nggll\t保留词\t2\t1700000200\t0\n";
        fs::write(bad_sync.join(rime::WUBI_SYNC_FILE), existing_snap).unwrap();
        fs::write(bad_dir.join(rime::WUBI_LEARNED_FORGOTTEN), [0xff, 0xfe]).unwrap();
        assert!(export_chinese_own_snapshots(&bad_dir, &bad_sync, "bad").is_err());
        assert_eq!(
            fs::read_to_string(bad_sync.join(rime::WUBI_SYNC_FILE)).unwrap(),
            existing_snap
        );
        fs::remove_file(bad_dir.join(rime::WUBI_LEARNED_FORGOTTEN)).unwrap();
        fs::write(bad_dir.join(rime::WUBI_LEARNED_TSV), [0xff, 0xfe]).unwrap();
        assert!(export_chinese_own_snapshots(&bad_dir, &bad_sync, "bad").is_err());
        assert_eq!(
            fs::read_to_string(bad_sync.join(rime::WUBI_SYNC_FILE)).unwrap(),
            existing_snap
        );

        server.shutdown();
        fs::remove_dir_all(&d).unwrap();
    }
}
