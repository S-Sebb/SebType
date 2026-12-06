//! An older Configurator's learning off (#374), which hid the learned words: rime-ice's enable_user_dict
//! and Mozc's NO_HISTORY. It moves to sebtype.conf, and the engines read their settings again.

use crate::{conf, leveldb, mozc, rime, write_file};
use std::{collections::BTreeMap, fs, io, path::Path};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Engine {
    Rime,
    Mozc,
}
const ENGINES: [(Engine, &str); 2] = [(Engine::Rime, "rime"), (Engine::Mozc, "mozc")];

/// Learning off as an older Configurator left it. Rime's line has SebType's comment; Mozc's NO_HISTORY has
/// no mark, so it counts as SebType's when Rime's agrees, or with no Rime folder for the old switch to have
/// written to (it wrote both where it could). Otherwise it is the person's own, from Mozc's own tool.
pub fn old_learning_off(rime_dir: &Path, mozc_dir: &Path) -> bool {
    rime::old_learning_off(rime_dir) || old_mozc(rime_dir, mozc_dir)
}
fn old_mozc(rime_dir: &Path, mozc_dir: &Path) -> bool {
    mozc::old_learning_off(mozc_dir) && (rime::old_learning_off(rime_dir) || !rime_dir.is_dir())
}

/// Removes the old learning off and has `refresh` make each engine read its settings again. `pending`
/// lists the engines still to refresh, written before anything is removed and cleared only as each
/// refresh goes through: a refresh that failed, or a run cut off, is retried by the next call.
pub fn drop_old(
    rime_dir: &Path,
    mozc_dir: &Path,
    pending: &Path,
    refresh: impl Fn(Engine) -> io::Result<()>,
) -> io::Result<()> {
    let listed = fs::read_to_string(pending).unwrap_or_default();
    let mut todo: Vec<Engine> = ENGINES
        .iter()
        .filter(|(e, name)| {
            listed.lines().any(|l| l == *name)
                || match e {
                    Engine::Rime => rime::old_learning_off(rime_dir),
                    Engine::Mozc => old_mozc(rime_dir, mozc_dir),
                }
        })
        .map(|(e, _)| *e)
        .collect();
    if todo.is_empty() {
        return Ok(());
    }
    write_pending(pending, &todo)?;
    // Mozc's first: its NO_HISTORY counts as SebType's by Rime's line.
    if todo.contains(&Engine::Mozc) {
        mozc::drop_old_learning(mozc_dir)?;
    }
    rime::drop_old_learning(rime_dir)?;
    while let Some(&e) = todo.first() {
        refresh(e)?;
        todo.remove(0);
        write_pending(pending, &todo)?;
    }
    Ok(())
}

fn write_pending(pending: &Path, todo: &[Engine]) -> io::Result<()> {
    if todo.is_empty() {
        return fs::remove_file(pending);
    }
    let names: Vec<&str> = ENGINES
        .iter()
        .filter(|(e, _)| todo.contains(e))
        .map(|(_, n)| *n)
        .collect();
    write_file(pending, names.join("\n") + "\n").map(|_| ())
}

