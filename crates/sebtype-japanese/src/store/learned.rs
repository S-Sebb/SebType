//! Learned unigram TSV/WAL parsing, CRDT index merging, learning, rollback, forget, and reading
//! lookups for [`JaStore`]. Apache-2.0, SebType.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use sebtype_core::storage::{
    atomic_write_bytes as core_atomic_write_bytes, parse_i32_strict, parse_i64_strict,
    read_file_bytes, sanitize_tsv_field, ProfileLock,
};

use crate::dict::{has_kana_text, hiragana_to_katakana, is_katakana_text, katakana_to_hiragana};

use super::{
    JaForgottenState, JaLearnedEntry, JaStore, JaUserMatch, LearnUndoRecord, TransitionUndoRecord,
    LOCK_NAME, POS_NOUN, POS_SUPPRESSION_WORD,
};

impl JaStore {
    pub fn parse_learned_tsv(content: &str) -> Vec<JaLearnedEntry> {
        Self::parse_learned_tsv_bytes(content.as_bytes(), false)
    }

    /// Parses raw TSV/WAL bytes line-by-line so invalid UTF-8 rows or (when `require_newline` is
    /// true) truncated trailing WAL lines are skipped without erasing valid learned words.
    pub fn parse_learned_tsv_bytes(
        mut content: &[u8],
        require_newline: bool,
    ) -> Vec<JaLearnedEntry> {
        let mut out = Vec::new();
        if let Some(rest) = content.strip_prefix(b"\xEF\xBB\xBF") {
            content = rest;
        }
        if let Some(rest) = content.strip_prefix(Self::HEADER.as_bytes()) {
            content = rest;
        }
        let mut pos = 0usize;
        while pos < content.len() {
            let (mut raw_line, next_pos) = match content[pos..].iter().position(|&b| b == b'\n') {
                Some(rel) => (&content[pos..pos + rel], pos + rel + 1),
                None => {
                    if require_newline {
                        break;
                    }
                    (&content[pos..], content.len())
                }
            };
            pos = next_pos;
            if let Some(stripped) = raw_line.strip_suffix(b"\r") {
                raw_line = stripped;
            }
            if raw_line.is_empty() || raw_line[0] == b'#' {
                continue;
            }
            let Ok(line) = std::str::from_utf8(raw_line) else {
                continue;
            };
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 4 || cols[0].is_empty() || cols[1].is_empty() {
                continue;
            }
            let Some(commits) = parse_i32_strict(cols[2]) else {
                continue;
            };
            let Some(last_time) = parse_i64_strict(cols[3]) else {
                continue;
            };
            let deleted = cols.len() >= 5 && (cols[4] == "1" || cols[4] == "true");
            out.push(JaLearnedEntry {
                reading: cols[0].to_owned(),
                surface: cols[1].to_owned(),
                commits,
                last_time,
                deleted,
                seq: 0,
            });
        }
        out
    }

    pub fn parse_mozc_learned_txt(content: &str) -> Vec<JaLearnedEntry> {
        Self::parse_mozc_learned_txt_bytes(content.as_bytes())
    }

    pub fn parse_mozc_learned_txt_bytes(mut content: &[u8]) -> Vec<JaLearnedEntry> {
        let mut out = Vec::new();
        if let Some(rest) = content.strip_prefix(b"\xEF\xBB\xBF") {
            content = rest;
        }
        let Some(rest) = content.strip_prefix(Self::MOZC_LEARNED_HEADER.as_bytes()) else {
            return out;
        };
        content = rest;
        let mut pos = 0usize;
        while pos < content.len() {
            let Some(rel) = content[pos..].iter().position(|&b| b == b'\n') else {
                break; // incomplete trailing line ignored
            };
            let mut raw_line = &content[pos..pos + rel];
            pos += rel + 1;
            if let Some(stripped) = raw_line.strip_suffix(b"\r") {
                raw_line = stripped;
            }
            let Ok(line) = std::str::from_utf8(raw_line) else {
                continue;
            };
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() != 3 || cols[0].is_empty() || cols[1].is_empty() {
                continue;
            }
            let Some(t) = parse_i64_strict(cols[2]) else {
                continue;
            };
            out.push(JaLearnedEntry {
                reading: cols[0].to_owned(),
                surface: cols[1].to_owned(),
                commits: 1,
                last_time: t,
                deleted: false,
                seq: 0,
            });
        }
        out
    }

