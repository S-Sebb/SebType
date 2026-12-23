//! An older Configurator's learning off (#374), which hid the learned words: rime-ice's enable_user_dict
//! and Mozc's NO_HISTORY. It moves to sebtype.conf, and the engines read their settings again.

use crate::{conf, leveldb, mozc, rime, write_file, Candidates};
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
            eprintln!(
                "migrate: ignoring invalid sync_dir in {}: {e}",
                rime_dir.display()
            );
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
                        if let (Ok(ks), Ok(vs)) = (std::str::from_utf8(&k), std::str::from_utf8(&v))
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
                let dev_name = dp
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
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
                    let dst = zh_dir
                        .join("sync")
                        .join(&dev_name)
                        .join("rime_ice.userdb.txt");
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

/// One-time migration from legacy Mozc (`mozc_dir`: `user_dictionary.db`, `config1.db`,
/// `mozc_learned.txt`, `mozc_learned.forgotten`, `mozc_learned/<dev>.txt`, `mozc_learned.own`)
/// into SebType's zero-GPL Japanese store (`ja_dir`) and `sebtype.conf` (`conf_path`).
/// Idempotent via `<ja_dir>/.mozc-migrated`; leaves `mozc_dir` untouched.
/// If C++ `JaStore::migrateFromLegacyMozc()` already wrote `ja_migrated.stamp`, learned words and
/// My words are skipped so forgotten/deleted entries are never resurrected, while `[Japanese]`
/// settings (`HalfWidthSpace`), old learning-off, and `mozc_learned.own` are still migrated once.
/// Writes `ja_migrated.stamp` alongside `.mozc-migrated` so C++ skips redundant re-migration.
pub fn migrate_mozc_to_store(
    mozc_dir: &Path,
    ja_dir: &Path,
    conf_path: &Path,
    rime_dir: Option<&Path>,
) -> io::Result<bool> {
    let marker = ja_dir.join(".mozc-migrated");
    if marker.exists() {
        return Ok(false);
    }
    if !mozc_dir.is_dir() {
        return Ok(false);
    }
    let udb = mozc_dir.join("user_dictionary.db");
    let cfg = mozc_dir.join("config1.db");
    let learned_txt = mozc_dir.join("mozc_learned.txt");
    let forgotten_file = mozc_dir.join("mozc_learned.forgotten");
    let others_dir = mozc_dir.join("mozc_learned");
    let own_file = mozc_dir.join(mozc::MOZC_LEARNED_OWN);
    let has_legacy = udb.is_file()
        || cfg.is_file()
        || learned_txt.is_file()
        || forgotten_file.is_file()
        || others_dir.is_dir()
        || own_file.is_file();
    if !has_legacy {
        return Ok(false);
    }

    fs::create_dir_all(ja_dir)?;
    let cpp_migrated = ja_dir.join(mozc::JA_MIGRATED_STAMP).exists();

    if !cpp_migrated {
        // 1. Forgotten watermarks
        let mut fstate = mozc::JaForgottenState::default();
        if forgotten_file.is_file() {
            let text = fs::read_to_string(&forgotten_file)?;
            fstate = mozc::parse_ja_forgotten(&text);
            let dst = ja_dir.join(mozc::JA_LEARNED_FORGOTTEN);
            if !dst.exists() {
                write_file(&dst, mozc::format_ja_forgotten(&fstate))?;
            }
        }

        // 2. Own mozc_learned.txt -> ja_learned.tsv (respecting forgotten.here cutoff)
        let dst_learned = ja_dir.join(mozc::JA_LEARNED_TSV);
        if learned_txt.is_file() && !dst_learned.exists() {
            let text = fs::read_to_string(&learned_txt)?;
            let mut merged: BTreeMap<(String, String), mozc::JaLearnedEntry> = BTreeMap::new();
            for e in mozc::parse_mozc_learned_txt(&text) {
                if fstate.here > 0 && e.last_time <= fstate.here {
                    continue;
                }
                let key = (e.reading.clone(), e.surface.clone());
                match merged.get_mut(&key) {
                    None => {
                        merged.insert(key, e);
                    }
                    Some(cur) => {
                        cur.commits += e.commits;
                        cur.last_time = cur.last_time.max(e.last_time);
                    }
                }
            }
            if !merged.is_empty() {
                let entries: Vec<mozc::JaLearnedEntry> = merged.into_values().collect();
                write_file(&dst_learned, mozc::format_ja_learned_tsv(&entries))?;
            }
        }

        // 3. Peer mozc_learned/<dev>.txt -> ja_dir/mozc_learned/<dev>.txt
        if others_dir.is_dir() {
            for entry in fs::read_dir(&others_dir)? {
                let entry = entry?;
                let p = entry.path();
                if !p.is_file() || p.extension().is_none_or(|e| e != "txt") {
                    continue;
                }
                let dst = ja_dir.join("mozc_learned").join(entry.file_name());
                if !dst.exists() {
                    write_file(&dst, fs::read(&p)?)?;
                }
            }
        }

        // 4. User dictionaries: SebType / SebType sync -> ja_my_words.tsv; other dicts -> ja_imported/mozc_migrated.tsv
        if udb.is_file() {
            let legacy_my = mozc::words(mozc_dir)?;
            if !legacy_my.is_empty() {
                let mut merged = mozc::store_words(ja_dir);
                for w in legacy_my {
                    if !merged.iter().any(|existing| existing.same(&w)) {
                        merged.push(w);
                    }
                }
                mozc::save_store_words(ja_dir, &merged)?;
            }
            let legacy_other = mozc::non_sebtype_words(mozc_dir)?;
            let dst_imp = ja_dir.join(mozc::JA_IMPORTED_DIR).join("mozc_migrated.tsv");
            if !legacy_other.is_empty() && !dst_imp.exists() {
                write_file(&dst_imp, mozc::format_store_words(&legacy_other))?;
            }
        }
    }

    // 5. Settings: config1.db space_character_form -> sebtype.conf [Japanese] HalfWidthSpace,
    // and old NO_HISTORY learning-off -> sebtype.conf [Learning] On=false.
    let mut half_width_space = false;
    if cfg.is_file() {
        let j = mozc::load(mozc_dir).unwrap_or_default();
        half_width_space = j.half_width_space;
        let old_conf = fs::read_to_string(conf_path).unwrap_or_default();
        let mut new_conf = old_conf.clone();
        if !conf::has_japanese_section(&new_conf) && j.half_width_space {
            new_conf = conf::set_japanese(&new_conf, &j);
        }
        let legacy_learning_off = rime_dir.map_or_else(
            || mozc::old_learning_off(mozc_dir),
            |r| old_mozc(r, mozc_dir),
        );
        if legacy_learning_off && conf::learning(&new_conf) {
            new_conf = conf::set_learning(&new_conf, false);
        }
        if new_conf != old_conf {
            write_file(conf_path, new_conf)?;
        }
    }

    // 6. Preserve mozc_learned.own device IDs so sync never pulls back this device's old records.
    if own_file.is_file() {
        let dst_own = ja_dir.join(mozc::MOZC_LEARNED_OWN);
        if !dst_own.exists() {
            write_file(&dst_own, fs::read(&own_file)?)?;
        }
    }

    write_file(&marker, "1\n")?;
    let stamp = ja_dir.join(mozc::JA_MIGRATED_STAMP);
    if !stamp.exists() {
        let mut text = String::from("migrated=1\nsource=configurator\n");
        if half_width_space {
            text.push_str("half_width_space=1\n");
        }
        write_file(&stamp, text)?;
    }
    Ok(true)
}

