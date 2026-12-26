//! Platform-agnostic sync state, server URL normalization, file locking, and bridge store helpers
//! (#12, #180, #272, #273, #377, #409, #452, #870, #923).

use crate::{mozc, rime};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    #[default]
    NotYet,
    Synced,
    Offline,
    LoginFailed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sync {
    pub enabled: bool,
    /// Sync was on at some point since the last delete on the server: Setup then syncs before it deletes
    /// this device's learned words (setup.ps1, Decisions #2).
    pub ever_on: bool,
    pub server: String,
    pub user: String,
    pub status: Status,
    /// When the last sync went through, in seconds since 1970.
    pub at: i64,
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

pub fn load_in(dir: &Path) -> Sync {
    fs::read_to_string(dir.join("sync.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_in(dir: &Path, s: &Sync) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join("sync.json.new");
    fs::write(&tmp, serde_json::to_string_pretty(s)?)?;
    fs::rename(tmp, dir.join("sync.json"))
}

/// Runs `f` holding the lock file at `path`, which other processes wait for.
pub fn locked_in<T>(path: &Path, f: impl FnOnce() -> T) -> io::Result<T> {
    locked(fs::File::create(path), f)
}

pub fn locked<T>(file: io::Result<fs::File>, f: impl FnOnce() -> T) -> io::Result<T> {
    let file = file?;
    file.lock()?;
    Ok(f())
}

/// Runs `f` with `schedule.lock` inside `dir` held across processes (#377).
pub fn schedule_locked_in<T>(dir: &Path, f: impl FnOnce() -> T) -> io::Result<T> {
    fs::create_dir_all(dir)?;
    locked_in(&dir.join("schedule.lock"), f)
}

pub fn change_schedule(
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

/// `"host"`, `"host:port/path"` or `"https://…"` as an `https` URL without a trailing slash, as the
/// phone takes it; plain `http` only to loopback (`localhost`, `127.0.0.1`, `[::1]`).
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

/// Android-strict variant of [`normalize_server`]: requires `https://` (no cleartext loopback).
pub fn normalize_server_https_only(text: &str) -> Option<String> {
    normalize_server(text).filter(|u| u.starts_with("https://"))
}

/// Runs `deploy` if `flag` exists and removes `flag` only after `deploy` succeeds, so a failed
/// deploy or an interrupted sync is retried.
pub fn deploy_if_pending(flag: &Path, deploy: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    if flag.exists() {
        deploy()?;
        fs::remove_file(flag)?;
    }
    Ok(())
}

pub fn read_optional_bytes(path: &Path) -> io::Result<Vec<u8>> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Seeds `sync-bridge/mozc/user_dictionary.db` from legacy Mozc's `user_dictionary.db` on the first
/// sync so non-SebType Mozc dictionaries are preserved instead of stamped as deleted on peer devices.
pub fn seed_bridge_mozc_db(bridge_mozc_db: &Path, legacy_mozc: &Path) -> io::Result<bool> {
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
/// (and updated its baseline) before committing the merged words into `ja_my_words.tsv`.
/// Performs a 3-way reconciliation against the pre-pull snapshot stored in `pending` so concurrent
/// local additions/deletions made between the interrupted pull and the next sync are preserved too.
pub fn recover_pending_ja_merge(
    ja_dir: &Path,
    bridge_mozc: &Path,
    pending: &Path,
) -> io::Result<bool> {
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
pub fn mirror_chinese_pulled_snapshots(
    bridge: &Path,
    zh_dir: &Path,
    own_id: &str,
) -> io::Result<bool> {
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

/// Exports this device's Pinyin (`zh_learned.tsv` -> `rime_ice.userdb.txt`) and Wubi 86
/// (`wb86_learned.tsv` -> `wb86_learned.userdb.txt`, respecting `wb86_learned.forgotten`)
/// learned snapshots into `own_sync` for upload.
pub fn export_chinese_own_snapshots(
    zh_dir: &Path,
    own_sync: &Path,
    own_id: &str,
) -> io::Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, path::PathBuf, process::Stdio};

    fn temp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/client-sync-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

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
    /// meanwhile: the schedule ends off (#377).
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
        let pre = vec![word("きーぷ", "維持"), word("けす", "削除予定")];
        mozc::save_store_words(&ja_dir, &pre).unwrap();
        let pre_bytes = fs::read(ja_dir.join(mozc::JA_MY_WORDS)).unwrap();
        fs::write(&pending, &pre_bytes).unwrap();

        let bridge_merged = vec![
            word("きーぷ", "維持"),
            word("けす", "削除予定"),
            word("ぴあ", "端末語"),
        ];
        mozc::save_words(&bridge_mozc, &bridge_merged).unwrap();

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
        assert!(!recover_pending_ja_merge(&ja_dir, &bridge_mozc, &pending).unwrap());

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

        assert!(!seed_bridge_mozc_db(&bridge_db, &legacy_mozc).unwrap());
        assert_eq!(mozc::words(&bridge_mozc).unwrap(), new_words);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn wubi_learned_sync_round_trip_and_forget_watermark() {
        let d = temp("wubi-sync");
        let transport = crate::sync_client::test_support::MemoryTransport::new();
        let client = crate::sync_client::Client::with_transport(transport);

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
        let pushed = crate::sync_client::push_rime_dir(&client, &pc_a_bridge, None).unwrap();
        assert!(pushed >= 2, "expected rime_ice + wb86_learned push");

        let uploaded = String::from_utf8(
            client
                .request("GET", "/v1/files/pc-a/wb86_learned.userdb.txt", None)
                .unwrap(),
        )
        .unwrap();
        assert!(uploaded.contains("新五笔词"), "{uploaded}");
        assert!(!uploaded.contains("旧五笔词"), "{uploaded}");

        let pc_b_zh = d.join("pc-b/chinese");
        let pc_b_bridge = d.join("pc-b/bridge");
        fs::create_dir_all(pc_b_bridge.join("sync/pc-b")).unwrap();
        fs::write(
            pc_b_bridge.join("installation.yaml"),
            "installation_id: \"pc-b\"\n",
        )
        .unwrap();
        crate::sync_client::pull_rime_dir(&client, &pc_b_bridge, None).unwrap();
        assert!(mirror_chinese_pulled_snapshots(&pc_b_bridge, &pc_b_zh, "pc-b").unwrap());
        let mirrored =
            fs::read_to_string(pc_b_zh.join("sync/pc-a").join(rime::WUBI_LOCAL_SYNC)).unwrap();
        assert_eq!(rime::parse_learned_tsv(&mirrored), vec![new_entry]);
        assert!(!mirror_chinese_pulled_snapshots(&pc_b_bridge, &pc_b_zh, "pc-b").unwrap());

        export_chinese_own_snapshots(&pc_b_zh, &pc_b_bridge.join("sync/pc-b"), "pc-b").unwrap();
        assert!(!pc_b_bridge
            .join("sync/pc-b")
            .join(rime::WUBI_SYNC_FILE)
            .exists());

        fs::remove_file(pc_a_zh.join(rime::WUBI_LEARNED_TSV)).unwrap();
        export_chinese_own_snapshots(&pc_a_zh, &pc_a_bridge.join("sync/pc-a"), "pc-a").unwrap();
        crate::sync_client::push_rime_dir(&client, &pc_a_bridge, None).unwrap();
        let cleared = String::from_utf8(
            client
                .request("GET", "/v1/files/pc-a/wb86_learned.userdb.txt", None)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(cleared, "# SebType wb86_learned 1\n");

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

        fs::remove_dir_all(&d).unwrap();
    }
}
