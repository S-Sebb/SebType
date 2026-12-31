//! Disk persistence, WAL compaction, reload reconciliation, and one-time legacy Mozc migration
//! for [`JaStore`]. Apache-2.0, SebType.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use sebtype_core::storage::{
    append_wal_line, atomic_write_bytes as core_atomic_write_bytes, read_file_bytes,
    sanitize_tsv_field, ProfileLock,
};

use super::{JaForgottenState, JaLearnedEntry, JaStore, LOCK_NAME};

pub(super) fn atomic_write_bytes(path: &Path, data: &[u8]) -> bool {
    core_atomic_write_bytes(path, data).is_ok()
}

#[inline]
fn should_replace_entry(cur: &JaLearnedEntry, incoming: &JaLearnedEntry) -> bool {
    incoming.last_time > cur.last_time
        || (incoming.last_time == cur.last_time
            && !cur.deleted
            && (incoming.deleted || incoming.commits > cur.commits))
}

impl JaStore {
    pub(super) fn load_migrated_prefs(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
        let Ok(Some(bytes)) = read_file_bytes(&Path::new(&self.user_dir).join("ja_migrated.stamp"))
        else {
            return;
        };
        let mut content = bytes.as_slice();
        if let Some(rest) = content.strip_prefix(b"\xEF\xBB\xBF") {
            content = rest;
        }
        for raw_line in content.split(|&b| b == b'\n') {
            let raw_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            if raw_line == b"half_width_space=1" {
                self.migrated_half_width_space = Some(true);
            } else if raw_line == b"half_width_space=0" {
                self.migrated_half_width_space = Some(false);
            }
        }
    }