/// True when `classicui.conf` / Fcitx5 config / SebType backup show evidence of a prior 0.4.x
/// SebType installation rather than a brand-new 0.5 user who previously used plain Fcitx5.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn has_prior_sebtype_04x(
    classicui_theme: Option<&str>,
    fcitx5_profile: &Path,
    fcitx5_data_dir: &Path,
    sebtype_backup_dir: &Path,
) -> bool {
    if classicui_theme == Some("sebtype-picnic") {
        return true;
    }
    if fs::read_to_string(fcitx5_profile)
        .is_ok_and(|p| p.lines().any(|l| l.trim() == "Name=sebtype"))
    {
        return true;
    }
    if fs::read_to_string(fcitx5_data_dir.join("addon/notificationitem.conf"))
        .is_ok_and(|c| c.lines().any(|l| l.trim() == "Library=sebtype"))
    {
        return true;
    }
    if fcitx5_data_dir.join("themes/sebtype-picnic").is_dir() {
        return true;
    }
    if sebtype_backup_dir.join("groups.tsv").is_file() {
        return true;
    }
    if let Ok(entries) = fs::read_dir(sebtype_backup_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir()
                && (p.join("profile").is_file()
                    || p.join("config").is_file()
                    || p.join("classicui.conf").is_file())
            {
                return true;
            }
        }
    }
    false
}

