// SebType core: Wubi 86 user learning store, My words integration, and CRDT sync merge. Apache-2.0, SebType.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use sebtype_core::storage::{
    append_wal_line, atomic_write_str, has_control_char, now_sec, parse_i64_strict,
    read_file_bytes, trim_ascii_ws, ProfileLock, EARLIEST_VALID_TIMESTAMP, MAX_FUTURE_SKEW_SECS,
};
pub use sebtype_core::storage::{ForgottenState, StoreClock};

use crate::dict::{is_all_han, is_valid_wubi_code, is_valid_wubi_pattern, WubiDict};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LearnedEntry {
    /// 1..4 char `'a'..='y'` Wubi 86 code.
    pub code: String,
    /// Simplified UTF-8 text.
    pub text: String,
    pub commits: i32,
    pub last_time: i64,
    pub deleted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserMatch {
    pub text: String,
    pub code: String,
    pub commits: i32,
    pub last_time: i64,
    pub weight: i32,
    /// True for learned words and My words.
    pub learned: bool,
    pub my_word: bool,
}

#[derive(Clone, Debug)]
struct CustomEntry {
    code: String,
    text: String,
    weight: i32,
    my_word: bool,
}

const LOCK_NAME: &str = "wb86_learned.lock";

fn merge_entry_into(dst: &mut BTreeMap<(String, String), LearnedEntry>, e: LearnedEntry) {
    let key = (e.code.clone(), e.text.clone());
    match dst.get_mut(&key) {
        None => {
            dst.insert(key, e);
        }
        Some(cur) => {
            if e.last_time > cur.last_time {
                *cur = e;
            } else if e.last_time == cur.last_time {
                if e.deleted && !cur.deleted {
                    *cur = e;
                } else if e.deleted == cur.deleted && e.commits > cur.commits {
                    cur.commits = e.commits;
                }
            }
        }
    }
}

fn wildcard_matches(code: &str, pattern: &str) -> bool {
    let cb = code.as_bytes();
    let pb = pattern.as_bytes();
    if cb.len() < pb.len() {
        return false;
    }
    for i in 0..pb.len() {
        if pb[i] != b'z' && cb[i] != pb[i] {
            return false;
        }
    }
    true
}

fn sort_matches(v: &mut [UserMatch]) {
    v.sort_by(|a, b| {
        b.my_word.cmp(&a.my_word).then_with(|| {
            if a.my_word {
                b.weight.cmp(&a.weight).then_with(|| a.text.cmp(&b.text))
            } else {
                b.learned
                    .cmp(&a.learned)
                    .then_with(|| b.last_time.cmp(&a.last_time))
                    .then_with(|| b.commits.cmp(&a.commits))
                    .then_with(|| b.weight.cmp(&a.weight))
                    .then_with(|| a.text.cmp(&b.text))
            }
        })
    });
}

#[derive(Default)]
pub struct WubiStore {
    user_dir: String,
    clock: Option<StoreClock>,
    forget_error: String,

    own: BTreeMap<(String, String), LearnedEntry>,
    synced: BTreeMap<String, Vec<LearnedEntry>>,
    synced_by_code: HashMap<String, Vec<(String, LearnedEntry)>>,
    forgotten: ForgottenState,
    wal_writes: i32,

    my_words: Vec<CustomEntry>,
    custom_by_code: HashMap<String, Vec<CustomEntry>>,
    by_code: HashMap<String, Vec<UserMatch>>,
}

impl WubiStore {
    pub const HEADER: &'static str = "# SebType wb86_learned 1\n";
    pub const MAX_LEARNED: usize = 20_000;
    pub const EARLIEST_TIME: i64 = EARLIEST_VALID_TIMESTAMP;
    pub const MAX_FUTURE_SKEW: i64 = MAX_FUTURE_SKEW_SECS;
    pub const COMPACT_THRESHOLD: i32 = 64;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn init(&mut self, user_dir: impl Into<String>, dict: Option<&WubiDict>, clock: Option<StoreClock>) {
        self.user_dir = user_dir.into();
        self.clock = clock;
        self.reload(dict);
    }

    pub fn forget_error(&self) -> &str {
        &self.forget_error
    }

    fn now_sec(&self) -> i64 {
        now_sec(self.clock.as_ref())
    }

    pub fn parse_learned_tsv(content: &str) -> Vec<LearnedEntry> {
        Self::parse_learned_tsv_bytes(content.as_bytes())
    }

    pub fn parse_learned_tsv_bytes(content: &[u8]) -> Vec<LearnedEntry> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos < content.len() {
            let Some(rel_nl) = content[pos..].iter().position(|&b| b == b'\n') else {
                break; // ignore truncated trailing line without newline
            };
            let nl = pos + rel_nl;
            let mut raw_line = &content[pos..nl];
            pos = nl + 1;
            if let Some(stripped) = raw_line.strip_suffix(b"\r") {
                raw_line = stripped;
            }
            if raw_line.is_empty() || raw_line[0] == b'#' {
                continue;
            }
            let Ok(line) = std::str::from_utf8(raw_line) else {
                continue;
            };
            let mut parts = line.split('\t');
            let (Some(p0), Some(p1), Some(p2), Some(p3), Some(p4), None) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            ) else {
                continue;
            };
            let code = trim_ascii_ws(p0);
            let text = p1;
            if !is_valid_wubi_code(code) || text.is_empty() {
                continue;
            }
            let Some(commits) = parse_i64_strict(p2) else {
                continue;
            };
            let Some(last_time) = parse_i64_strict(p3) else {
                continue;
            };
            let Some(del) = parse_i64_strict(p4) else {
                continue;
            };
            out.push(LearnedEntry {
                code: code.to_owned(),
                text: text.to_owned(),
                commits: commits.clamp(0, i32::MAX as i64) as i32,
                last_time,
                deleted: del != 0,
            });
        }
        out
    }

    pub fn format_learned_tsv(entries: &[LearnedEntry]) -> String {
        let mut sorted: Vec<&LearnedEntry> = entries.iter().collect();
        sorted.sort_by(|a, b| a.code.cmp(&b.code).then_with(|| a.text.cmp(&b.text)));
        let mut out = String::with_capacity(Self::HEADER.len() + sorted.len() * 48);
        out.push_str(Self::HEADER);
        for e in sorted {
            out.push_str(&e.code);
            out.push('\t');
            out.push_str(&e.text);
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

    pub fn parse_forgotten(content: &str) -> ForgottenState {
        ForgottenState::parse(content)
    }

    pub fn parse_forgotten_bytes(content: &[u8]) -> ForgottenState {
        ForgottenState::parse_bytes(content)
    }

    pub fn format_forgotten(state: &ForgottenState) -> String {
        state.format()
    }

    pub fn reload(&mut self, dict: Option<&WubiDict>) {
        self.own.clear();
        self.synced.clear();
        self.my_words.clear();
        self.wal_writes = 0;

        if self.user_dir.is_empty() {
            self.forgotten = ForgottenState::default();
            self.rebuild_index();
            return;
        }

        let dir = PathBuf::from(&self.user_dir);
        let lock_res = ProfileLock::acquire(&self.user_dir, LOCK_NAME);
        let lock_ok = lock_res.is_ok();

        // 1. Forgotten watermarks: read into a local result first so a transient I/O error
        //    preserves existing in-memory watermarks instead of reviving forgotten entries.
        let forg_res = read_file_bytes(&dir.join("wb86_learned.forgotten"));
        match &forg_res {
            Ok(Some(forg_data)) if !forg_data.is_empty() => {
                self.forgotten = Self::parse_forgotten_bytes(forg_data);
            }
            Ok(_) => {
                self.forgotten = ForgottenState::default();
            }
            Err(_) => {}
        }

        // 2. Own wb86_learned.tsv + WAL replay
        let tsv_res = read_file_bytes(&dir.join("wb86_learned.tsv"));
        if let Ok(Some(tsv_data)) = &tsv_res {
            for e in Self::parse_learned_tsv_bytes(tsv_data) {
                merge_entry_into(&mut self.own, e);
            }
        }
        let wal_res = read_file_bytes(&dir.join("wb86_learned.wal"));
        let mut had_wal = false;
        if let Ok(Some(wal_data)) = &wal_res {
            had_wal = !wal_data.is_empty();
            for e in Self::parse_learned_tsv_bytes(wal_data) {
                merge_entry_into(&mut self.own, e);
            }
        }
        if lock_ok && had_wal && forg_res.is_ok() && tsv_res.is_ok() && wal_res.is_ok() {
            self.save_locked();
        }
        drop(lock_res);

        // 3. Synced devices' wb86_learned.txt (follows symlinked device dirs, matching C++ fs::is_directory)
        let sync_root = dir.join("sync");
        if let Ok(entries) = fs::read_dir(&sync_root) {
            for ent in entries.flatten() {
                if !ent.path().is_dir() {
                    continue;
                }
                let dev = ent.file_name().to_string_lossy().into_owned();
                if dev.is_empty() {
                    continue;
                }
                if let Ok(Some(wb_txt)) = read_file_bytes(&ent.path().join("wb86_learned.txt")) {
                    if !wb_txt.is_empty() {
                        let parsed = Self::parse_learned_tsv_bytes(&wb_txt);
                        self.synced.entry(dev).or_default().extend(parsed);
                    }
                }
            }
        }

        // 4. Shared My words (zh_my_words.tsv, auto-encoded to Wubi 86)
        self.load_shared_zh_my_words(dict);

        self.rebuild_index();
    }

    fn load_shared_zh_my_words(&mut self, dict: Option<&WubiDict>) {
        if self.user_dir.is_empty() {
            return;
        }
        let Some(dict) = dict else {
            return;
        };
        let Ok(Some(content)) = read_file_bytes(&Path::new(&self.user_dir).join("zh_my_words.tsv"))
        else {
            return;
        };
        for raw_line in content.split(|&b| b == b'\n') {
            let raw_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            if raw_line.is_empty() || raw_line[0] == b'#' {
                continue;
            }
            let Ok(line) = std::str::from_utf8(raw_line) else {
                continue;
            };
            let Some((p0, rest)) = line.split_once('\t') else {
                continue;
            };
            let word = trim_ascii_ws(p0);
            if word.is_empty() {
                continue;
            }
            let mut weight = 1000i64;
            if let Some((_, p2)) = rest.split_once('\t') {
                if let Some(parsed) = parse_i64_strict(trim_ascii_ws(p2)) {
                    weight = parsed;
                }
            }
            // Derive canonical Wubi 86 code for Han phrases; never treat Pinyin column as Wubi code.
            if !is_all_han(word) {
                continue;
            }
            let code = dict.encode_phrase(word);
            if !is_valid_wubi_code(&code) {
                continue;
            }
            self.my_words.push(CustomEntry {
                code,
                text: word.to_owned(),
                weight: weight.clamp(0, i32::MAX as i64) as i32,
                my_word: true,
            });
        }
    }

    fn rebuild_index(&mut self) {
        self.by_code.clear();
        self.synced_by_code.clear();
        self.custom_by_code.clear();

        for (dev, entries) in &self.synced {
            for e in entries {
                self.synced_by_code
                    .entry(e.code.clone())
                    .or_default()
                    .push((dev.clone(), e.clone()));
            }
        }
        for ce in &self.my_words {
            self.custom_by_code
                .entry(ce.code.clone())
                .or_default()
                .push(ce.clone());
        }

        let mut all_codes: HashSet<String> =
            HashSet::with_capacity(self.own.len() + self.synced_by_code.len() + self.custom_by_code.len());
        for (code, _) in self.own.keys() {
            all_codes.insert(code.clone());
        }
        for code in self.synced_by_code.keys() {
            all_codes.insert(code.clone());
        }
        for code in self.custom_by_code.keys() {
            all_codes.insert(code.clone());
        }

        for code in all_codes {
            self.update_code_index(&code);
        }
    }

    fn update_code_index(&mut self, code: &str) {
        let now = self.now_sec();
        let max_valid_time = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let valid_time = |t: i64| t >= Self::EARLIEST_TIME && t <= max_valid_time;

        #[derive(Clone, Copy, Default)]
        struct SourceRec {
            commits: i32,
            last_time: i64,
            deleted: bool,
        }
        let mut merged: BTreeMap<String, BTreeMap<String, SourceRec>> = BTreeMap::new();

        for ((c, _), e) in self.own.range((code.to_owned(), String::new())..) {
            if c != code {
                break;
            }
            if !valid_time(e.last_time) || e.last_time <= self.forgotten.here {
                continue;
            }
            merged.entry(e.text.clone()).or_default().insert(
                "__own__".to_owned(),
                SourceRec {
                    commits: e.commits,
                    last_time: e.last_time,
                    deleted: e.deleted,
                },
            );
        }

        if let Some(list) = self.synced_by_code.get(code) {
            for (dev, e) in list {
                if !valid_time(e.last_time) {
                    continue;
                }
                if let Some(&ft) = self.forgotten.devices.get(dev) {
                    if e.last_time <= ft {
                        continue;
                    }
                }
                let rec = merged
                    .entry(e.text.clone())
                    .or_default()
                    .entry(dev.clone())
                    .or_default();
                if e.last_time >= rec.last_time {
                    *rec = SourceRec {
                        commits: e.commits,
                        last_time: e.last_time,
                        deleted: e.deleted,
                    };
                }
            }
        }

        let mut matches = Vec::new();
        for (text, sources) in merged {
            let mut newest_time = 0i64;
            let mut newest_deleted = false;
            let mut sum_commits = 0i64;
            for r in sources.values() {
                if r.last_time > newest_time || (r.last_time == newest_time && r.deleted) {
                    newest_time = r.last_time;
                    newest_deleted = r.deleted;
                }
                if !r.deleted {
                    sum_commits += r.commits as i64;
                }
            }
            if newest_deleted || sum_commits <= 0 {
                continue;
            }
            matches.push(UserMatch {
                text,
                code: code.to_owned(),
                commits: sum_commits.min(i32::MAX as i64) as i32,
                last_time: newest_time,
                weight: 0,
                learned: true,
                my_word: false,
            });
        }

        if let Some(custom_list) = self.custom_by_code.get(code) {
            for ce in custom_list {
                if let Some(existing) = matches.iter_mut().find(|m| m.text == ce.text) {
                    if ce.my_word {
                        existing.my_word = true;
                        existing.learned = true;
                        existing.weight = existing.weight.max(ce.weight);
                    } else {
                        existing.weight = existing.weight.max(ce.weight);
                    }
                } else {
                    matches.push(UserMatch {
                        text: ce.text.clone(),
                        code: code.to_owned(),
                        commits: 0,
                        last_time: 0,
                        weight: ce.weight,
                        learned: ce.my_word,
                        my_word: ce.my_word,
                    });
                }
            }
        }

        if matches.is_empty() {
            self.by_code.remove(code);
        } else {
            sort_matches(&mut matches);
            self.by_code.insert(code.to_owned(), matches);
        }
    }

    fn append_wal(&mut self, e: &LearnedEntry) {
        if self.user_dir.is_empty() {
            return;
        }
        let Ok(_lock) = ProfileLock::acquire(&self.user_dir, LOCK_NAME) else {
            return;
        };
        let wal = Path::new(&self.user_dir).join("wb86_learned.wal");
        let line = format!(
            "{}\t{}\t{}\t{}\t{}\n",
            e.code,
            e.text,
            e.commits,
            e.last_time,
            if e.deleted { '1' } else { '0' }
        );
        if append_wal_line(&wal, &line).is_ok() {
            self.wal_writes += 1;
            if self.wal_writes >= Self::COMPACT_THRESHOLD {
                self.save_locked();
            }
        }
    }

    pub fn save(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
        let Ok(_lock) = ProfileLock::acquire(&self.user_dir, LOCK_NAME) else {
            return;
        };
        self.save_locked();
    }

    fn save_locked(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
        let dir = PathBuf::from(&self.user_dir);

        // Preserve existing files on non-NotFound I/O errors instead of overwriting with partial state.
        let Ok(forg_opt) = read_file_bytes(&dir.join("wb86_learned.forgotten")) else {
            return;
        };
        let Ok(tsv_opt) = read_file_bytes(&dir.join("wb86_learned.tsv")) else {
            return;
        };
        let Ok(wal_opt) = read_file_bytes(&dir.join("wb86_learned.wal")) else {
            return;
        };

        if let Some(forg_data) = forg_opt {
            if !forg_data.is_empty() {
                let disk_forg = Self::parse_forgotten_bytes(&forg_data);
                self.forgotten.here = self.forgotten.here.max(disk_forg.here);
                for (dev, t) in disk_forg.devices {
                    let cur = self.forgotten.devices.entry(dev).or_insert(0);
                    *cur = (*cur).max(t);
                }
            }
        }

        let before_size = self.own.len();
        let mut purged_stale = false;
        let here = self.forgotten.here;
        self.own.retain(|_, e| {
            if e.last_time <= here {
                purged_stale = true;
                false
            } else {
                true
            }
        });

        let mut merged_from_disk = false;
        let mut merge_disk = |entries: Vec<LearnedEntry>| {
            for e in entries {
                if e.last_time <= here {
                    continue;
                }
                let key = (e.code.clone(), e.text.clone());
                let needs = match self.own.get(&key) {
                    None => true,
                    Some(cur) => {
                        e.last_time > cur.last_time
                            || (e.last_time == cur.last_time
                                && (e.deleted != cur.deleted || e.commits > cur.commits))
                    }
                };
                if needs {
                    merge_entry_into(&mut self.own, e);
                    merged_from_disk = true;
                }
            }
        };
        if let Some(tsv_data) = tsv_opt {
            merge_disk(Self::parse_learned_tsv_bytes(&tsv_data));
        }
        if let Some(wal_data) = wal_opt {
            merge_disk(Self::parse_learned_tsv_bytes(&wal_data));
        }

        let mut live = Vec::with_capacity(self.own.len());
        let mut tombstones = Vec::new();
        for e in self.own.values() {
            if e.deleted {
                tombstones.push(e.clone());
            } else {
                live.push(e.clone());
            }
        }
        if live.len() > Self::MAX_LEARNED {
            live.sort_by(|a, b| {
                b.last_time
                    .cmp(&a.last_time)
                    .then_with(|| b.commits.cmp(&a.commits))
            });
            live.truncate(Self::MAX_LEARNED);
            self.own.clear();
            for e in &live {
                self.own.insert((e.code.clone(), e.text.clone()), e.clone());
            }
            for e in &tombstones {
                self.own.insert((e.code.clone(), e.text.clone()), e.clone());
            }
        }
        let mut all = Vec::with_capacity(live.len() + tombstones.len());
        all.extend(live);
        all.extend(tombstones);

        if atomic_write_str(&dir.join("wb86_learned.tsv"), &Self::format_learned_tsv(&all)).is_ok() {
            let _ = fs::remove_file(dir.join("wb86_learned.wal"));
            self.wal_writes = 0;
        }
        if merged_from_disk || purged_stale || self.own.len() != before_size {
            self.rebuild_index();
        }
    }

    pub fn learn(
        &mut self,
        raw_code: &str,
        simplified_text: &str,
        learning: bool,
        dict: Option<&WubiDict>,
    ) {
        if !learning
            || simplified_text.is_empty()
            || has_control_char(raw_code)
            || has_control_char(simplified_text)
        {
            return;
        }
        let code = if is_valid_wubi_code(raw_code) {
            raw_code.to_owned()
        } else {
            let Some(dict) = dict else {
                return;
            };
            let encoded = dict.encode_phrase(simplified_text);
            if !is_valid_wubi_code(&encoded) {
                return;
            }
            encoded
        };

        let now = self.now_sec();
        let max_stamp = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let mut stamp = now;
        for ((c, _), e) in self.own.range((code.clone(), String::new())..) {
            if c != &code {
                break;
            }
            if !e.deleted && e.last_time <= max_stamp && e.last_time >= stamp {
                stamp = e.last_time.saturating_add(1);
            }
        }
        if self.forgotten.here > 0 && self.forgotten.here < max_stamp && stamp <= self.forgotten.here
        {
            stamp = self.forgotten.here.saturating_add(1);
        }
        stamp = stamp.min(max_stamp);

        let key = (code.clone(), simplified_text.to_owned());
        let entry_clone = match self.own.get_mut(&key) {
            None => {
                let entry = LearnedEntry {
                    code: code.clone(),
                    text: simplified_text.to_owned(),
                    commits: 1,
                    last_time: stamp,
                    deleted: false,
                };
                self.own.insert(key, entry.clone());
                entry
            }
            Some(entry) => {
                let prev_valid = entry.last_time <= max_stamp;
                if entry.deleted {
                    entry.commits = 1;
                    if prev_valid {
                        stamp = stamp.max(entry.last_time.saturating_add(1)).min(max_stamp);
                    }
                } else if entry.commits < i32::MAX {
                    entry.commits += 1;
                }
                entry.last_time = if prev_valid {
                    stamp.max(entry.last_time)
                } else {
                    stamp
                };
                entry.deleted = false;
                entry.clone()
            }
        };
        self.append_wal(&entry_clone);
        self.update_code_index(&code);
    }

    pub fn remove_learned(&mut self, code: &str, simplified_text: &str) -> bool {
        if !is_valid_wubi_code(code) || simplified_text.is_empty() {
            return false;
        }
        let matches = self.lookup_exact(code);
        let found = matches
            .iter()
            .any(|m| m.text == simplified_text && m.learned && !m.my_word);
        if !found {
            return false;
        }

        let now = self.now_sec();
        let max_stamp = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let mut max_accepted_time = 0i64;
        if let Some(list) = self.synced_by_code.get(code) {
            for (dev, se) in list {
                if se.text != simplified_text || se.deleted {
                    continue;
                }
                if se.last_time < Self::EARLIEST_TIME || se.last_time > max_stamp {
                    continue;
                }
                if let Some(&ft) = self.forgotten.devices.get(dev) {
                    if se.last_time <= ft {
                        continue;
                    }
                }
                max_accepted_time = max_accepted_time.max(se.last_time);
            }
        }

        let key = (code.to_owned(), simplified_text.to_owned());
        let prev_last = self
            .own
            .get(&key)
            .map_or(0, |e| e.last_time.min(max_stamp));
        let mut stamp = now
            .max(prev_last.saturating_add(1))
            .max(max_accepted_time);
        if self.forgotten.here > 0 && self.forgotten.here < max_stamp && stamp <= self.forgotten.here
        {
            stamp = self.forgotten.here.saturating_add(1);
        }
        let entry = LearnedEntry {
            code: code.to_owned(),
            text: simplified_text.to_owned(),
            commits: 0,
            last_time: stamp.min(max_stamp),
            deleted: true,
        };
        self.own.insert(key, entry.clone());
        self.append_wal(&entry);
        self.update_code_index(code);
        true
    }

    pub fn forget(&mut self) {
        self.forget_error.clear();
        let _lock = match ProfileLock::acquire(&self.user_dir, LOCK_NAME) {
            Ok(lock) => lock,
            Err(err) => {
                self.forget_error = format!("lock {LOCK_NAME}: {err}");
                return;
            }
        };
        let now = self.now_sec();
        let max_valid_time = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let mut max_own_time = now;
        for e in self.own.values() {
            if e.last_time <= max_valid_time {
                max_own_time = max_own_time.max(e.last_time);
            }
        }

        if !self.user_dir.is_empty() {
            let dir = PathBuf::from(&self.user_dir);
            let forg_res = read_file_bytes(&dir.join("wb86_learned.forgotten"));
            let tsv_res = read_file_bytes(&dir.join("wb86_learned.tsv"));
            let wal_res = read_file_bytes(&dir.join("wb86_learned.wal"));
            if let Err(err) = forg_res {
                self.forget_error = format!("read wb86_learned.forgotten: {err}");
                return;
            }
            if let Err(err) = tsv_res {
                self.forget_error = format!("read wb86_learned.tsv: {err}");
                return;
            }
            if let Err(err) = wal_res {
                self.forget_error = format!("read wb86_learned.wal: {err}");
                return;
            }
            if let Ok(Some(forg_data)) = forg_res {
                if !forg_data.is_empty() {
                    let disk_forg = Self::parse_forgotten_bytes(&forg_data);
                    if disk_forg.here <= max_valid_time {
                        self.forgotten.here = self.forgotten.here.max(disk_forg.here);
                    }
                    for (dev, t) in disk_forg.devices {
                        let cur = self.forgotten.devices.entry(dev).or_insert(0);
                        *cur = (*cur).max(t);
                    }
                }
            }
            if let Ok(Some(tsv_data)) = tsv_res {
                for e in Self::parse_learned_tsv_bytes(&tsv_data) {
                    if e.last_time <= max_valid_time {
                        max_own_time = max_own_time.max(e.last_time);
                    }
                }
            }
            if let Ok(Some(wal_data)) = wal_res {
                for e in Self::parse_learned_tsv_bytes(&wal_data) {
                    if e.last_time <= max_valid_time {
                        max_own_time = max_own_time.max(e.last_time);
                    }
                }
            }
        }

        self.forgotten.here = now
            .max(self.forgotten.here.saturating_add(1))
            .max(max_own_time);
        for (dev, entries) in &self.synced {
            let cur = self.forgotten.devices.entry(dev.clone()).or_insert(0);
            for e in entries {
                *cur = (*cur).max(e.last_time);
            }
        }

        self.own.clear();
        self.wal_writes = 0;

        if !self.user_dir.is_empty() {
            let dir = PathBuf::from(&self.user_dir);
            let mut remove_file = |p: PathBuf| {
                if let Err(err) = fs::remove_file(&p) {
                    if err.kind() != std::io::ErrorKind::NotFound && self.forget_error.is_empty() {
                        self.forget_error = format!("remove {}: {err}", p.display());
                    }
                }
            };
            remove_file(dir.join("wb86_learned.tsv"));
            remove_file(dir.join("wb86_learned.tsv.tmp"));
            remove_file(dir.join("wb86_learned.wal"));
            if atomic_write_str(
                &dir.join("wb86_learned.forgotten"),
                &Self::format_forgotten(&self.forgotten),
            )
            .is_err()
                && self.forget_error.is_empty()
            {
                self.forget_error = "write wb86_learned.forgotten failed".to_owned();
            }
        }
        self.rebuild_index();
    }

    pub fn lookup_exact(&self, code: &str) -> Vec<UserMatch> {
        self.by_code.get(code).cloned().unwrap_or_default()
    }

    pub fn lookup_prefix(&self, prefix: &str, max_results: usize) -> Vec<UserMatch> {
        let mut out = Vec::new();
        if prefix.is_empty() || prefix.len() >= 4 || max_results == 0 {
            return out;
        }
        for (code, matches) in &self.by_code {
            if code.len() > prefix.len() && code.starts_with(prefix) {
                out.extend(matches.iter().cloned());
            }
        }
        sort_matches(&mut out);
        out.truncate(max_results);
        out
    }

    pub fn lookup_wildcard(&self, pattern: &str, max_results: usize) -> Vec<UserMatch> {
        let mut out = Vec::new();
        if !is_valid_wubi_pattern(pattern) || max_results == 0 {
            return out;
        }
        for (code, matches) in &self.by_code {
            if wildcard_matches(code, pattern) {
                out.extend(matches.iter().cloned());
            }
        }
        sort_matches(&mut out);
        out.truncate(max_results);
        out
    }
}