    pub(super) fn migrate_from_legacy_mozc(&mut self) {
        let udir = Path::new(&self.user_dir);
        let stamp = udir.join("ja_migrated.stamp");
        if stamp.exists() {
            return;
        }
        let mdir = Path::new(&self.legacy_mozc_dir);
        if !mdir.is_dir() {
            return;
        }
        if fs::create_dir_all(udir).is_err() {
            return;
        }

        let mut all_ok = true;

        // 1. Migrate mozc_learned.forgotten
        let mut fstate = JaForgottenState::default();
        let legacy_forgotten = mdir.join("mozc_learned.forgotten");
        match fs::metadata(&legacy_forgotten) {
            Ok(_) => match read_file_bytes(&legacy_forgotten) {
                Ok(Some(fbuf)) => {
                    fstate = Self::parse_forgotten_bytes(&fbuf);
                    let dst_forg = udir.join("ja_learned.forgotten");
                    if !dst_forg.exists() {
                        all_ok &= atomic_write_bytes(
                            &dst_forg,
                            Self::format_forgotten(&fstate).as_bytes(),
                        );
                    }
                }
                _ => all_ok = false,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => all_ok = false,
        }

        // 2. Migrate own mozc_learned.txt -> ja_learned.tsv
        let dst_learned = udir.join("ja_learned.tsv");
        if !dst_learned.exists() {
            let legacy_learned = mdir.join("mozc_learned.txt");
            match fs::metadata(&legacy_learned) {
                Ok(_) => match read_file_bytes(&legacy_learned) {
                    Ok(Some(lbuf)) => {
                        let mut local_merged: BTreeMap<(String, String), JaLearnedEntry> =
                            BTreeMap::new();
                        for e in Self::parse_mozc_learned_txt_bytes(&lbuf) {
                            if fstate.here > 0 && e.last_time <= fstate.here {
                                continue;
                            }
                            let key = (e.reading.clone(), e.surface.clone());
                            match local_merged.get_mut(&key) {
                                None => {
                                    local_merged.insert(key, e);
                                }
                                Some(cur) => {
                                    cur.commits = cur.commits.saturating_add(e.commits);
                                    cur.last_time = cur.last_time.max(e.last_time);
                                }
                            }
                        }
                        if !local_merged.is_empty() {
                            let list: Vec<JaLearnedEntry> = local_merged.into_values().collect();
                            all_ok &= atomic_write_bytes(
                                &dst_learned,
                                Self::format_learned_tsv(&list).as_bytes(),
                            );
                        }
                    }
                    _ => all_ok = false,
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => all_ok = false,
            }
        }

        // Preserve remote mozc_learned/<dev>.txt per device
        let others_dir = mdir.join("mozc_learned");
        if others_dir.is_dir() {
            let dst_others = udir.join("mozc_learned");
            match fs::read_dir(&others_dir) {
                Ok(entries) => {
                    for ent in entries {
                        let Ok(de) = ent else {
                            all_ok = false;
                            continue;
                        };
                        let p = de.path();
                        if !p.is_file() || p.extension().and_then(|e| e.to_str()) != Some("txt") {
                            continue;
                        }
                        let dst_file = dst_others.join(de.file_name());
                        if dst_file.exists() {
                            continue;
                        }
                        match read_file_bytes(&p) {
                            Ok(Some(obuf)) => {
                                all_ok &= atomic_write_bytes(&dst_file, &obuf);
                            }
                            _ => all_ok = false,
                        }
                    }
                }
                Err(_) => all_ok = false,
            }
        }

        // 3. Migrate user_dictionary.db
        let legacy_udb = mdir.join("user_dictionary.db");
        match fs::metadata(&legacy_udb) {
            Ok(_) => match read_file_bytes(&legacy_udb) {
                Ok(Some(udb)) => {
                    if !udb.is_empty() {
                        let dicts = Self::parse_mozc_user_dictionary_db(&udb);
                        let mut my_lines = String::new();
                        let mut imported_lines = String::new();
                        for d in dicts {
                            let is_ours = d.name == "SebType" || d.name == "SebType sync";
                            let dst = if is_ours {
                                &mut my_lines
                            } else {
                                &mut imported_lines
                            };
                            for w in d.entries {
                                dst.push_str(&sanitize_tsv_field(&w.reading));
                                dst.push('\t');
                                dst.push_str(&sanitize_tsv_field(&w.surface));
                                dst.push('\t');
                                dst.push_str(&w.pos_type.to_string());
                                if !w.comment.is_empty() {
                                    dst.push('\t');
                                    dst.push_str(&sanitize_tsv_field(&w.comment));
                                }
                                dst.push('\n');
                            }
                        }
                        let dst_my = udir.join("ja_my_words.tsv");
                        if !my_lines.is_empty() && !dst_my.exists() {
                            all_ok &= atomic_write_bytes(&dst_my, my_lines.as_bytes());
                        }
                        let dst_imp = udir.join("ja_imported").join("mozc_migrated.tsv");
                        if !imported_lines.is_empty() && !dst_imp.exists() {
                            all_ok &= atomic_write_bytes(&dst_imp, imported_lines.as_bytes());
                        }
                    }
                }
                _ => all_ok = false,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => all_ok = false,
        }

        // 4. Read config1.db space_character_form
        let legacy_cfg = mdir.join("config1.db");
        match fs::metadata(&legacy_cfg) {
            Ok(_) => match read_file_bytes(&legacy_cfg) {
                Ok(Some(cfg)) => {
                    if !cfg.is_empty() {
                        self.migrated_half_width_space =
                            Self::parse_mozc_config_half_width_space(&cfg);
                    }
                }
                _ => all_ok = false,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => all_ok = false,
        }

        if !all_ok {
            return;
        }

        let mut stamp_text = String::from("migrated=1\n");
        if let Some(hw) = self.migrated_half_width_space {
            stamp_text.push_str(if hw {
                "half_width_space=1\n"
            } else {
                "half_width_space=0\n"
            });
        }
        let _ = atomic_write_bytes(&stamp, stamp_text.as_bytes());
    }

    pub fn reload(&mut self) {
        let Ok(_lock) = ProfileLock::acquire_existing(&self.user_dir, LOCK_NAME) else {
            return;
        };
        // Flush dirty in-memory state before clearing so reloads never drop unsaved entries,
        // pending rollbacks, or transitions.
        let needs_own_flush = self.own_dirty || !self.pending_rollback_keys.is_empty();
        if !self.user_dir.is_empty() {
            if needs_own_flush {
                self.save_locked();
            } else if self.bigrams_dirty {
                self.save_bigrams();
            }
        }
        let prev_seqs: HashMap<(String, String), (i64, i32, u64)> = self
            .own
            .iter()
            .filter(|(_, e)| !e.deleted && e.seq > 0)
            .map(|(k, e)| (k.clone(), (e.last_time, e.commits, e.seq)))
            .collect();
        let keep_pending_own = self.own_dirty || !self.pending_rollback_keys.is_empty();
        let (pending_own, pending_rollbacks, pending_wal_writes) = if keep_pending_own {
            (
                std::mem::take(&mut self.own),
                std::mem::take(&mut self.pending_rollback_keys),
                self.wal_writes,
            )
        } else {
            (BTreeMap::new(), BTreeSet::new(), 0)
        };
        let keep_pending_bigrams = self.bigrams_dirty;
        let (pending_bigrams, pending_bigram_keys) = if keep_pending_bigrams {
            (
                std::mem::take(&mut self.bigrams),
                std::mem::take(&mut self.pending_bigram_keys),
            )
        } else {
            (BTreeMap::new(), BTreeSet::new())
        };

        self.own.clear();
        self.own_dirty = false;
        self.pending_rollback_keys.clear();
        self.synced.clear();
        self.user_words.clear();
        self.bigrams.clear();
        self.bigrams_dirty = false;
        self.pending_bigram_keys.clear();
        self.wal_writes = 0;
        self.dir_created = false;

        if self.user_dir.is_empty() {
            self.forgotten = JaForgottenState::default();
            if keep_pending_own {
                self.own = pending_own;
                self.own_dirty = true;
                self.pending_rollback_keys = pending_rollbacks;
                self.wal_writes = pending_wal_writes;
            }
            if keep_pending_bigrams {
                self.bigrams = pending_bigrams;
                self.pending_bigram_keys = pending_bigram_keys;
                self.bigrams_dirty = true;
            }
            self.rebuild_index();
            return;
        }

        let udir = PathBuf::from(&self.user_dir);

        // 1. Forgotten watermarks: read into a local result first so transient I/O errors
        //    preserve existing in-memory watermarks instead of reviving forgotten words.
        match read_file_bytes(&udir.join("ja_learned.forgotten")) {
            Ok(Some(fbuf)) => {
                self.forgotten = Self::parse_forgotten_bytes(&fbuf);
            }
            Ok(None) => {
                self.forgotten = JaForgottenState::default();
            }
            Err(_) => {}
        }

        // 2. Own ja_learned.tsv + ja_learned.wal (raw bytes, line-by-line)
        let apply_own = |own: &mut BTreeMap<(String, String), JaLearnedEntry>,
                         items: Vec<JaLearnedEntry>| {
            for e in items {
                let key = (e.reading.clone(), e.surface.clone());
                match own.get_mut(&key) {
                    None => {
                        own.insert(key, e);
                    }
                    Some(cur) => {
                        if should_replace_entry(cur, &e) {
                            *cur = e;
                        }
                    }
                }
            }
        };

        if let Ok(Some(buf)) = read_file_bytes(&udir.join("ja_learned.tsv")) {
            apply_own(&mut self.own, Self::parse_learned_tsv_bytes(&buf, false));
        }
        if let Ok(Some(buf)) = read_file_bytes(&udir.join("ja_learned.wal")) {
            // WAL ignores an incomplete trailing line without '\n' (crash safety).
            let wal_items = Self::parse_learned_tsv_bytes(&buf, true);
            self.wal_writes = wal_items.len() as i32;
            apply_own(&mut self.own, wal_items);
        }
        if keep_pending_own {
            for key in &pending_rollbacks {
                self.own.remove(key);
            }
            for (key, e) in pending_own {
                if pending_rollbacks.contains(&key) {
                    self.own.insert(key, e);
                    continue;
                }
                match self.own.get_mut(&key) {
                    None => {
                        self.own.insert(key, e);
                    }
                    Some(cur) => {
                        if should_replace_entry(cur, &e) {
                            *cur = e;
                        }
                    }
                }
            }
            self.own_dirty = true;
            self.pending_rollback_keys = pending_rollbacks;
            self.wal_writes = self.wal_writes.max(pending_wal_writes);
        }
        for (key, e) in &mut self.own {
            if !e.deleted && e.seq == 0 {
                if let Some(&(prev_time, prev_commits, prev_seq)) = prev_seqs.get(key) {
                    if e.last_time == prev_time && e.commits == prev_commits {
                        e.seq = prev_seq;
                    }
                }
            }
        }

        // 3. Other devices' synced records
        let sync_dir = udir.join("ja_learned");
        if sync_dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&sync_dir) {
                for ent in entries.flatten() {
                    let p = ent.path();
                    if !p.is_file() {
                        continue;
                    }
                    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                    if ext != "tsv" && ext != "txt" {
                        continue;
                    }
                    let Ok(Some(sbuf)) = read_file_bytes(&p) else {
                        continue;
                    };
                    let Some(dev) = p.file_stem().and_then(|s| s.to_str()).map(str::to_owned)
                    else {
                        continue;
                    };
                    let sv = sbuf.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&sbuf);
                    let parsed = if ext == "tsv" || sv.starts_with(Self::HEADER.as_bytes()) {
                        Self::parse_learned_tsv_bytes(&sbuf, false)
                    } else {
                        Self::parse_mozc_learned_txt_bytes(&sbuf)
                    };
                    self.synced.insert(dev, parsed);
                }
            }
        }
        let legacy_sync_dir = udir.join("mozc_learned");
        if legacy_sync_dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&legacy_sync_dir) {
                for ent in entries.flatten() {
                    let p = ent.path();
                    if !p.is_file() || p.extension().and_then(|e| e.to_str()) != Some("txt") {
                        continue;
                    }
                    let Some(dev) = p.file_stem().and_then(|s| s.to_str()).map(str::to_owned)
                    else {
                        continue;
                    };
                    if self.synced.contains_key(&dev) {
                        continue;
                    }
                    if let Ok(Some(sbuf)) = read_file_bytes(&p) {
                        self.synced
                            .insert(dev, Self::parse_mozc_learned_txt_bytes(&sbuf));
                    }
                }
            }
        }

