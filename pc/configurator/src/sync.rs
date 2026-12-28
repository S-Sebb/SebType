//! PC sync orchestration (#12, #180, #870) over [`sebtype_client::sync`] and [`crate::sync_client`].
//!
//! Keeps desktop keyring access (Secret Service / Credential Manager), OS scheduling
//! (`platform::schedule`), and live engine reload/redeploy hooks here, while all platform-agnostic
//! sync state, URL validation, and store bridge helpers live in `sebtype-client`.

use crate::{mozc, platform, rime, sync_client};
use sebtype_client::sync::{
    change_schedule, deploy_if_pending, export_chinese_own_snapshots, load_in, locked, locked_in,
    mirror_chinese_pulled_snapshots, read_optional_bytes, recover_pending_ja_merge, save_in,
    schedule_locked_in, seed_bridge_mozc_db,
};
pub use sebtype_client::sync::{normalize_server, Check, Status, Sync};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const KEYRING_SERVICE: &str = "SebType sync";
/// Credential Manager names the entry `<user>.<service>`: setup.ps1 deletes it at uninstall.
const KEYRING_USER: &str = "login";

fn dir() -> PathBuf {
    platform::sebtype_dir()
}

pub fn load() -> Sync {
    load_in(&dir())
}

fn save(s: &Sync) -> io::Result<()> {
    save_in(&dir(), s)
}

/// Runs f with the schedule to itself, across processes: schedule changes (two Configurators may be
/// open), the network trigger's plans, a sync's outcome and setup-ime.sh's uninstall (#377). Each reads
/// sync's state inside it, so none puts back a schedule just turned off.
pub fn schedule_locked<T>(f: impl FnOnce() -> T) -> io::Result<T> {
    schedule_locked_in(&dir(), f)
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

/// Checks a login with one `GET /v1/files` (the lightest request that needs the login), to that
/// address only (no redirects followed).
pub fn check(server: &str, user: &str, password: &str) -> Check {
    let Some(server) = normalize_server(server) else {
        return Check::Unreachable;
    };
    sync_client::check(&sync_client::curl_client_with_max_time(
        &server, user, password, 15,
    ))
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

fn client_for(s: &Sync) -> Result<sync_client::Client<sync_client::CurlTransport>, Failed> {
    let server = normalize_server(&s.server).ok_or(Failed::Offline)?;
    let password = get_password().map_err(|_| Failed::Login)?;
    Ok(sync_client::curl_client(&server, &s.user, &password))
}

fn map_client_err(err: sync_client::ClientError) -> Failed {
    match err {
        sync_client::ClientError::Login => Failed::Login,
        _ => Failed::Offline,
    }
}

/// Runs f with My words to itself: the window's word edits and a sync's pull each read the words and
/// write them back, so one done in the middle of the other would be lost (#272).
pub fn words_locked<T>(f: impl FnOnce() -> T) -> io::Result<T> {
    fs::create_dir_all(dir())?;
    locked_in(&dir().join("words.lock"), f)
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
    if let Err(e) = crate::migrate_learning() {
        eprintln!("learning: {e}");
    }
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
    change_schedule(
        &dir(),
        |s| {
            s.enabled = false;
            s.ever_on = false; // nothing of this PC's is on the server any more
        },
        platform::schedule,
    )
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The client against a real sebtype-sync server, both ways, with a private keyring and sebtype-im,
    /// and Mozc: run by test.sh in a private D-Bus session on a sandbox account, never the desktop's.
    /// Made-up words and a throwaway login only.
    #[test]
    #[ignore]
    #[cfg(target_os = "linux")]
    fn private_server_syncs_both_ways_and_delete_clears_it() {
        use crate::mozc;
        use std::{io::Write, process::Stdio};
        let var = |n: &str| std::env::var(n).unwrap_or_else(|_| panic!("{n} not set"));
        let (server, user, password) = (
            var("SEBTYPE_TEST_SYNC_SERVER"),
            var("SEBTYPE_TEST_SYNC_USER"),
            var("SEBTYPE_TEST_SYNC_PASSWORD"),
        );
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

        assert!(get(&format!("/v1/files/{device}/rime_ice.userdb.txt")).contains("莫福姬"));
        assert!(get(&format!("/v1/files/{device}/mozc_dictionary.txt"))
            .contains("もふてすと\tモフ試験語"));
        assert!(get(&format!("/v1/files/{device}/zh_my_words.userdb.txt"))
            .contains("mopushici\t莫噗试词"));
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

        set_password("made-up-wrong-password").unwrap();
        assert_eq!(run(false).unwrap_err().status, Status::LoginFailed);
        set_password(&password).unwrap();

        set_enabled(false).unwrap();
        assert_eq!(run(false).map(|s| s.status), Ok(Status::LoginFailed));
        assert_eq!(run(true).unwrap().status, Status::Synced);

        assert!(delete_on_server());
        assert_eq!(get("/v1/files").replace(' ', ""), "{\"files\":[]}");
        assert!(!load().enabled && !load().ever_on);
        assert!(fs::read_to_string(zh_dir.join(rime::LEARNED_TSV))
            .unwrap()
            .contains("莫福姬"));
    }

    #[test]
    #[ignore]
    #[cfg(target_os = "linux")]
    fn private_login() {
        let var = |n: &str| std::env::var(n).unwrap_or_else(|_| panic!("{n} not set"));
        set_password(&var("SEBTYPE_TEST_SYNC_PASSWORD")).unwrap();
        save(&Sync {
            enabled: true,
            server: var("SEBTYPE_TEST_SYNC_SERVER"),
            user: var("SEBTYPE_TEST_SYNC_USER"),
            ever_on: true,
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

    #[test]
    fn a_check_tells_a_wrong_password_from_an_unreachable_server() {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/sync-check-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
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
}
