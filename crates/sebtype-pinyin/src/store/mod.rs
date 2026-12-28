//! Chinese user learning store, My words, imported word lists, and CRDT sync merge.

mod tsv;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sebtype_core::storage::{
    append_wal_line, atomic_write_str, has_control_char, now_sec, read_file_bytes, ProfileLock,
    EARLIEST_VALID_TIMESTAMP, MAX_FUTURE_SKEW_SECS,
};
pub use sebtype_core::storage::{ForgottenState, StoreClock};

use self::tsv::{abbr_key_of_code, load_custom_tsv, sort_matches, split_spaces, CustomEntry};
use crate::dict::{to_nine_key_digits, PinyinDict};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LearnedEntry {
    /// Space-separated canonical syllables (e.g. `"wo mei"`).
    pub code: String,
    /// Simplified UTF-8 text (e.g. `"我没"`).
    pub text: String,
    pub commits: i32,
    pub last_time: i64,
    pub deleted: bool,
    /// In-memory monotonic sequence number for same-second recency tie-breaking (not persisted).
    pub seq: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserMatch {
    pub text: String,
    pub code: String,
    pub commits: i32,
    pub last_time: i64,
    pub seq: u64,
    pub weight: i32,
    /// `true` for learned words and My words (pins at rank 0).
    pub learned: bool,
    pub my_word: bool,
}

const LOCK_NAME: &str = "zh_learned.lock";

/// Persistent Pinyin user dictionary with WAL compaction, My words, and multi-device CRDT merge.
#[derive(Default)]
pub struct UserStore {
    user_dir: String,
    dict: Option<Arc<PinyinDict>>,
    clock: Option<StoreClock>,
    forget_error: String,

    /// Own device's learned entries keyed by `(code, text)`.
    own: BTreeMap<(String, String), LearnedEntry>,
    /// Other devices' synced entries: `device_id -> entries` (for forget watermarks).
    synced: BTreeMap<String, Vec<LearnedEntry>>,
    /// Synced entries indexed by code for `O(1)` incremental CRDT updates on learn/delete.
    synced_by_code: HashMap<String, Vec<(String, LearnedEntry)>>,
    forgotten: ForgottenState,
    wal_writes: i32,
    learn_seq: u64,
    tsv_read_failed: bool,

    /// Static user lists (untouched by forget).
    my_words: Vec<CustomEntry>,
    user_words: Vec<CustomEntry>,
    custom_by_code: HashMap<String, Vec<CustomEntry>>,

    /// Fast merged runtime indices.
    by_code: HashMap<String, Vec<UserMatch>>,
    code_prefixes: HashSet<String>,
    by_abbr: HashMap<u32, Vec<UserMatch>>,
    by_compact: HashMap<String, Vec<UserMatch>>,
    by_nine_key_compact: HashMap<String, Vec<UserMatch>>,
}

impl UserStore {
    pub const HEADER: &'static str = "# SebType zh_learned 1\n";
    pub const MAX_LEARNED: usize = 20_000;
    pub const EARLIEST_TIME: i64 = EARLIEST_VALID_TIMESTAMP;
    pub const MAX_FUTURE_SKEW: i64 = MAX_FUTURE_SKEW_SECS;
    pub const COMPACT_THRESHOLD: i32 = 64;

    pub fn new() -> Self {
        Self::default()
    }

    /// Initializes with `user_dir` (may be empty for ephemeral in-memory operation) and optional clock override.
    pub fn init(
        &mut self,
        user_dir: impl Into<String>,
        dict: Option<Arc<PinyinDict>>,
        clock: Option<StoreClock>,
    ) {
        self.user_dir = user_dir.into();
        self.dict = dict;
        self.clock = clock;
        self.reload();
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

    /// Raw byte-oriented TSV parser: ignores truncated trailing lines without `'\n'`, skips invalid UTF-8 rows,
    /// rejects extra TSV columns and leading `'+'`, so corrupt WAL tails never erase learned words.
    pub fn parse_learned_tsv_bytes(content: &[u8]) -> Vec<LearnedEntry> {
        tsv::parse_learned_tsv_bytes(content)
    }

    pub fn parse_rime_userdb_txt(content: &str) -> Vec<LearnedEntry> {
        Self::parse_rime_userdb_txt_bytes(content.as_bytes())
    }

    pub fn parse_rime_userdb_txt_bytes(content: &[u8]) -> Vec<LearnedEntry> {
        tsv::parse_rime_userdb_txt_bytes(content, Self::EARLIEST_TIME)
    }

    pub fn format_learned_tsv(entries: &[LearnedEntry]) -> String {
        tsv::format_learned_tsv(entries)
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

    /// Resolves space-separated syllables or initials (`"w m"` + `"我没"`) into canonical syllables (`"wo mei"`).
    pub fn resolve_canonical_code(
        dict: Option<&PinyinDict>,
        raw_code: &str,
        simplified_text: &str,
    ) -> String {
        let mut parts = split_spaces(raw_code);
        if parts.is_empty() {
            return String::new();
        }
        let Some(dict) = dict.filter(|d| d.valid()) else {
            return parts.join(" ");
        };
        let cps: Vec<char> = simplified_text.chars().collect();
        // If code was provided without spaces (e.g. "nihao" for "你好"), try splitting via the characters' readings.
        if parts.len() == 1 && cps.len() > 1 {
            let flat = parts[0].clone();
            let mut split = Vec::with_capacity(cps.len());
            fn dfs(
                dict: &PinyinDict,
                cps: &[char],
                flat: &str,
                idx: usize,
                pos: usize,
                split: &mut Vec<String>,
            ) -> bool {
                if idx == cps.len() {
                    return pos == flat.len();
                }
                for sid in dict.char_reading_ids(cps[idx]) {
                    let r = dict.syllable_text(sid);
                    if !r.is_empty() && flat[pos..].starts_with(r) {
                        split.push(r.to_owned());
                        if dfs(dict, cps, flat, idx + 1, pos + r.len(), split) {
                            return true;
                        }
                        split.pop();
                    }
                }
                false
            }
            if dfs(dict, &cps, &flat, 0, 0, &mut split) {
                parts = split;
            }
        }
        if parts.len() != cps.len() {
            return parts
                .iter()
                .map(|p| {
                    let sid = dict.find_syllable(p);
                    if sid != 0 {
                        dict.syllable_text(sid)
                    } else {
                        p.as_str()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
        }
        let mut out = String::new();
        for (i, part) in parts.iter().enumerate() {
            let mut tok = part.clone();
            let sid = dict.find_syllable(&tok);
            let readings = dict.char_reading_ids(cps[i]);
            let exact_for_char = sid != 0 && readings.contains(&sid);
            if sid != 0 && (exact_for_char || tok.len() > 1 || readings.is_empty()) {
                tok = dict.syllable_text(sid).to_owned();
            } else if !readings.is_empty() {
                if let Some(matched) = readings
                    .into_iter()
                    .map(|rsid| dict.syllable_text(rsid))
                    .find(|rtxt| rtxt.starts_with(&tok))
                {
                    tok = matched.to_owned();
                }
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&tok);
        }
        out
    }

    fn sanitize_forgotten(&mut self, now: i64) {
        self.forgotten.sanitize(now);
    }

    pub fn reload(&mut self) {
        let prev_seqs: HashMap<(String, String), (i64, i32, u64)> = self
            .own
            .iter()
            .filter(|(_, e)| !e.deleted && e.seq > 0)
            .map(|(k, e)| (k.clone(), (e.last_time, e.commits, e.seq)))
            .collect();
        self.own.clear();
        self.synced.clear();
        self.my_words.clear();
        self.user_words.clear();
        self.wal_writes = 0;
        self.tsv_read_failed = false;

        if self.user_dir.is_empty() {
            self.forgotten = ForgottenState::default();
            self.rebuild_index();
            return;
        }

        let dir = PathBuf::from(&self.user_dir);
        let lock_res = ProfileLock::acquire(&self.user_dir, LOCK_NAME);
        let lock_ok = lock_res.is_ok();
        let now = self.now_sec();

        // 1. Forgotten watermarks: preserve existing in-memory watermarks on transient read errors,
        //    and sanitize poisoned timestamps past the future-skew limit.
        let forg_res = read_file_bytes(&dir.join("zh_learned.forgotten"));
        match &forg_res {
            Ok(Some(forg_data)) if !forg_data.is_empty() => {
                self.forgotten = Self::parse_forgotten_bytes(forg_data);
            }
            Ok(_) => {
                self.forgotten = ForgottenState::default();
            }
            Err(_) => {}
        }
        self.sanitize_forgotten(now);

        // 2. Own zh_learned.tsv + zh_learned.wal (replay WAL strictly in chronological append order).
        let tsv_res = read_file_bytes(&dir.join("zh_learned.tsv"));
        match &tsv_res {
            Ok(Some(tsv_data)) => {
                for e in Self::parse_learned_tsv_bytes(tsv_data) {
                    let key = (e.code.clone(), e.text.clone());
                    let replace = self
                        .own
                        .get(&key)
                        .is_none_or(|cur| e.last_time >= cur.last_time);
                    if replace {
                        self.own.insert(key, e);
                    }
                }
            }
            Ok(None) => {}
            Err(_) => {
                self.tsv_read_failed = true;
            }
        }
        let wal_res = read_file_bytes(&dir.join("zh_learned.wal"));
        let mut had_wal = false;
        if let Ok(Some(wal_data)) = &wal_res {
            had_wal = !wal_data.is_empty();
            for e in Self::parse_learned_tsv_bytes(wal_data) {
                self.own.insert((e.code.clone(), e.text.clone()), e);
            }
        }
        for (key, e) in &mut self.own {
            if !e.deleted {
                if let Some(&(prev_time, prev_commits, prev_seq)) = prev_seqs.get(key) {
                    if e.last_time == prev_time && e.commits == prev_commits {
                        e.seq = prev_seq;
                    }
                }
            }
        }
        if lock_ok && had_wal && forg_res.is_ok() && tsv_res.is_ok() && wal_res.is_ok() {
            self.save_locked();
        }
        drop(lock_res);

        // 3. Other devices' sync/<other>/zh_learned.txt and legacy rime_ice.userdb.txt.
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
                let vec = self.synced.entry(dev).or_default();
                if let Ok(Some(zh_txt)) = read_file_bytes(&ent.path().join("zh_learned.txt")) {
                    if !zh_txt.is_empty() {
                        vec.extend(Self::parse_learned_tsv_bytes(&zh_txt));
                    }
                }
                if let Ok(Some(rime_txt)) = read_file_bytes(&ent.path().join("rime_ice.userdb.txt"))
                {
                    if !rime_txt.is_empty() {
                        vec.extend(Self::parse_rime_userdb_txt_bytes(&rime_txt));
                    }
                }
            }
        }

        // 4. My words & imported word lists.
        self.my_words = load_custom_tsv(
            &dir.join("zh_my_words.tsv"),
            self.dict.as_deref(),
            1000,
            true,
            false,
        );
        self.user_words = load_custom_tsv(
            &dir.join("zh_user_words.tsv"),
            self.dict.as_deref(),
            100,
            false,
            true,
        );

        self.rebuild_index();
    }

    fn rebuild_index(&mut self) {
        self.by_code.clear();
        self.code_prefixes.clear();
        self.by_abbr.clear();
        self.by_compact.clear();
        self.by_nine_key_compact.clear();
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
        for ce in self.my_words.iter().chain(self.user_words.iter()) {
            self.custom_by_code
                .entry(ce.code.clone())
                .or_default()
                .push(ce.clone());
            let m = UserMatch {
                text: ce.text.clone(),
                code: ce.code.clone(),
                commits: 0,
                last_time: 0,
                seq: 0,
                weight: ce.weight,
                learned: ce.my_word,
                my_word: ce.my_word,
            };
            self.by_compact
                .entry(ce.compact.clone())
                .or_default()
                .push(m.clone());
            let nk = to_nine_key_digits(&ce.compact);
            if !nk.is_empty() {
                self.by_nine_key_compact.entry(nk).or_default().push(m);
            }
        }

        let mut all_codes: HashSet<String> = HashSet::with_capacity(
            self.own.len() + self.synced_by_code.len() + self.custom_by_code.len(),
        );
        all_codes.extend(self.own.keys().map(|(c, _)| c.clone()));
        all_codes.extend(self.synced_by_code.keys().cloned());
        all_codes.extend(self.custom_by_code.keys().cloned());

        for code in all_codes {
            self.update_code_index(&code);
        }

        for v in self.by_compact.values_mut() {
            sort_matches(v);
        }
        for v in self.by_nine_key_compact.values_mut() {
            sort_matches(v);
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
            seq: u64,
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
                String::new(),
                SourceRec {
                    commits: e.commits,
                    last_time: e.last_time,
                    seq: e.seq,
                    deleted: e.deleted,
                },
            );
        }
        if let Some(list) = self.synced_by_code.get(code) {
            for (dev, e) in list {
                let dev_wm = self.forgotten.devices.get(dev).copied().unwrap_or(0);
                let wm = self.forgotten.here.max(dev_wm);
                if !valid_time(e.last_time) || e.last_time <= wm {
                    continue;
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
                        seq: 0,
                        deleted: e.deleted,
                    };
                }
            }
        }

        let mut matches = Vec::new();
        for (text, sources) in merged {
            let mut max_del = 0i64;
            let mut max_alive = 0i64;
            let mut max_seq = 0u64;
            for r in sources.values() {
                if r.deleted {
                    max_del = max_del.max(r.last_time);
                } else if r.commits > 0 {
                    if r.last_time > max_alive {
                        max_alive = r.last_time;
                        max_seq = r.seq;
                    } else if r.last_time == max_alive {
                        max_seq = max_seq.max(r.seq);
                    }
                }
            }
            if (max_del > 0 && max_del >= max_alive) || max_alive == 0 {
                continue;
            }
            let total_commits: i64 = sources
                .values()
                .filter(|r| !r.deleted && r.commits > 0 && r.last_time > max_del)
                .fold(0i64, |acc, r| acc.saturating_add(r.commits as i64));
            if total_commits <= 0 {
                continue;
            }
            matches.push(UserMatch {
                text,
                code: code.to_owned(),
                commits: total_commits.min(1_000_000) as i32,
                last_time: max_alive,
                seq: max_seq,
                weight: 0,
                learned: true,
                my_word: false,
            });
        }
        if let Some(custom_list) = self.custom_by_code.get(code) {
            for ce in custom_list {
                matches.push(UserMatch {
                    text: ce.text.clone(),
                    code: ce.code.clone(),
                    commits: 0,
                    last_time: 0,
                    seq: 0,
                    weight: ce.weight,
                    learned: ce.my_word,
                    my_word: ce.my_word,
                });
            }
        }
        sort_matches(&mut matches);

        if matches.is_empty() {
            self.by_code.remove(code);
        } else {
            self.by_code.insert(code.to_owned(), matches.clone());
            for (sp, _) in code.match_indices(' ') {
                self.code_prefixes.insert(code[..sp].to_owned());
            }
            self.code_prefixes.insert(code.to_owned());
        }

        let ak = abbr_key_of_code(code);
        if ak != 0 {
            let av = self.by_abbr.entry(ak).or_default();
            av.retain(|m| m.code != code);
            av.extend(matches);
            if av.is_empty() {
                self.by_abbr.remove(&ak);
            } else {
                sort_matches(av);
            }
        }
    }

    fn append_wal(&mut self, e: &LearnedEntry) {
        if self.user_dir.is_empty() {
            return;
        }
        let Ok(_lock) = ProfileLock::acquire(&self.user_dir, LOCK_NAME) else {
            return;
        };
        let wal_path = Path::new(&self.user_dir).join("zh_learned.wal");
        let line = format!(
            "{}\t{}\t{}\t{}\t{}\n",
            e.code,
            e.text,
            e.commits,
            e.last_time,
            u8::from(e.deleted)
        );
        let _ = append_wal_line(&wal_path, &line);
        self.wal_writes += 1;
        // On Android, defer full TSV compaction + fsync() to explicit save() (keyboard hide / idle / sync)
        // so typing commits never stall on flash fsync(). Reload replays any uncompacted WAL on startup.
        #[cfg(not(target_os = "android"))]
        if self.wal_writes >= Self::COMPACT_THRESHOLD {
            self.save_locked();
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
        if self.user_dir.is_empty() || self.tsv_read_failed {
            return;
        }
        let dir = PathBuf::from(&self.user_dir);
        // Merge concurrent on-disk TSV/WAL additions under the profile lock before rewriting/unlinking WAL.
        // If reading either file fails with a non-NotFound error, skip compaction rather than dropping entries.
        let Ok(disk_tsv) = read_file_bytes(&dir.join("zh_learned.tsv")) else {
            return;
        };
        let Ok(disk_wal) = read_file_bytes(&dir.join("zh_learned.wal")) else {
            return;
        };
        let mut merged_codes: HashSet<String> = HashSet::new();
        let mut merge_disk_entries = |entries: Vec<LearnedEntry>| {
            for e in entries {
                if self.forgotten.here > 0 && e.last_time <= self.forgotten.here {
                    continue;
                }
                let key = (e.code.clone(), e.text.clone());
                let take = self.own.get(&key).is_none_or(|cur| {
                    e.last_time > cur.last_time
                        || (e.last_time == cur.last_time
                            && ((e.deleted && !cur.deleted)
                                || (!cur.deleted && !e.deleted && e.commits > cur.commits)))
                });
                if take {
                    merged_codes.insert(e.code.clone());
                    self.own.insert(key, e);
                }
            }
        };
        if let Some(tsv_data) = disk_tsv {
            merge_disk_entries(Self::parse_learned_tsv_bytes(&tsv_data));
        }
        if let Some(wal_data) = disk_wal {
            merge_disk_entries(Self::parse_learned_tsv_bytes(&wal_data));
        }

        // Prune to MAX_LEARNED most recent entries (preferring to keep tombstones over oldest regular entries).
        if self.own.len() > Self::MAX_LEARNED {
            let mut order: Vec<(bool, i64, (String, String))> = self
                .own
                .iter()
                .map(|(k, e)| (e.deleted, e.last_time, k.clone()))
                .collect();
            order.sort();
            let drop_count = self.own.len() - Self::MAX_LEARNED;
            for (_, _, k) in order.into_iter().take(drop_count) {
                self.own.remove(&k);
            }
        }
        let list: Vec<LearnedEntry> = self.own.values().cloned().collect();
        if atomic_write_str(
            &dir.join("zh_learned.tsv"),
            &Self::format_learned_tsv(&list),
        )
        .is_ok()
        {
            let _ = fs::remove_file(dir.join("zh_learned.wal"));
            self.wal_writes = 0;
        }
        for code in merged_codes {
            self.update_code_index(&code);
        }
    }

    pub fn learn(&mut self, raw_code: &str, simplified_text: &str, learning: bool) {
        if !learning || raw_code.is_empty() || simplified_text.is_empty() {
            return;
        }
        if has_control_char(raw_code) || has_control_char(simplified_text) {
            return;
        }
        let code = Self::resolve_canonical_code(self.dict.as_deref(), raw_code, simplified_text);
        if code.is_empty() || has_control_char(&code) {
            return;
        }
        let now = self.now_sec();
        let max_stamp = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let key = (code.clone(), simplified_text.to_owned());
        self.learn_seq = self.learn_seq.wrapping_add(1);
        let learn_seq = self.learn_seq;
        let entry = self.own.entry(key).or_insert_with(|| LearnedEntry {
            code: code.clone(),
            text: simplified_text.to_owned(),
            commits: 0,
            last_time: 0,
            deleted: false,
            seq: 0,
        });
        let was_deleted = entry.deleted;
        entry.code = code.clone();
        entry.text = simplified_text.to_owned();
        if was_deleted {
            entry.commits = 0;
        }
        entry.commits = entry.commits.saturating_add(1);
        let prev_floor = if entry.last_time <= max_stamp {
            if was_deleted {
                entry.last_time.saturating_add(1)
            } else {
                entry.last_time
            }
        } else {
            0
        };
        let mut stamp = now.max(prev_floor);
        if self.forgotten.here > 0
            && self.forgotten.here < max_stamp
            && stamp <= self.forgotten.here
        {
            stamp = self.forgotten.here.saturating_add(1);
        }
        entry.last_time = stamp.min(max_stamp);
        entry.seq = learn_seq;
        entry.deleted = false;
        let cloned = entry.clone();
        self.append_wal(&cloned);
        self.update_code_index(&code);
    }

    pub fn remove_learned(&mut self, raw_code: &str, simplified_text: &str) -> bool {
        if raw_code.is_empty()
            || simplified_text.is_empty()
            || has_control_char(raw_code)
            || has_control_char(simplified_text)
        {
            return false;
        }
        let code = Self::resolve_canonical_code(self.dict.as_deref(), raw_code, simplified_text);
        let found = self
            .lookup_exact(&code)
            .iter()
            .any(|m| m.text == simplified_text && m.learned && !m.my_word);
        if !found {
            return false;
        }
        let now = self.now_sec();
        let max_stamp = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let key = (code.clone(), simplified_text.to_owned());
        let entry = self.own.entry(key).or_insert_with(|| LearnedEntry {
            code: code.clone(),
            text: simplified_text.to_owned(),
            commits: 0,
            last_time: 0,
            deleted: false,
            seq: 0,
        });
        entry.code = code.clone();
        entry.text = simplified_text.to_owned();
        entry.commits = 0;
        let mut stamp = if entry.last_time <= max_stamp {
            now.max(entry.last_time)
        } else {
            now
        };
        if self.forgotten.here > 0
            && self.forgotten.here < max_stamp
            && stamp <= self.forgotten.here
        {
            stamp = self.forgotten.here.saturating_add(1);
        }
        entry.last_time = stamp.min(max_stamp);
        entry.deleted = true;
        let cloned = entry.clone();
        self.append_wal(&cloned);
        self.update_code_index(&code);
        true
    }

    pub fn forget(&mut self) {
        self.forget_error.clear();
        let now = self.now_sec();
        let lock = match ProfileLock::acquire(&self.user_dir, LOCK_NAME) {
            Ok(l) => l,
            Err(e) => {
                self.forget_error = format!("{}: {}", self.user_dir, e);
                self.sanitize_forgotten(now);
                self.forgotten.here = self.forgotten.here.max(now);
                for (dev, entries) in &self.synced {
                    let latest = self.forgotten.devices.entry(dev.clone()).or_insert(0);
                    for entry in entries {
                        *latest = (*latest).max(entry.last_time);
                    }
                }
                self.own.clear();
                self.wal_writes = 0;
                self.rebuild_index();
                return;
            }
        };

        // Merge any external watermarks on disk under the profile lock so a second forget()
        // before reload() never clobbers future-timestamp watermarks. Bail out before touching
        // local files if reading .forgotten, TSV, or WAL fails with a non-NotFound error.
        let mut disk_read_failed = false;
        if !self.user_dir.is_empty() {
            let dir = PathBuf::from(&self.user_dir);
            let forg_path = dir.join("zh_learned.forgotten");
            let tsv_path = dir.join("zh_learned.tsv");
            let wal_path = dir.join("zh_learned.wal");

            match read_file_bytes(&forg_path) {
                Ok(Some(forg_data)) if !forg_data.is_empty() => {
                    let disk_forg = Self::parse_forgotten_bytes(&forg_data);
                    let max_stamp = now.saturating_add(Self::MAX_FUTURE_SKEW);
                    if disk_forg.here >= 0 && (now <= 0 || disk_forg.here < max_stamp) {
                        self.forgotten.here = self.forgotten.here.max(disk_forg.here);
                    }
                    for (dev, t) in disk_forg.devices {
                        if t >= 0 && (now <= 0 || t < max_stamp) {
                            let cur = self.forgotten.devices.entry(dev).or_insert(0);
                            *cur = (*cur).max(t);
                        }
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    disk_read_failed = true;
                    self.forget_error = format!("{}: {}", forg_path.display(), e);
                }
            }
            if !disk_read_failed {
                for p in [&tsv_path, &wal_path] {
                    if let Err(e) = read_file_bytes(p) {
                        disk_read_failed = true;
                        self.forget_error = format!("{}: {}", p.display(), e);
                        break;
                    }
                }
            }
        }
        self.sanitize_forgotten(now);
        self.forgotten.here = self.forgotten.here.max(now);
        for (dev, entries) in &self.synced {
            let latest = self.forgotten.devices.entry(dev.clone()).or_insert(0);
            for e in entries {
                *latest = (*latest).max(e.last_time);
            }
        }
        self.own.clear();
        self.wal_writes = 0;

        if !self.user_dir.is_empty() && !disk_read_failed {
            let dir = PathBuf::from(&self.user_dir);
            let _ = fs::create_dir_all(&dir);
            let forg_path = dir.join("zh_learned.forgotten");
            if let Err(e) = atomic_write_str(&forg_path, &Self::format_forgotten(&self.forgotten)) {
                self.forget_error = format!("{}: {e}", forg_path.display());
            }
            for name in ["zh_learned.tsv", "zh_learned.tsv.tmp", "zh_learned.wal"] {
                let p = dir.join(name);
                if let Err(e) = fs::remove_file(&p) {
                    if e.kind() != std::io::ErrorKind::NotFound && self.forget_error.is_empty() {
                        self.forget_error = format!("{}: {}", p.display(), e);
                    }
                }
            }
            if self.forget_error.is_empty() {
                self.tsv_read_failed = false;
            }
        }
        drop(lock);
        self.rebuild_index();
    }

    pub fn has_code_prefix(&self, space_prefix: &str) -> bool {
        self.code_prefixes.contains(space_prefix)
    }

    pub fn lookup_exact(&self, space_code: &str) -> &[UserMatch] {
        self.by_code
            .get(space_code)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn lookup_abbr(&self, abbr_key: u32) -> &[UserMatch] {
        if abbr_key == 0 {
            return &[];
        }
        self.by_abbr
            .get(&abbr_key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn lookup_custom_code(&self, compact_code: &str) -> &[UserMatch] {
        self.by_compact
            .get(compact_code)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn lookup_nine_key_custom_code(&self, digits: &str) -> &[UserMatch] {
        self.by_nine_key_compact
            .get(digits)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}