        // 4. Static user dictionaries & bigrams
        self.load_user_word_files();
        if keep_pending_bigrams {
            self.bigrams = pending_bigrams;
            self.pending_bigram_keys = pending_bigram_keys;
            self.bigrams_dirty = true;
        } else {
            self.load_bigrams();
        }
        self.rebuild_index();
    }

    pub(super) fn append_wal(&mut self, e: &JaLearnedEntry) {
        if self.user_dir.is_empty() {
            return;
        }
        let udir = PathBuf::from(&self.user_dir);
        if !self.dir_created {
            if fs::create_dir_all(&udir).is_err() {
                return;
            }
            self.dir_created = true;
        }
        let Ok(_lock) = ProfileLock::acquire_existing(&self.user_dir, LOCK_NAME) else {
            return;
        };
        let wal_path = udir.join("ja_learned.wal");
        let line = format!(
            "{}\t{}\t{}\t{}\t{}\n",
            sanitize_tsv_field(&e.reading),
            sanitize_tsv_field(&e.surface),
            e.commits,
            e.last_time,
            if e.deleted { '1' } else { '0' }
        );
        if append_wal_line(&wal_path, &line).is_ok() {
            self.dir_created = true;
            self.wal_writes += 1;
            #[cfg(not(target_os = "android"))]
            if self.wal_writes >= Self::COMPACT_THRESHOLD {
                self.save_locked();
            }
        }
    }

    pub fn save(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
        let needs_own =
            self.own_dirty || self.wal_writes > 0 || !self.pending_rollback_keys.is_empty();
        if !needs_own && !self.bigrams_dirty {
            return;
        }
        let udir = Path::new(&self.user_dir);
        if !udir.exists() && fs::create_dir_all(udir).is_err() {
            return;
        }
        let Ok(_lock) = ProfileLock::acquire_existing(&self.user_dir, LOCK_NAME) else {
            return;
        };
        self.save_locked();
    }

    fn save_locked(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
        let udir = PathBuf::from(&self.user_dir);
        let tsv = udir.join("ja_learned.tsv");
        let wal = udir.join("ja_learned.wal");
        let needs_own =
            self.own_dirty || self.wal_writes > 0 || !self.pending_rollback_keys.is_empty();
        if needs_own {
            let forg_res = read_file_bytes(&udir.join("ja_learned.forgotten"));
            let tsv_res = read_file_bytes(&tsv);
            let wal_res = read_file_bytes(&wal);
            if let (Ok(forg_opt), Ok(tsv_opt), Ok(wal_opt)) = (forg_res, tsv_res, wal_res) {
                let now = self.now_sec();
                let max_valid_time = now.saturating_add(Self::MAX_FUTURE_SKEW);
                let mut effective_forgotten_here = if self.forgotten.here <= max_valid_time {
                    self.forgotten.here.max(0)
                } else {
                    0
                };
                let mut merged_from_disk = false;
                if let Some(fbuf) = forg_opt {
                    let disk_forg = Self::parse_forgotten_bytes(&fbuf);
                    if disk_forg.here <= max_valid_time && disk_forg.here > effective_forgotten_here
                    {
                        effective_forgotten_here = disk_forg.here;
                        self.forgotten.here = disk_forg.here;
                        merged_from_disk = true;
                    }
                }

                // Reconcile any concurrent instance's on-disk TSV + WAL entries under the lock
                // before compacting and removing the WAL.
                let mut disk_own: BTreeMap<(String, String), JaLearnedEntry> = BTreeMap::new();
                let apply_disk = |dst: &mut BTreeMap<(String, String), JaLearnedEntry>,
                                  items: Vec<JaLearnedEntry>| {
                    for e in items {
                        let key = (e.reading.clone(), e.surface.clone());
                        match dst.get_mut(&key) {
                            None => {
                                dst.insert(key, e);
                            }
                            Some(cur) => {
                                if should_replace_entry(cur, &e) {
                                    *cur = e;
                                }
                            }
                        }
                    }
                };
                if let Some(buf) = tsv_opt {
                    apply_disk(&mut disk_own, Self::parse_learned_tsv_bytes(&buf, false));
                }
                if let Some(buf) = wal_opt {
                    apply_disk(&mut disk_own, Self::parse_learned_tsv_bytes(&buf, true));
                }

                if effective_forgotten_here > 0 {
                    let before = self.own.len();
                    self.own
                        .retain(|_, e| e.last_time > effective_forgotten_here);
                    if self.own.len() != before {
                        merged_from_disk = true;
                    }
                }
                for (key, e) in disk_own {
                    if self.pending_rollback_keys.contains(&key) {
                        continue;
                    }
                    if effective_forgotten_here > 0 && e.last_time <= effective_forgotten_here {
                        continue;
                    }
                    match self.own.get_mut(&key) {
                        None => {
                            self.own.insert(key, e);
                            merged_from_disk = true;
                        }
                        Some(cur) => {
                            if should_replace_entry(cur, &e) {
                                *cur = e;
                                merged_from_disk = true;
                            }
                        }
                    }
                }

                let mut entries: Vec<JaLearnedEntry> = self.own.values().cloned().collect();
                if entries.len() > Self::MAX_LEARNED {
                    entries.sort_by(|a, b| {
                        b.last_time
                            .cmp(&a.last_time)
                            .then_with(|| b.seq.cmp(&a.seq))
                            .then_with(|| b.commits.cmp(&a.commits))
                    });
                    entries.truncate(Self::MAX_LEARNED);
                    self.own.clear();
                    for e in &entries {
                        self.own
                            .insert((e.reading.clone(), e.surface.clone()), e.clone());
                    }
                    merged_from_disk = true;
                }
                entries.sort_by(|a, b| {
                    a.reading
                        .cmp(&b.reading)
                        .then_with(|| a.surface.cmp(&b.surface))
                });
                if atomic_write_bytes(&tsv, Self::format_learned_tsv(&entries).as_bytes()) {
                    let _ = fs::remove_file(&wal);
                    self.wal_writes = 0;
                    self.own_dirty = false;
                    self.pending_rollback_keys.clear();
                    if merged_from_disk {
                        self.rebuild_index();
                    }
                }
            }
        }
        self.save_bigrams();
    }
}