/// One-time migration of candidate-window appearance from legacy 0.4.x
/// `~/.config/fcitx5/conf/classicui.conf` into `~/.config/sebtype/sebtype.conf` `[Candidates]`
/// (`Vertical`, `FontSize`, `Picnic`), preserving `PinyinRow`, `PageSize`, and all other sections.
/// Gated on evidence of a prior 0.4.x SebType install so a brand-new 0.5 user who previously used
/// plain Fcitx5 keeps SebType's default Picnic theme.
/// No-op if `[Candidates] Picnic` is already present in `sebtype.conf` or `classicui.conf` does
/// not exist. Returns `Ok(true)` when migration wrote `sebtype.conf`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn migrate_classicui(
    classicui_path: &Path,
    fcitx5_profile: &Path,
    fcitx5_data_dir: &Path,
    sebtype_backup_dir: &Path,
    conf_path: &Path,
) -> io::Result<bool> {
    let old_conf = fs::read_to_string(conf_path).unwrap_or_default();
    if conf::has_candidates_picnic(&old_conf) {
        return Ok(false);
    }
    let Ok(ui) = fs::read_to_string(classicui_path) else {
        return Ok(false);
    };
    let get = |key: &str| {
        ui.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
            .map(|v| v.trim().trim_matches('"').to_string())
    };
    let theme = get("Theme");
    if !has_prior_sebtype_04x(
        theme.as_deref(),
        fcitx5_profile,
        fcitx5_data_dir,
        sebtype_backup_dir,
    ) {
        return Ok(false);
    }
    let vertical =
        get("Vertical Candidate List").is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
    let font_size = get("Font")
        .and_then(|f| f.rsplit_once(' ').map(|(_, n)| n.to_string()).or(Some(f)))
        .and_then(|n| n.parse::<f32>().ok())
        .map(|n| (n.round() as i32).clamp(8, 72))
        .unwrap_or(14);
    let picnic = theme.as_deref() == Some("sebtype-picnic");
    let pinyin_row = conf::value(&old_conf, "Candidates", "PinyinRow") != Some("0");
    let c = Candidates {
        vertical,
        font_size,
        picnic,
        pinyin_row,
    };
    write_file(conf_path, conf::set_candidates(&old_conf, &c))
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
        // Rime's refresh fails (as if sebtype-im or the server didn't take it): the old settings are gone, so
        // only the list remembers what is left to do.
        let failing = |e| {
            if e == Engine::Rime {
                return Err(io::Error::other("daemon didn't answer"));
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
        assert!(learned
            .iter()
            .any(|e| e.code == "ce shi" && e.text == "测试词" && e.commits == 5 && !e.deleted));
        assert!(learned
            .iter()
            .any(|e| e.code == "bei fen" && e.text == "备份词" && e.commits == 4 && !e.deleted));
        // Newer LevelDB tombstone (c=0, t=60) beat older snapshot live entry (c=5, t=30) and stays in zh_learned.tsv.
        assert!(learned.iter().any(|e| e.code == "shan chu"
            && e.text == "删除词"
            && e.commits == 0
            && e.deleted
            && e.last_time == rime::EARLIEST_TIME + 60));
        let words = rime::store_words(&zh);
        assert_eq!(words.len(), 2);
        assert_eq!(
            (words[0].word.as_str(), words[0].pinyin.as_str()),
            ("手加词", "shoujia")
        );
        assert_eq!(
            (words[1].word.as_str(), words[1].pinyin.as_str()),
            ("测词", "ceci")
        );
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
        fs::write(
            rime.join("custom_phrase.txt"),
            "# SebType: My words\n测词\tceci\n",
        )
        .unwrap();
        fs::write(
            rime.join("rime_ice.custom.yaml"),
            "patch:\n  switches/@2/reset: 1\n",
        )
        .unwrap();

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
        assert!(bridge
            .join("sync/win-pc-1/zh_my_words.userdb.txt")
            .is_file());
        assert!(!bridge.join("sync/phone-1/rime_ice.userdb.txt").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn mozc_migrates_words_learned_peers_settings_and_respects_cpp_stamp() {
        let (d, rime, mozc_dir, _pending) = dirs("migrate-mozc-store");
        let ja_dir = d.join("sebtype/japanese");
        let conf_path = d.join("sebtype/sebtype.conf");

        // Seed legacy Mozc: config1.db (HalfWidthSpace=true), user_dictionary.db (SebType + other dict),
        // mozc_learned.forgotten, mozc_learned.txt (one older than cutoff, one newer), peer snapshot, mozc_learned.own.
        mozc::save(
            &mozc_dir,
            &mozc::Japanese {
                half_width_space: true,
            },
        )
        .unwrap();
        let entry = |reading: &str, word: &str, pos: u64, comment: &str| {
            let mut e = proto::bytes_field(1, reading.as_bytes());
            e.extend(proto::bytes_field(2, word.as_bytes()));
            e.extend(proto::varint_field(5, pos));
            if !comment.is_empty() {
                e.extend(proto::bytes_field(4, comment.as_bytes()));
            }
            proto::bytes_field(4, &e)
        };
        let dict = |id: u64, name: &str, entries: &[Vec<u8>]| {
            let mut d = proto::varint_field(1, id);
            d.extend(proto::bytes_field(3, name.as_bytes()));
            for e in entries {
                d.extend(e);
            }
            proto::bytes_field(2, &d)
        };
        let mut storage = dict(1, "SebType", &[entry("せぶ", "SebType", 4, "アプリ")]);
        storage.extend(dict(2, "CustomTool", &[entry("がいぶ", "外部語", 1, "")]));
        fs::write(mozc_dir.join("user_dictionary.db"), storage).unwrap();
        fs::write(mozc_dir.join("mozc_learned.forgotten"), "1700000100\n").unwrap();
        fs::write(
            mozc_dir.join("mozc_learned.txt"),
            "# SebType mozc_learned 1\nふるい\t古い\t1700000050\nあたらしい\t新しい\t1700000200\n",
        )
        .unwrap();
        fs::create_dir_all(mozc_dir.join("mozc_learned")).unwrap();
        fs::write(
            mozc_dir.join("mozc_learned/phone-1.txt"),
            "# SebType mozc_learned 1\nふぉん\tフォン\t1700000300\n",
        )
        .unwrap();
        fs::write(mozc_dir.join(mozc::MOZC_LEARNED_OWN), "old-pc-id\n").unwrap();

        assert!(migrate_mozc_to_store(&mozc_dir, &ja_dir, &conf_path, Some(&rime)).unwrap());
        assert!(ja_dir.join(".mozc-migrated").is_file());
        assert!(ja_dir.join(mozc::JA_MIGRATED_STAMP).is_file());

        // My words + imported other dict
        let my = mozc::store_words(&ja_dir);
        assert_eq!(my.len(), 1);
        assert_eq!(
            (my[0].reading.as_str(), my[0].word.as_str(), my[0].pos),
            ("せぶ", "SebType", 1)
        );
        assert!(
            fs::read_to_string(ja_dir.join("ja_imported/mozc_migrated.tsv"))
                .unwrap()
                .contains("がいぶ\t外部語\t1")
        );
        // Learned: older than forgotten.here skipped, newer kept; peer preserved.
        let learned = mozc::read_store_learned(&ja_dir);
        assert_eq!(learned.len(), 1);
        assert_eq!(learned[0].surface, "新しい");
        assert!(ja_dir.join("mozc_learned/phone-1.txt").is_file());
        assert_eq!(
            fs::read_to_string(ja_dir.join(mozc::MOZC_LEARNED_OWN)).unwrap(),
            "old-pc-id\n"
        );
        // HalfWidthSpace migrated into sebtype.conf
        assert!(conf::japanese(&fs::read_to_string(&conf_path).unwrap()).half_width_space);
        // Idempotent second run
        assert!(!migrate_mozc_to_store(&mozc_dir, &ja_dir, &conf_path, Some(&rime)).unwrap());

        // If C++ already wrote ja_migrated.stamp (and user later forgot learned words), Rust must
        // NOT resurrect learned words or My words, while still migrating HalfWidthSpace into sebtype.conf.
        let ja_dir2 = d.join("sebtype/japanese2");
        let conf_path2 = d.join("sebtype/sebtype2.conf");
        fs::create_dir_all(&ja_dir2).unwrap();
        fs::write(
            ja_dir2.join(mozc::JA_MIGRATED_STAMP),
            "migrated=1\nhalf_width_space=1\n",
        )
        .unwrap();
        assert!(migrate_mozc_to_store(&mozc_dir, &ja_dir2, &conf_path2, Some(&rime)).unwrap());
        assert!(mozc::read_store_learned(&ja_dir2).is_empty());
        assert!(mozc::store_words(&ja_dir2).is_empty());
        assert!(conf::japanese(&fs::read_to_string(&conf_path2).unwrap()).half_width_space);

        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn classicui_migrates_once_and_preserves_existing_sections() {
        let (d, _, _, _) = dirs("migrate-classicui");
        let ui = d.join("classicui.conf");
        let profile = d.join("profile");
        let fcitx_data = d.join("fcitx5-data");
        let backup = d.join("backup");
        let conf_path = d.join("sebtype.conf");
        fs::write(
            &conf_path,
            "[Chinese]\nTraditional=true\n[Candidates]\nPageSize=8\nPinyinRow=0\n",
        )
        .unwrap();
        fs::write(
            &ui,
            "# legacy 0.4.x\nVertical Candidate List=True\nFont=\"Noto Sans 16\"\nTheme=sebtype-picnic\n",
        )
        .unwrap();

        assert!(migrate_classicui(&ui, &profile, &fcitx_data, &backup, &conf_path).unwrap());
        let text = fs::read_to_string(&conf_path).unwrap();
        let c = conf::candidates(&text, false, true);
        assert_eq!(
            c,
            Candidates {
                vertical: true,
                font_size: 16,
                picnic: true,
                pinyin_row: false,
            }
        );
        assert_eq!(conf::value(&text, "Candidates", "PageSize"), Some("8"));
        assert!(conf::chinese(&text).traditional);

        // Idempotent once [Candidates] Picnic is present, even if classicui.conf changes later.
        fs::write(
            &ui,
            "Vertical Candidate List=False\nFont=\"Sans 10\"\nTheme=default\n",
        )
        .unwrap();
        assert!(!migrate_classicui(&ui, &profile, &fcitx_data, &backup, &conf_path).unwrap());
        assert_eq!(
            conf::candidates(&fs::read_to_string(&conf_path).unwrap(), false, true),
            c
        );

        // 0.4.x user who explicitly chose System style (Theme=default) with SebType backup evidence
        // migrates Picnic=0.
        fs::create_dir_all(&backup).unwrap();
        fs::write(
            backup.join("groups.tsv"),
            "Default\t0\tkeyboard-us\tsebtype\tkeyboard-us:\n",
        )
        .unwrap();
        let conf_path2 = d.join("sebtype2.conf");
        assert!(migrate_classicui(&ui, &profile, &fcitx_data, &backup, &conf_path2).unwrap());
        let c2 = conf::candidates(&fs::read_to_string(&conf_path2).unwrap(), false, true);
        assert!(!c2.picnic && !c2.vertical && c2.font_size == 10 && c2.pinyin_row);

        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn classicui_is_skipped_for_plain_fcitx5_user_without_prior_sebtype() {
        let (d, _, _, _) = dirs("migrate-classicui-plain");
        let ui = d.join("classicui.conf");
        let profile = d.join("profile");
        let fcitx_data = d.join("fcitx5-data");
        let backup = d.join("backup");
        let conf_path = d.join("sebtype.conf");
        fs::create_dir_all(&backup).unwrap();
        // Fresh 0.5 setup writes kwin-im.txt; that must NOT count as 0.4.x SebType evidence.
        fs::write(
            backup.join("kwin-im.txt"),
            "/usr/share/applications/org.fcitx.Fcitx5.desktop",
        )
        .unwrap();
        // Plain Fcitx5 user with default theme and no SebType in profile.
        fs::write(
            &ui,
            "Vertical Candidate List=True\nFont=\"Sans 12\"\nTheme=default\n",
        )
        .unwrap();
        fs::write(
            &profile,
            "[Groups/0]\nName=Default\nDefaultIM=rime\n[Groups/0/Items/0]\nName=keyboard-us\n[Groups/0/Items/1]\nName=rime\n",
        )
        .unwrap();
        // Even if Rime migration already wrote [Chinese] into sebtype.conf, Picnic must stay default.
        fs::write(&conf_path, "[Chinese]\nTraditional=false\n").unwrap();

        assert!(!migrate_classicui(&ui, &profile, &fcitx_data, &backup, &conf_path).unwrap());
        let text = fs::read_to_string(&conf_path).unwrap();
        assert!(!conf::has_candidates_picnic(&text));
        assert!(conf::candidates(&text, false, true).picnic);

        fs::remove_dir_all(&d).unwrap();
    }
}