    pub fn format_learned_tsv(entries: &[JaLearnedEntry]) -> String {
        let mut out = String::with_capacity(Self::HEADER.len() + entries.len() * 48);
        out.push_str(Self::HEADER);
        for e in entries {
            out.push_str(&sanitize_tsv_field(&e.reading));
            out.push('\t');
            out.push_str(&sanitize_tsv_field(&e.surface));
            out.push('\t');
            out.push_str(&e.commits.to_string());
            out.push('\t');
            out.push_str(&e.last_time.to_string());
            out.push('\t');
            out.push(if e.deleted { '1' } else { '0' });
            out.push('\n');
        }
        out
    }

    pub fn parse_forgotten(content: &str) -> JaForgottenState {
        JaForgottenState::parse(content)
    }

    pub fn parse_forgotten_bytes(content: &[u8]) -> JaForgottenState {
        JaForgottenState::parse_bytes(content)
    }

    pub fn format_forgotten(state: &JaForgottenState) -> String {
        state.format()
    }

    pub fn learn(
        &mut self,
        reading: &str,
        surface: &str,
        learning: bool,
        undo_out: Option<&mut LearnUndoRecord>,
    ) {
        if !learning || reading.is_empty() || surface.is_empty() {
            return;
        }
        let r = katakana_to_hiragana(reading);
        let s = surface.to_owned();
        let key = (r.clone(), s.clone());
        let prev = self.own.get(&key).cloned();
        if let Some(u) = undo_out {
            u.reading = r.clone();
            u.surface = s.clone();
            u.had_prev = prev.is_some();
            if let Some(ref pe) = prev {
                u.prev_entry = pe.clone();
            } else {
                u.prev_entry = JaLearnedEntry::default();
            }
        }
        let now = self.now_sec();
        let max_stamp = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let mut ts = now;
        if self.forgotten.here > 0 && self.forgotten.here < max_stamp && ts <= self.forgotten.here {
            ts = self.forgotten.here.saturating_add(1);
        }
        ts = ts.min(max_stamp);
        self.learn_seq = self.learn_seq.wrapping_add(1);
        let learn_seq = self.learn_seq;
        let entry = self.own.entry(key).or_default();
        if entry.deleted && entry.last_time <= max_stamp && ts <= entry.last_time {
            ts = entry.last_time.saturating_add(1);
        }
        ts = ts.min(max_stamp);
        entry.reading = r.clone();
        entry.surface = s.clone();
        entry.commits = if entry.deleted {
            1
        } else {
            entry.commits.saturating_add(1)
        };
        entry.last_time = ts;
        entry.seq = learn_seq;
        entry.deleted = false;
        let entry_clone = entry.clone();
        self.own_dirty = true;
        self.pending_rollback_keys.remove(&(r.clone(), s));
        self.append_wal(&entry_clone);
        self.rebuild_reading(&r);
    }

    pub fn rollback_learn(
        &mut self,
        learns: &[LearnUndoRecord],
        transitions: &[TransitionUndoRecord],
    ) {
        if learns.is_empty() && transitions.is_empty() {
            return;
        }
        let mut dirty_readings = BTreeSet::new();
        for rec in learns.iter().rev() {
            let key = (rec.reading.clone(), rec.surface.clone());
            if rec.had_prev {
                self.own.insert(key.clone(), rec.prev_entry.clone());
            } else {
                self.own.remove(&key);
            }
            self.pending_rollback_keys.insert(key);
            self.own_dirty = true;
            dirty_readings.insert(rec.reading.clone());
        }
        for rec in transitions.iter().rev() {
            let remove_prev = if let Some(inner) = self.bigrams.get_mut(&rec.prev_surface) {
                if let Some(val) = inner.get_mut(&rec.next_surface) {
                    if val.commits > 1 {
                        val.commits -= 1;
                    } else {
                        inner.remove(&rec.next_surface);
                    }
                    self.bigrams_dirty = true;
                }
                inner.is_empty()
            } else {
                false
            };
            if remove_prev {
                self.bigrams.remove(&rec.prev_surface);
            }
        }
        for r in &dirty_readings {
            self.rebuild_reading(r);
        }
        if !self.user_dir.is_empty() {
            self.save();
        }
    }

