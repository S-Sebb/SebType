// SebType core: Wubi 86 user learning store, My words integration, and CRDT sync merge. Apache-2.0, SebType.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::dict::{is_all_han, is_valid_wubi_code, is_valid_wubi_pattern, WubiDict};

pub type StoreClock = Arc<dyn Fn() -> i64 + Send + Sync>;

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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ForgottenState {
    pub here: i64,
    pub devices: BTreeMap<String, i64>,
}

#[derive(Clone, Debug)]
struct CustomEntry {
    code: String,
    text: String,
    weight: i32,
    my_word: bool,
}

/// Per-profile advisory file lock serializing WAL appends, compaction, reload, and forget across processes/instances.
struct ProfileLock {
    file: Option<File>,
}

impl ProfileLock {
    fn acquire(user_dir: &str) -> Self {
        if user_dir.is_empty() {
            return Self { file: None };
        }
        let dir = Path::new(user_dir);
        let _ = fs::create_dir_all(dir);
        let lock_path = dir.join("wb86_learned.lock");
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(lock_path).ok().and_then(|f| {
            let _ = f.lock();
            Some(f)
        });
        Self { file }
    }
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        if let Some(ref f) = self.file {
            let _ = f.unlock();
        }
    }
}

fn read_file_string(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn atomic_write_file(path: &Path, data: &str) -> bool {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp = PathBuf::from(tmp_os);
    let write_ok = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(data.as_bytes())?;
        f.flush()?;
        f.sync_all()?;
        Ok(())
    })()
    .is_ok();
    if !write_ok {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    true
}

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

fn has_control_char(s: &str) -> bool {
    s.bytes().any(|b| matches!(b, b'\t' | b'\n' | b'\r' | 0))
}