/// One-time migration from legacy Rime (`rime_dir`) into SebType's zero-GPL Chinese store
/// (`zh_dir`: `zh_learned.tsv`, `zh_my_words.tsv`, `sync/`), `sebtype.conf` (`conf_path`), and
/// optionally `sync-bridge` (`bridge_dir`, seeding legacy `mozc_dictionary.txt` /
/// `zh_my_words.userdb.txt` / peer snapshot baselines so the first sync after upgrading keeps its
/// 3-way merge baselines). Idempotent via `<zh_dir>/.rime-migrated`; leaves `rime_dir` untouched.
/// Preserves Rime tombstones (`c <= 0`) so newer deletions beat older live snapshot entries.
/// If Windows's C++ `rime_migrate.h` already wrote `zh_migrated.stamp`, learned words and My words
/// are skipped so forgotten words are never resurrected, while `[Chinese]` settings,
/// `installation.yaml`, and `sync-bridge` baselines are still migrated once. On Windows, writes
/// `zh_migrated.stamp` alongside `.rime-migrated` so C++ skips redundant re-migration.
/// Returns `Ok(true)` when migration ran.
pub fn migrate_rime_to_store(
    rime_dir: &Path,
    zh_dir: &Path,
    conf_path: &Path,
    bridge_dir: Option<&Path>,
) -> io::Result<bool> {
    let marker = zh_dir.join(".rime-migrated");
    if marker.exists() {
        return Ok(false);
    }
    if !rime_dir.is_dir() {
        return Ok(false);
    }
    let userdb = rime_dir.join("rime_ice.userdb");
    let phrases = rime_dir.join(rime::PHRASES);
    let schema = rime_dir.join("rime_ice.custom.yaml");
    let rime_sync = match rime::sync_folder(rime_dir) {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("migrate: ignoring invalid sync_dir in {}: {e}", rime_dir.display());
            rime_dir.join("sync")
        }
    };
    let install = rime_dir.join("installation.yaml");
    let has_legacy = userdb.is_dir()
        || phrases.is_file()
        || schema.is_file()
        || rime_sync.is_dir()
        || install.is_file();
    if !has_legacy {
        return Ok(false);
    }

    fs::create_dir_all(zh_dir)?;

    let own_id = rime::installation_id(rime_dir);
    let mut leveldb_err: Option<io::Error> = None;
    let server_migrated = zh_dir.join("zh_migrated.stamp").exists();

    if !server_migrated {
        // 1. Learned words: resolve Rime LevelDB userdb + snapshots preserving tombstones (c <= 0)
        // so newer deletions beat older live entries, then merge into existing zh_learned.tsv/wal
        // (preserving any pre-existing SebType entries or tombstones).
        let mut rime_entries: BTreeMap<(String, String), rime::LearnedEntry> = BTreeMap::new();
        let merge_rime = |map: &mut BTreeMap<(String, String), rime::LearnedEntry>,
                          entry: rime::LearnedEntry| {
            let key = (entry.code.clone(), entry.text.clone());
            match map.get_mut(&key) {
                None => {
                    map.insert(key, entry);
                }
                Some(cur) if entry.last_time > cur.last_time => {
                    *cur = entry;
                }
                Some(cur) if entry.last_time == cur.last_time => {
                    if entry.deleted || cur.deleted {
                        cur.commits = 0;
                        cur.deleted = true;
                    } else {
                        cur.commits = cur.commits.max(entry.commits);
                    }
                }
                Some(_) => {}
            }
        };
        if userdb.is_dir() {
            match leveldb::read_db(&userdb) {
                Ok(pairs) => {
                    for (k, v) in pairs {
                        if let (Ok(ks), Ok(vs)) =
                            (std::str::from_utf8(&k), std::str::from_utf8(&v))
                        {
                            if let Some(entry) = rime::parse_rime_userdb_entry(ks, vs) {
                                merge_rime(&mut rime_entries, entry);
                            }
                        }
                    }
                }
                Err(e) => {
                    // Keep migrating non-LevelDB data (snapshots, My words, settings, installation_id),
                    // then return this error without writing `.rime-migrated` so migration remains retryable.
                    eprintln!("migrate: could not read {}: {e}", userdb.display());
                    leveldb_err = Some(e);
                }
            }
        }
        let top_snapshot = rime_dir.join("rime_ice.userdb.txt");
        if top_snapshot.is_file() {
            if let Ok(text) = fs::read_to_string(&top_snapshot) {
                for e in rime::parse_rime_userdb_txt(&text) {
                    merge_rime(&mut rime_entries, e);
                }
            }
        }
        if let Ok(devices) = fs::read_dir(&rime_sync) {
            for dev in devices.flatten() {
                let dp = dev.path();
                if !dp.is_dir() {
                    continue;
                }
                let dev_name = dp.file_name().unwrap_or_default().to_string_lossy().to_string();
                let snap = dp.join("rime_ice.userdb.txt");
                if !snap.is_file() {
                    continue;
                }
                if own_id.as_deref() == Some(dev_name.as_str()) {
                    if let Ok(text) = fs::read_to_string(&snap) {
                        for e in rime::parse_rime_userdb_txt(&text) {
                            merge_rime(&mut rime_entries, e);
                        }
                    }
                } else {
                    let dst = zh_dir.join("sync").join(&dev_name).join("rime_ice.userdb.txt");
                    if !dst.exists() {
                        if let Ok(bytes) = fs::read(&snap) {
                            write_file(&dst, bytes)?;
                        }
                    }
                }
            }
        }
        if !rime_entries.is_empty() {
            let mut merged: BTreeMap<(String, String), rime::LearnedEntry> = BTreeMap::new();
            for e in rime::read_store_learned(zh_dir) {
                merged.insert((e.code.clone(), e.text.clone()), e);
            }
            let mut added = 0usize;
            for (key, entry) in rime_entries {
                if merged.contains_key(&key) {
                    continue;
                }
                if entry.deleted || entry.commits > 0 {
                    merged.insert(key, entry);
                    added += 1;
                }
            }
            if added > 0 {
                let entries: Vec<rime::LearnedEntry> = merged.into_values().collect();
                write_file(
                    &zh_dir.join(rime::LEARNED_TSV),
                    rime::format_learned_tsv(&entries),
                )?;
                let _ = rime::remove_if_present(&zh_dir.join(rime::LEARNED_WAL));
            }
        }

        // 2. My words: all user phrases from custom_phrase.txt (above and below # SebType: My words,
        // filtering bundled rime-ice defaults above the marker) -> zh_my_words.tsv.
        let legacy_words = rime::all_custom_phrases(rime_dir);
        if !legacy_words.is_empty() {
            let mut merged = rime::store_words(zh_dir);
            for w in legacy_words {
                if !merged.iter().any(|existing| existing.same(&w)) {
                    merged.push(w);
                }
            }
            rime::save_store_words(zh_dir, &merged)?;
        }
    }

    // 3. Settings: rime_ice.custom.yaml -> sebtype.conf [Chinese] & [Candidates] PageSize.
    if schema.is_file() {
        let old_conf = fs::read_to_string(conf_path).unwrap_or_default();
        let mut new_conf = old_conf.clone();
        if !conf::has_chinese_section(&new_conf) {
            let mut c = rime::load(rime_dir);
            if conf::has_page_size(&new_conf) {
                c.page_size = conf::chinese(&new_conf).page_size;
            }
            new_conf = conf::set_chinese(&new_conf, &c);
        }
        if rime::old_learning_off(rime_dir) && conf::learning(&new_conf) {
            new_conf = conf::set_learning(&new_conf, false);
        }
        if new_conf != old_conf {
            write_file(conf_path, new_conf)?;
        }
    }

    // 4. Preserve device installation_id for seamless sync continuity, and seed sync-bridge baselines
    // once from legacy Rime's sync/ folder so the first sync keeps 3-way merge baselines.
    if let Some(id) = own_id {
        let dst = zh_dir.join("installation.yaml");
        if !dst.exists() {
            write_file(&dst, format!("installation_id: \"{id}\"\n"))?;
        }
    }
    if let Some(bridge) = bridge_dir {
        if rime_sync.is_dir() && !bridge.join("installation.yaml").exists() {
            rime::prepare_sync_bridge(bridge, zh_dir, rime_dir)?;
        }
    }

    if let Some(e) = leveldb_err {
        return Err(e);
    }

    write_file(&marker, "1\n")?;
    #[cfg(windows)]
    {
        let stamp = zh_dir.join("zh_migrated.stamp");
        if !stamp.exists() {
            write_file(&stamp, "migrated=1\nsource=configurator\n")?;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto;
    use std::{cell::RefCell, path::PathBuf};

    const PATCH: &str = "rime_ice.custom.yaml";
    const SETUP: &str = "patch:\n  schema/name: \".中文\"  # SebType (#69)\n";
    const OLD_RIME: &str = "  translator/enable_user_dict: false  # SebType: don't learn\n";

    fn dirs(name: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        // In the crate's target/, not /tmp (#211); each test removes its folder when it passes.
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("target/test-tmp/{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let (rime, mozc) = (d.join("rime"), d.join("mozc"));
        fs::create_dir_all(&rime).unwrap();
        fs::create_dir_all(&mozc).unwrap();
        let pending = d.join("sebtype/learning-migration");
        (d, rime, mozc, pending)
    }
    fn no_history() -> Vec<u8> {
        let mut cfg = proto::varint_field(41, 0);
        cfg.extend(proto::varint_field(50, 2));
        cfg
    }

    #[test]
    fn a_failed_refresh_is_retried_by_the_next_migration() {
        let (d, rime, mozc, pending) = dirs("migrate-retry");
        fs::write(rime.join(PATCH), format!("{SETUP}{OLD_RIME}")).unwrap();
        fs::write(mozc.join("config1.db"), no_history()).unwrap();
        assert!(old_learning_off(&rime, &mozc));
        let done = RefCell::new(Vec::new());
        // Rime's refresh fails (as if Fcitx5 or the server didn't take it): the old settings are gone, so
        // only the list remembers what is left to do.
        let failing = |e| {
            if e == Engine::Rime {
                return Err(io::Error::other("Fcitx5 didn't answer"));
            }
            done.borrow_mut().push(e);
            Ok(())
        };
        assert!(drop_old(&rime, &mozc, &pending, failing).is_err());
        assert!(!old_learning_off(&rime, &mozc));
        assert_eq!(fs::read_to_string(rime.join(PATCH)).unwrap(), SETUP);
        assert_eq!(
            fs::read(mozc.join("config1.db")).unwrap(),
            proto::varint_field(41, 0)
        );
        assert_eq!(fs::read_to_string(&pending).unwrap(), "rime\nmozc\n");
        let ok = |e| {
            done.borrow_mut().push(e);
            Ok(())
        };
        drop_old(&rime, &mozc, &pending, ok).unwrap();
        assert_eq!(*done.borrow(), [Engine::Rime, Engine::Mozc]);
        assert!(!pending.exists());
        drop_old(&rime, &mozc, &pending, ok).unwrap();
        assert_eq!(done.borrow().len(), 2, "nothing left to do");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn restrictions_sebtype_did_not_write_stay() {
        let (d, rime, mozc, pending) = dirs("migrate-own");
        // Written by hand: no SebType comment; Mozc's NO_HISTORY with Chinese set up and its learning on.
        let own = format!("{SETUP}  translator/enable_user_dict: false\n");
        fs::write(rime.join(PATCH), &own).unwrap();
        fs::write(mozc.join("config1.db"), no_history()).unwrap();
        assert!(!old_learning_off(&rime, &mozc));
        drop_old(&rime, &mozc, &pending, |_| panic!("nothing to refresh")).unwrap();
        assert_eq!(fs::read_to_string(rime.join(PATCH)).unwrap(), own);
        assert_eq!(fs::read(mozc.join("config1.db")).unwrap(), no_history());
        assert!(!pending.exists());
        // With no Chinese set up, the old switch wrote only Mozc's: SebType's.
        fs::remove_dir_all(&rime).unwrap();
        assert!(old_learning_off(&rime, &mozc));
        drop_old(&rime, &mozc, &pending, |e| {
            assert_eq!(e, Engine::Mozc);
            Ok(())
        })
        .unwrap();
        assert!(!old_learning_off(&rime, &mozc));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn rime_migrates_userdb_tombstones_my_words_settings_and_sync_bridge_once() {
        let (d, rime, _mozc, _pending) = dirs("migrate-rime-store");
        let zh = d.join("sebtype/chinese");
        let bridge = d.join("sebtype/sync-bridge");
        let conf_path = d.join("sebtype/sebtype.conf");

        // Build a LevelDB userdb with a WAL log containing a live entry and a newer tombstone
        // that must beat an older live entry in the legacy snapshot.
        let userdb = rime.join("rime_ice.userdb");
        fs::create_dir_all(&userdb).unwrap();
        let mut batch = Vec::new();
        batch.extend_from_slice(&1u64.to_le_bytes()); // seq
        batch.extend_from_slice(&3u32.to_le_bytes()); // count
        let put = |buf: &mut Vec<u8>, k: &[u8], v: &[u8]| {
            fn push_varint(buf: &mut Vec<u8>, mut n: usize) {
                loop {
                    let mut b = (n & 0x7f) as u8;
                    n >>= 7;
                    if n != 0 {
                        b |= 0x80;
                    }
                    buf.push(b);
                    if n == 0 {
                        break;
                    }
                }
            }
            buf.push(1);
            push_varint(buf, k.len());
            buf.extend_from_slice(k);
            push_varint(buf, v.len());
            buf.extend_from_slice(v);
        };
        put(&mut batch, "ce shi \t测试词".as_bytes(), b"c=5 d=1 t=42");
        put(&mut batch, "shan chu \t删除词".as_bytes(), b"c=0 d=0 t=60");
        put(&mut batch, b"\x01/db_name", b"rime_ice");
        let mut wal = Vec::new();
        wal.extend_from_slice(&0u32.to_le_bytes()); // crc
        wal.extend_from_slice(&(batch.len() as u16).to_le_bytes());
        wal.push(1); // full record
        wal.extend_from_slice(&batch);
        fs::write(userdb.join("000003.log"), &wal).unwrap();

        // My words (bundled default filtered, manual phrase above marker + marked phrase both kept),
        // settings, installation_id with custom absolute sync_dir, own/peer 3-way merge baselines,
        // and another device's snapshot.
        let ext_sync = d.join("external-sync");
        fs::create_dir_all(ext_sync.join("pc-123")).unwrap();
        fs::create_dir_all(ext_sync.join("phone-1")).unwrap();
        fs::write(
            ext_sync.join("pc-123/rime_ice.userdb.txt"),
            "# Rime user dictionary\nbei fen \t备份词\tc=4 d=1 t=9\nshan chu \t删除词\tc=5 d=1 t=30\n",
        )
        .unwrap();
        fs::write(
            ext_sync.join("pc-123/mozc_dictionary.txt"),
            "てすと\tテスト\t名詞\n",
        )
        .unwrap();
        fs::write(
            ext_sync.join("pc-123/zh_my_words.userdb.txt"),
            "ceci\t测词\t名詞\t\t1000\n",
        )
        .unwrap();
        fs::write(
            ext_sync.join("phone-1/rime_ice.userdb.txt"),
            "# Rime user dictionary\npu lu mo \t普噜莫\tc=2 d=1 t=7\n",
        )
        .unwrap();
        fs::write(
            ext_sync.join("phone-1/mozc_dictionary.txt"),
            "ふぉん\tフォン\t名詞\n",
        )
        .unwrap();
        fs::write(
            ext_sync.join("phone-1/zh_my_words.userdb.txt"),
            "shouji\t手机词\t名詞\t\t1000\n",
        )
        .unwrap();
        fs::write(
            rime.join("custom_phrase.txt"),
            "# rime-ice\nAmazon\tamazon\n手加词\tshoujia\t5\n# SebType: My words\n测词\tceci\n",
        )
        .unwrap();
        fs::write(
            rime.join("rime_ice.custom.yaml"),
            "patch:\n  switches/@2/reset: 1  # SebType: start in 繁體\n  menu/page_size: 8\n",
        )
        .unwrap();
        let ext_sync_yaml = ext_sync.to_string_lossy().replace('\'', "''");
        fs::write(
            rime.join("installation.yaml"),
            format!("installation_id: \"pc-123\"\nsync_dir: '{ext_sync_yaml}'\n"),
        )
        .unwrap();

        assert!(migrate_rime_to_store(&rime, &zh, &conf_path, Some(&bridge)).unwrap());
        assert!(zh.join(".rime-migrated").exists());
        let learned = rime::read_store_learned(&zh);
        assert_eq!(learned.len(), 3);
        assert!(learned.iter().any(|e| e.code == "ce shi" && e.text == "测试词" && e.commits == 5 && !e.deleted));
        assert!(learned.iter().any(|e| e.code == "bei fen" && e.text == "备份词" && e.commits == 4 && !e.deleted));
        // Newer LevelDB tombstone (c=0, t=60) beat older snapshot live entry (c=5, t=30) and stays in zh_learned.tsv.
        assert!(learned.iter().any(|e| e.code == "shan chu"
            && e.text == "删除词"
            && e.commits == 0
            && e.deleted
            && e.last_time == rime::EARLIEST_TIME + 60));
        let words = rime::store_words(&zh);
        assert_eq!(words.len(), 2);
        assert_eq!((words[0].word.as_str(), words[0].pinyin.as_str()), ("手加词", "shoujia"));
        assert_eq!((words[1].word.as_str(), words[1].pinyin.as_str()), ("测词", "ceci"));
        let c = conf::chinese(&fs::read_to_string(&conf_path).unwrap());
        assert!(c.traditional);
        assert_eq!(c.page_size, 8);
        assert_eq!(c.scheme, rime::Scheme::Pinyin);
        assert_eq!(rime::installation_id(&zh).as_deref(), Some("pc-123"));
        assert!(zh.join("sync/phone-1/rime_ice.userdb.txt").is_file());
        // sync-bridge was seeded with own & peer 3-way merge baselines and installation_id.
        assert_eq!(rime::installation_id(&bridge).as_deref(), Some("pc-123"));
        assert!(bridge.join("sync/pc-123/mozc_dictionary.txt").is_file());
        assert!(bridge.join("sync/pc-123/zh_my_words.userdb.txt").is_file());
        assert!(bridge.join("sync/phone-1/mozc_dictionary.txt").is_file());
        assert!(bridge.join("sync/phone-1/zh_my_words.userdb.txt").is_file());
        assert!(bridge.join("sync/phone-1/rime_ice.userdb.txt").is_file());
        assert!(!bridge.join("sync/pc-123/rime_ice.userdb.txt").exists());

        // Second run is a no-op (idempotent).
        assert!(!migrate_rime_to_store(&rime, &zh, &conf_path, Some(&bridge)).unwrap());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn corrupt_leveldb_preserves_other_data_without_marking_done() {
        let (d, rime, _mozc, _pending) = dirs("migrate-rime-corrupt");
        let zh = d.join("sebtype/chinese");
        let conf_path = d.join("sebtype/sebtype.conf");
        let userdb = rime.join("rime_ice.userdb");
        fs::create_dir_all(&userdb).unwrap();
        fs::write(userdb.join("000005.ldb"), b"corrupt-table-bytes").unwrap();
        fs::write(rime.join("custom_phrase.txt"), "# SebType: My words\n测词\tceci\n").unwrap();
        fs::write(rime.join("rime_ice.custom.yaml"), "patch:\n  switches/@2/reset: 1\n").unwrap();

        assert!(migrate_rime_to_store(&rime, &zh, &conf_path, None).is_err());
        assert!(!zh.join(".rime-migrated").exists());
        assert_eq!(rime::store_words(&zh).len(), 1);
        assert!(conf::chinese(&fs::read_to_string(&conf_path).unwrap()).traditional);

        // Once the corrupt table is gone, retry completes without duplicating My words and writes the marker.
        fs::remove_file(userdb.join("000005.ldb")).unwrap();
        assert!(migrate_rime_to_store(&rime, &zh, &conf_path, None).unwrap());
        assert!(zh.join(".rime-migrated").exists());
        assert_eq!(rime::store_words(&zh).len(), 1);
        assert!(!migrate_rime_to_store(&rime, &zh, &conf_path, None).unwrap());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn windows_server_migrated_stamp_skips_learned_but_migrates_chinese_settings_and_sync_bridge() {
        let (d, rime, _mozc, _pending) = dirs("migrate-win-stamp");
        let zh = d.join("sebtype/chinese");
        let bridge = d.join("sebtype/sync-bridge");
        let conf_path = d.join("sebtype/sebtype.conf");
        fs::create_dir_all(&zh).unwrap();
        // Simulate Windows sebtype-server.exe having already migrated learned/My words + PageSize=8
        // (and the user having subsequently forgotten learned words, leaving zh_learned.forgotten).
        fs::write(zh.join("zh_migrated.stamp"), "migrated=1\n").unwrap();
        fs::write(zh.join(rime::LEARNED_FORGOTTEN), "1765000000\n").unwrap();
        fs::write(&conf_path, "[Candidates]\nVertical=1\nPageSize=8\n").unwrap();
        fs::write(
            rime.join("rime_ice.userdb.txt"),
            "# Rime user dictionary\nce shi \t测试词\tc=5 d=1 t=42\n",
        )
        .unwrap();
        fs::write(
            rime.join("rime_ice.custom.yaml"),
            "patch:\n  switches/@2/reset: 1\n  switches/@3/reset: 0\n  menu/page_size: 7\n",
        )
        .unwrap();
        fs::write(
            rime.join("installation.yaml"),
            "installation_id: \"win-pc-1\"\n",
        )
        .unwrap();
        fs::create_dir_all(rime.join("sync/win-pc-1")).unwrap();
        fs::create_dir_all(rime.join("sync/phone-1")).unwrap();
        fs::write(
            rime.join("sync/win-pc-1/mozc_dictionary.txt"),
            "てすと\tテスト\t名詞\n",
        )
        .unwrap();
        fs::write(
            rime.join("sync/win-pc-1/zh_my_words.userdb.txt"),
            "ceci\t测词\t名詞\t\t1000\n",
        )
        .unwrap();
        fs::write(
            rime.join("sync/phone-1/rime_ice.userdb.txt"),
            "# Rime user dictionary\npu lu mo \t普噜莫\tc=2 d=1 t=7\n",
        )
        .unwrap();

        assert!(migrate_rime_to_store(&rime, &zh, &conf_path, Some(&bridge)).unwrap());
        assert!(zh.join(".rime-migrated").exists());
        // Learned words were NOT resurrected from legacy Rime.
        assert!(rime::read_store_learned(&zh).is_empty());
        // Existing PageSize=8 stayed, while [Chinese] settings + installation_id were migrated.
        let text = fs::read_to_string(&conf_path).unwrap();
        let c = conf::chinese(&text);
        assert!(c.traditional);
        assert!(!c.emoji);
        assert_eq!(c.page_size, 8);
        assert_eq!(conf::value(&text, "Candidates", "Vertical"), Some("1"));
        assert_eq!(rime::installation_id(&zh).as_deref(), Some("win-pc-1"));
        // sync-bridge got Mozc & Chinese My words 3-way baselines, while peer learned snapshot was
        // NOT copied back because zh_learned.forgotten already existed.
        assert_eq!(rime::installation_id(&bridge).as_deref(), Some("win-pc-1"));
        assert!(bridge.join("sync/win-pc-1/mozc_dictionary.txt").is_file());
        assert!(bridge.join("sync/win-pc-1/zh_my_words.userdb.txt").is_file());
        assert!(!bridge.join("sync/phone-1/rime_ice.userdb.txt").exists());
        fs::remove_dir_all(&d).unwrap();
    }
}