    pub fn remove_learned(&mut self, reading: &str, surface: &str) -> bool {
        if reading.is_empty() || surface.is_empty() {
            return false;
        }
        let r = katakana_to_hiragana(reading);
        let s = surface.to_owned();
        let mut found_learned = false;
        let mut existing_time = 0i64;
        if let Some(list) = self.by_reading.get(&r) {
            for m in list {
                if m.surface == s && m.learned && !m.my_word {
                    found_learned = true;
                    existing_time = m.last_time;
                    break;
                }
            }
        }
        if !found_learned {
            return false;
        }
        let now = self.now_sec();
        let max_stamp = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let mut ts = now;
        if self.forgotten.here > 0 && self.forgotten.here < max_stamp && ts <= self.forgotten.here {
            ts = self.forgotten.here.saturating_add(1);
        }
        if existing_time <= max_stamp {
            ts = ts.max(existing_time);
        }
        ts = ts.min(max_stamp);
        let entry = JaLearnedEntry {
            reading: r.clone(),
            surface: s.clone(),
            commits: 0,
            last_time: ts,
            deleted: true,
            seq: 0,
        };
        self.own.insert((r.clone(), s.clone()), entry.clone());
        self.own_dirty = true;
        self.pending_rollback_keys.remove(&(r.clone(), s.clone()));
        self.append_wal(&entry);
        let mut pruned_bigrams = self.bigrams.remove(&s).is_some();
        self.bigrams.retain(|_, nexts| {
            if nexts.remove(&s).is_some() {
                pruned_bigrams = true;
            }
            !nexts.is_empty()
        });
        if pruned_bigrams {
            self.bigrams_dirty = true;
            if !self.user_dir.is_empty() {
                if let Ok(_lock) = ProfileLock::acquire_existing(&self.user_dir, LOCK_NAME) {
                    self.save_bigrams();
                }
            }
        }
        self.rebuild_reading(&r);
        true
    }