fn trim_ws(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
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
    pub const EARLIEST_TIME: i64 = 1_577_836_800; // 2020-01-01
    pub const MAX_FUTURE_SKEW: i64 = 86_400; // +1 day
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
        if let Some(ref clk) = self.clock {
            return clk();
        }
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    pub fn parse_learned_tsv(content: &str) -> Vec<LearnedEntry> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        let bytes = content.as_bytes();
        while pos < bytes.len() {
            let Some(rel_nl) = content[pos..].find('\n') else {
                break; // ignore truncated trailing line without newline
            };
            let nl = pos + rel_nl;
            let mut line = &content[pos..nl];
            pos = nl + 1;
            if let Some(stripped) = line.strip_suffix('\r') {
                line = stripped;
            }
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let (Some(p0), Some(p1), Some(p2), Some(p3), Some(p4)) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            ) else {
                continue;
            };
            let code = trim_ws(p0);
            let text = p1;
            if !is_valid_wubi_code(code) || text.is_empty() {
                continue;
            }
            let Ok(commits) = p2.parse::<i64>() else {
                continue;
            };
            let Ok(last_time) = p3.parse::<i64>() else {
                continue;
            };
            let Ok(del) = p4.parse::<i64>() else {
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
        let mut f = ForgottenState::default();
        let mut first = true;
        let mut pos = 0usize;
        while pos < content.len() {
            let (line_raw, next_pos) = match content[pos..].find('\n') {
                Some(rel) => (&content[pos..pos + rel], pos + rel + 1),
                None => (&content[pos..], content.len()),
            };
            pos = next_pos;
            let line = line_raw.strip_suffix('\r').unwrap_or(line_raw);
            if first {
                first = false;
                if let Ok(t) = line.parse::<i64>() {
                    f.here = t;
                }
            } else if let Some((dev, ts)) = line.split_once('\t') {
                if !dev.is_empty() {
                    if let Ok(t) = ts.parse::<i64>() {
                        f.devices.insert(dev.to_owned(), t);
                    }
                }
            }
        }
        f
    }

    pub fn format_forgotten(state: &ForgottenState) -> String {
        let mut out = format!("{}\n", state.here);
        for (dev, t) in &state.devices {
            out.push_str(dev);
            out.push('\t');
            out.push_str(&t.to_string());
            out.push('\n');
        }
        out
    }

    pub fn reload(&mut self, dict: Option<&WubiDict>) {
        self.own.clear();
        self.synced.clear();
        self.forgotten = ForgottenState::default();
        self.my_words.clear();
        self.wal_writes = 0;

        if self.user_dir.is_empty() {
            self.rebuild_index();
            return;
        }

        let dir = PathBuf::from(&self.user_dir);
        let _lock = ProfileLock::acquire(&self.user_dir);

        // 1. Forgotten watermarks
        let forg_data = read_file_string(&dir.join("wb86_learned.forgotten"));
        if !forg_data.is_empty() {
            self.forgotten = Self::parse_forgotten(&forg_data);
        }

        // 2. Own wb86_learned.tsv + WAL replay
        for e in Self::parse_learned_tsv(&read_file_string(&dir.join("wb86_learned.tsv"))) {
            merge_entry_into(&mut self.own, e);
        }
        let wal_data = read_file_string(&dir.join("wb86_learned.wal"));
        let had_wal = !wal_data.is_empty();
        for e in Self::parse_learned_tsv(&wal_data) {
            merge_entry_into(&mut self.own, e);
        }
        if had_wal {
            self.save_locked();
        }

        // 3. Synced devices' wb86_learned.txt
        let sync_root = dir.join("sync");
        if let Ok(entries) = fs::read_dir(&sync_root) {
            for ent in entries.flatten() {
                if !ent.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    continue;
                }
                let dev = ent.file_name().to_string_lossy().into_owned();
                if dev.is_empty() {
                    continue;
                }
                let wb_txt = read_file_string(&ent.path().join("wb86_learned.txt"));
                if !wb_txt.is_empty() {
                    let parsed = Self::parse_learned_tsv(&wb_txt);
                    self.synced.entry(dev).or_default().extend(parsed);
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
        let content = read_file_string(&Path::new(&self.user_dir).join("zh_my_words.tsv"));
        for raw_line in content.lines() {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((p0, rest)) = line.split_once('\t') else {
                continue;
            };
            let word = trim_ws(p0);
            if word.is_empty() {
                continue;
            }
            let mut weight = 1000i64;
            if let Some((_, p2)) = rest.split_once('\t') {
                if let Ok(parsed) = trim_ws(p2).parse::<i64>() {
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
        let valid_time = |t: i64| t >= Self::EARLIEST_TIME && t <= now + Self::MAX_FUTURE_SKEW;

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
        let _lock = ProfileLock::acquire(&self.user_dir);
        let dir = PathBuf::from(&self.user_dir);
        let _ = fs::create_dir_all(&dir);
        let wal = dir.join("wb86_learned.wal");
        if let Ok(mut out) = OpenOptions::new().create(true).append(true).open(&wal) {
            let line = format!(
                "{}\t{}\t{}\t{}\t{}\n",
                e.code,
                e.text,
                e.commits,
                e.last_time,
                if e.deleted { '1' } else { '0' }
            );
            let _ = out.write_all(line.as_bytes());
            let _ = out.flush();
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
        let _lock = ProfileLock::acquire(&self.user_dir);
        self.save_locked();
    }

    fn save_locked(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
        let dir = PathBuf::from(&self.user_dir);

        let forg_data = read_file_string(&dir.join("wb86_learned.forgotten"));
        if !forg_data.is_empty() {
            let disk_forg = Self::parse_forgotten(&forg_data);
            self.forgotten.here = self.forgotten.here.max(disk_forg.here);
            for (dev, t) in disk_forg.devices {
                let cur = self.forgotten.devices.entry(dev).or_insert(0);
                *cur = (*cur).max(t);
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
        merge_disk(Self::parse_learned_tsv(&read_file_string(
            &dir.join("wb86_learned.tsv"),
        )));
        merge_disk(Self::parse_learned_tsv(&read_file_string(
            &dir.join("wb86_learned.wal"),
        )));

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

        if atomic_write_file(&dir.join("wb86_learned.tsv"), &Self::format_learned_tsv(&all)) {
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
        let mut stamp = now;
        for ((c, _), e) in self.own.range((code.clone(), String::new())..) {
            if c != &code {
                break;
            }
            if !e.deleted && e.last_time >= stamp {
                stamp = e.last_time + 1;
            }
        }
        if self.forgotten.here > 0 && stamp <= self.forgotten.here {
            stamp = self.forgotten.here + 1;
        }
        stamp = stamp.min(now + Self::MAX_FUTURE_SKEW);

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
                if entry.deleted {
                    entry.commits = 1;
                    stamp = stamp.max(entry.last_time + 1).min(now + Self::MAX_FUTURE_SKEW);
                } else if entry.commits < i32::MAX {
                    entry.commits += 1;
                }
                entry.last_time = stamp.max(entry.last_time);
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
        let mut max_accepted_time = 0i64;
        if let Some(list) = self.synced_by_code.get(code) {
            for (dev, se) in list {
                if se.text != simplified_text || se.deleted {
                    continue;
                }
                if se.last_time < Self::EARLIEST_TIME || se.last_time > now + Self::MAX_FUTURE_SKEW {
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
        let prev_last = self.own.get(&key).map_or(0, |e| e.last_time);
        let mut stamp = now.max(prev_last + 1).max(max_accepted_time);
        if self.forgotten.here > 0 && stamp <= self.forgotten.here {
            stamp = self.forgotten.here + 1;
        }
        let entry = LearnedEntry {
            code: code.to_owned(),
            text: simplified_text.to_owned(),
            commits: 0,
            last_time: stamp.min(now + Self::MAX_FUTURE_SKEW),
            deleted: true,
        };
        self.own.insert(key, entry.clone());
        self.append_wal(&entry);
        self.update_code_index(code);
        true
    }

    pub fn forget(&mut self) {
        self.forget_error.clear();
        let _lock = ProfileLock::acquire(&self.user_dir);
        let now = self.now_sec();
        let mut max_own_time = now;
        for e in self.own.values() {
            max_own_time = max_own_time.max(e.last_time);
        }

        if !self.user_dir.is_empty() {
            let dir = PathBuf::from(&self.user_dir);
            let forg_data = read_file_string(&dir.join("wb86_learned.forgotten"));
            if !forg_data.is_empty() {
                let disk_forg = Self::parse_forgotten(&forg_data);
                self.forgotten.here = self.forgotten.here.max(disk_forg.here);
                for (dev, t) in disk_forg.devices {
                    let cur = self.forgotten.devices.entry(dev).or_insert(0);
                    *cur = (*cur).max(t);
                }
            }
            for e in Self::parse_learned_tsv(&read_file_string(&dir.join("wb86_learned.tsv"))) {
                max_own_time = max_own_time.max(e.last_time);
            }
            for e in Self::parse_learned_tsv(&read_file_string(&dir.join("wb86_learned.wal"))) {
                max_own_time = max_own_time.max(e.last_time);
            }
        }

        self.forgotten.here = now.max(self.forgotten.here + 1).max(max_own_time);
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
            remove_file(dir.join("wb86_learned.wal"));
            if !atomic_write_file(
                &dir.join("wb86_learned.forgotten"),
                &Self::format_forgotten(&self.forgotten),
            ) && self.forget_error.is_empty()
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