    pub fn forget(&mut self) {
        self.forget_error.clear();
        let _lock = match ProfileLock::acquire_existing(&self.user_dir, LOCK_NAME) {
            Ok(l) => l,
            Err(err) => {
                self.forget_error = format!("failed to lock profile: {err}");
                return;
            }
        };
        let now = self.now_sec();
        let max_valid_time = now.saturating_add(Self::MAX_FUTURE_SKEW);
        // Sanitize existing in-memory watermarks against future-skew so a corrupt i64::MAX
        // watermark cannot permanently suppress subsequent learning.
        let mut next_forgotten = JaForgottenState::default();
        if self.forgotten.here <= max_valid_time {
            next_forgotten.here = self.forgotten.here.max(0);
        }
        for (dev, &ts) in &self.forgotten.devices {
            if ts > 0 && ts <= max_valid_time {
                next_forgotten.devices.insert(dev.clone(), ts);
            }
        }

        if !self.user_dir.is_empty() {
            let forg_path = Path::new(&self.user_dir).join("ja_learned.forgotten");
            match read_file_bytes(&forg_path) {
                Ok(Some(fbuf)) => {
                    let disk_forg = Self::parse_forgotten_bytes(&fbuf);
                    if disk_forg.here <= max_valid_time {
                        next_forgotten.here = next_forgotten.here.max(disk_forg.here);
                    }
                    for (dev, ts) in disk_forg.devices {
                        if ts > 0 && ts <= max_valid_time {
                            let slot = next_forgotten.devices.entry(dev).or_insert(0);
                            *slot = (*slot).max(ts);
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    self.forget_error = format!("failed to read ja_learned.forgotten: {err}");
                    return;
                }
            }
        }

        let mut max_own_time = 0i64;
        for e in self.own.values() {
            if e.last_time <= max_valid_time {
                max_own_time = max_own_time.max(e.last_time);
            }
        }
        next_forgotten.here = next_forgotten.here.max(now).max(max_own_time);
        for (dev, items) in &self.synced {
            let mut latest = next_forgotten.devices.get(dev).copied().unwrap_or(0);
            for e in items {
                if e.last_time <= max_valid_time {
                    latest = latest.max(e.last_time);
                }
            }
            if latest > 0 {
                next_forgotten.devices.insert(dev.clone(), latest);
            }
        }

        // Persist watermarks BEFORE deleting local learned files (fail closed).
        if !self.user_dir.is_empty() {
            let forg_path = Path::new(&self.user_dir).join("ja_learned.forgotten");
            if let Err(err) = core_atomic_write_bytes(
                &forg_path,
                Self::format_forgotten(&next_forgotten).as_bytes(),
            ) {
                self.forget_error = format!("failed to write {}: {err}", forg_path.display());
                return;
            }
        }

        self.forgotten = next_forgotten;
        self.own.clear();
        self.own_dirty = false;
        self.pending_rollback_keys.clear();
        self.bigrams.clear();
        self.bigrams_dirty = false;
        self.wal_writes = 0;
        self.dir_created = false;

        if !self.user_dir.is_empty() {
            let udir = Path::new(&self.user_dir);
            let mut rm_file = |p: PathBuf| {
                if let Err(err) = fs::remove_file(&p) {
                    if err.kind() != std::io::ErrorKind::NotFound && self.forget_error.is_empty() {
                        self.forget_error = format!("failed to remove {}: {err}", p.display());
                    }
                }
            };
            rm_file(udir.join("ja_learned.tsv"));
            rm_file(udir.join("ja_learned.tsv.tmp"));
            rm_file(udir.join("ja_learned.wal"));
            rm_file(udir.join("ja_bigrams.tsv"));
            rm_file(udir.join("ja_bigrams.tsv.tmp"));
        }
        self.rebuild_index();
    }

    pub(super) fn rebuild_index(&mut self) {
        self.by_reading.clear();
        self.ordered_by_reading.clear();
        self.suppressed.clear();
        self.synced_by_reading.clear();
        self.user_words_by_reading.clear();

        for (dev, items) in &self.synced {
            for e in items {
                self.synced_by_reading
                    .entry(e.reading.clone())
                    .or_default()
                    .push((dev.clone(), e.clone()));
            }
        }
        for w in &self.user_words {
            if w.pos_type == POS_SUPPRESSION_WORD {
                self.suppressed
                    .insert((w.reading.clone(), w.surface.clone()));
            } else {
                self.user_words_by_reading
                    .entry(w.reading.clone())
                    .or_default()
                    .push(w.clone());
            }
        }

        let mut readings = BTreeSet::new();
        for (r, _) in self.own.keys() {
            readings.insert(r.clone());
        }
        for r in self.synced_by_reading.keys() {
            readings.insert(r.clone());
        }
        for r in self.user_words_by_reading.keys() {
            readings.insert(r.clone());
        }
        for r in readings {
            self.rebuild_reading(&r);
        }
    }

    fn rebuild_reading(&mut self, reading: &str) {
        let now = self.now_sec();
        let max_valid_time = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let valid_time = |t: i64| t >= Self::EARLIEST_TIME && t <= max_valid_time;

        #[derive(Default)]
        struct MergedState {
            live_commits: i32,
            max_live_time: i64,
            max_live_seq: u64,
            max_delete_time: i64,
        }
        let mut merged: BTreeMap<String, MergedState> = BTreeMap::new();

        let mut merge_one = |e: &JaLearnedEntry, cutoff: i64| {
            if !valid_time(e.last_time) {
                return;
            }
            if cutoff > 0 && e.last_time <= cutoff {
                return;
            }
            let st = merged.entry(e.surface.clone()).or_default();
            if e.deleted {
                st.max_delete_time = st.max_delete_time.max(e.last_time);
            } else {
                st.live_commits = st.live_commits.saturating_add(e.commits.max(1));
                if e.last_time > st.max_live_time {
                    st.max_live_time = e.last_time;
                    st.max_live_seq = e.seq;
                } else if e.last_time == st.max_live_time {
                    st.max_live_seq = st.max_live_seq.max(e.seq);
                }
            }
        };

        for ((r, _), e) in self.own.range((reading.to_owned(), String::new())..) {
            if r != reading {
                break;
            }
            merge_one(e, self.forgotten.here);
        }
        if let Some(list) = self.synced_by_reading.get(reading) {
            for (dev, e) in list {
                let cutoff = self.forgotten.devices.get(dev).copied().unwrap_or(0);
                merge_one(e, cutoff);
            }
        }

        let mut vec: Vec<JaUserMatch> = Vec::new();
        for (surface, st) in merged {
            if st.live_commits <= 0 || st.max_delete_time >= st.max_live_time {
                continue;
            }
            vec.push(JaUserMatch {
                reading: reading.to_owned(),
                surface,
                comment: String::new(),
                pos_type: POS_NOUN,
                commits: st.live_commits,
                last_time: st.max_live_time,
                seq: st.max_live_seq,
                learned: true,
                my_word: false,
            });
        }

        if let Some(uwords) = self.user_words_by_reading.get(reading) {
            for w in uwords {
                let mut updated = false;
                for m in &mut vec {
                    if m.surface == w.surface {
                        m.pos_type = w.pos_type;
                        if !w.comment.is_empty() {
                            m.comment = w.comment.clone();
                        }
                        m.my_word = m.my_word || w.my_word;
                        updated = true;
                        break;
                    }
                }
                if !updated {
                    vec.push(JaUserMatch {
                        reading: w.reading.clone(),
                        surface: w.surface.clone(),
                        comment: w.comment.clone(),
                        pos_type: w.pos_type,
                        commits: if w.my_word { 5 } else { 1 },
                        last_time: 0,
                        seq: 0,
                        learned: w.my_word,
                        my_word: w.my_word,
                    });
                }
            }
        }

        vec.retain(|m| {
            !self
                .suppressed
                .contains(&(reading.to_owned(), m.surface.clone()))
        });
        if vec.is_empty() {
            self.by_reading.remove(reading);
            self.ordered_by_reading.remove(reading);
            return;
        }
        vec.sort_by(|a, b| {
            b.my_word
                .cmp(&a.my_word)
                .then_with(|| b.last_time.cmp(&a.last_time))
                .then_with(|| b.seq.cmp(&a.seq))
                .then_with(|| b.commits.cmp(&a.commits))
                .then_with(|| a.surface.cmp(&b.surface))
        });
        self.by_reading.insert(reading.to_owned(), vec.clone());
        self.ordered_by_reading.insert(reading.to_owned(), vec);
    }

    pub fn lookup_exact(&self, reading: &str) -> Vec<JaUserMatch> {
        self.by_reading.get(reading).cloned().unwrap_or_default()
    }

    pub fn lookup_prefix(
        &self,
        reading_prefix: &str,
        max_results: usize,
        katakana_first: bool,
    ) -> Vec<JaUserMatch> {
        let mut out = Vec::new();
        if reading_prefix.is_empty() || max_results == 0 {
            return out;
        }
        let rank_order = |a: &JaUserMatch, b: &JaUserMatch| {
            b.my_word
                .cmp(&a.my_word)
                .then_with(|| b.last_time.cmp(&a.last_time))
                .then_with(|| b.seq.cmp(&a.seq))
                .then_with(|| b.commits.cmp(&a.commits))
                .then_with(|| a.reading.len().cmp(&b.reading.len()))
        };

        if katakana_first && has_kana_text(reading_prefix) {
            let exact_kata = hiragana_to_katakana(reading_prefix);
            let mut kata_out = Vec::new();
            let mut other_out = Vec::new();
            let cap = max_results.saturating_mul(4);
            for (k, v) in self.ordered_by_reading.range(reading_prefix.to_owned()..) {
                if !k.starts_with(reading_prefix) {
                    break;
                }
                for m in v {
                    if m.surface == exact_kata || is_katakana_text(&m.surface) {
                        if kata_out.len() < cap {
                            kata_out.push(m.clone());
                        }
                    } else if other_out.len() < cap {
                        other_out.push(m.clone());
                    }
                    if kata_out.len() >= cap {
                        break;
                    }
                }
                if kata_out.len() >= cap {
                    break;
                }
            }
            kata_out.sort_by(rank_order);
            other_out.sort_by(rank_order);
            out.reserve(max_results.min(kata_out.len() + other_out.len()));
            for m in kata_out.into_iter().chain(other_out) {
                if out.len() >= max_results {
                    break;
                }
                out.push(m);
            }
            return out;
        }

        let cap = max_results.saturating_mul(4);
        for (k, v) in self.ordered_by_reading.range(reading_prefix.to_owned()..) {
            if !k.starts_with(reading_prefix) {
                break;
            }
            for m in v {
                out.push(m.clone());
                if out.len() >= cap {
                    break;
                }
            }
            if out.len() >= cap {
                break;
            }
        }
        out.sort_by(rank_order);
        out.truncate(max_results);
        out
    }

    pub fn is_suppressed(&self, reading: &str, surface: &str) -> bool {
        self.suppressed
            .contains(&(reading.to_owned(), surface.to_owned()))
    }
}
