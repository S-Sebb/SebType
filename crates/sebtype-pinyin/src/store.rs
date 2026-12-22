// SebType core: Chinese user learning store, My words, imported word lists, and CRDT sync merge. Apache-2.0, SebType.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::dict::{initial_id_of, pack_abbr_key, to_nine_key_digits, PinyinDict};

pub type StoreClock = Arc<dyn Fn() -> i64 + Send + Sync>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LearnedEntry {
    /// Space-separated canonical syllables (e.g. `"wo mei"`).
    pub code: String,
    /// Simplified UTF-8 text (e.g. `"我没"`).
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
    /// True for learned words and My words (pins at rank 0 per #510).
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
    compact: String,
    text: String,
    weight: i32,
    my_word: bool,
}

/// Per-profile advisory file lock serializing WAL appends, compaction, reload, and forget across processes/instances.
struct ProfileLock {
    file: Option<File>,
}

impl ProfileLock {
    fn acquire(user_dir: &str) -> std::io::Result<Self> {
        if user_dir.is_empty() {
            return Ok(Self { file: None });
        }
        let dir = Path::new(user_dir);
        let lock_path = dir.join("zh_learned.lock");
        let open_lock = || {
            let mut opts = OpenOptions::new();
            opts.read(true).write(true).create(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            opts.open(&lock_path)
        };
        let file = open_lock().or_else(|_| {
            fs::create_dir_all(dir)?;
            open_lock()
        })?;
        file.lock()?;
        Ok(Self { file: Some(file) })
    }
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        if let Some(ref f) = self.file {
            let _ = f.unlock();
        }
    }
}

fn read_file_bytes(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn parse_i64_strict(s: &str) -> Option<i64> {
    if s.is_empty() || s.starts_with('+') {
        return None;
    }
    s.parse::<i64>().ok()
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

fn has_control_char(s: &str) -> bool {
    s.bytes().any(|b| matches!(b, b'\t' | b'\n' | b'\r' | 0))
}

fn trim_ws(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

fn split_spaces(s: &str) -> Vec<String> {
    s.split(|c| c == ' ' || c == '\'')
        .filter(|tok| !tok.is_empty())
        .map(str::to_owned)
        .collect()
}

fn strip_spaces(s: &str) -> String {
    s.chars().filter(|&c| c != ' ' && c != '\'').collect()
}

fn abbr_key_of_code(space_code: &str) -> u32 {
    let parts = split_spaces(space_code);
    if parts.len() < 2 || parts.len() > 4 {
        return 0;
    }
    let mut inits = [0u8; 4];
    for (i, part) in parts.iter().enumerate() {
        inits[i] = initial_id_of(part);
        if inits[i] == 0 {
            return 0;
        }
    }
    pack_abbr_key(&inits[..parts.len()])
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
                    .then_with(|| a.text.cmp(&b.text))
            }
        })
    });
}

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
    /// Synced entries indexed by code for O(1) incremental CRDT updates on learn/delete.
    synced_by_code: HashMap<String, Vec<(String, LearnedEntry)>>,
    forgotten: ForgottenState,
    wal_writes: i32,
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
    pub const EARLIEST_TIME: i64 = 1_577_836_800; // 2020-01-01
    pub const MAX_FUTURE_SKEW: i64 = 86_400; // +1 day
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
        if let Some(ref clk) = self.clock {
            return clk();
        }
        if let Ok(v) = std::env::var("SEBTYPE_FIXED_NOW")
            .or_else(|_| std::env::var("SEBTYPE_PINYIN_FIXED_TIME"))
        {
            if let Ok(t) = v.parse::<i64>() {
                if t >= 0 {
                    return t;
                }
            }
        }
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    pub fn parse_learned_tsv(content: &str) -> Vec<LearnedEntry> {
        Self::parse_learned_tsv_bytes(content.as_bytes())
    }

    /// Raw byte-oriented TSV parser: ignores truncated trailing lines without `'\n'`, skips invalid UTF-8 rows,
    /// rejects extra TSV columns and leading `'+'`, so corrupt WAL tails never erase learned words.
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
            let code = trim_ws(p0);
            let text = p1;
            if code.is_empty() || text.is_empty() {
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

    pub fn parse_rime_userdb_txt(content: &str) -> Vec<LearnedEntry> {
        Self::parse_rime_userdb_txt_bytes(content.as_bytes())
    }

    pub fn parse_rime_userdb_txt_bytes(content: &[u8]) -> Vec<LearnedEntry> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos < content.len() {
            let (raw_line, next_pos) = match content[pos..].iter().position(|&b| b == b'\n') {
                Some(rel) => (&content[pos..pos + rel], pos + rel + 1),
                None => (&content[pos..], content.len()),
            };
            pos = next_pos;
            let raw_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            if raw_line.is_empty() || raw_line[0] == b'#' || raw_line[0] == 0x01 {
                continue;
            }
            let Ok(line) = std::str::from_utf8(raw_line) else {
                continue;
            };
            let Some((p0, rest)) = line.split_once('\t') else {
                continue;
            };
            let Some((p1, meta)) = rest.split_once('\t') else {
                continue;
            };
            let code = trim_ws(p0);
            let text = p1;
            if code.is_empty() || text.is_empty() {
                continue;
            }
            let mut c = 0i64;
            let mut t = 0i64;
            for kv in meta.split(' ') {
                let kv = kv.trim_end_matches('\r');
                if let Some(v) = kv.strip_prefix("c=") {
                    if let Some(parsed) = parse_i64_strict(v) {
                        c = parsed;
                    }
                } else if let Some(v) = kv.strip_prefix("t=") {
                    if let Some(parsed) = parse_i64_strict(v) {
                        t = parsed;
                    }
                }
            }
            let norm_time = if t >= Self::EARLIEST_TIME {
                t
            } else {
                Self::EARLIEST_TIME.saturating_add(t.max(1))
            };
            out.push(LearnedEntry {
                code: code.to_owned(),
                text: text.to_owned(),
                commits: c.clamp(0, i32::MAX as i64) as i32,
                last_time: norm_time,
                deleted: c <= 0,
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
        Self::parse_forgotten_bytes(content.as_bytes())
    }

    pub fn parse_forgotten_bytes(content: &[u8]) -> ForgottenState {
        let mut f = ForgottenState::default();
        let mut first = true;
        let mut pos = 0usize;
        while pos < content.len() {
            let (raw_line, next_pos) = match content[pos..].iter().position(|&b| b == b'\n') {
                Some(rel) => (&content[pos..pos + rel], pos + rel + 1),
                None => (&content[pos..], content.len()),
            };
            pos = next_pos;
            let raw_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            let Ok(line) = std::str::from_utf8(raw_line) else {
                first = false;
                continue;
            };
            if first {
                first = false;
                if let Some(t) = parse_i64_strict(line) {
                    if t >= 0 && t != i64::MAX {
                        f.here = t;
                    }
                }
            } else if let Some((dev, ts)) = line.split_once('\t') {
                if !dev.is_empty() {
                    if let Some(t) = parse_i64_strict(ts) {
                        if t >= 0 && t != i64::MAX {
                            f.devices.insert(dev.to_owned(), t);
                        }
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
            let mut joined = String::new();
            for p in &parts {
                let sid = dict.find_syllable(p);
                let tok = if sid != 0 {
                    dict.syllable_text(sid)
                } else {
                    p.as_str()
                };
                if !joined.is_empty() {
                    joined.push(' ');
                }
                joined.push_str(tok);
            }
            return joined;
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
                for rsid in readings {
                    let rtxt = dict.syllable_text(rsid);
                    if rtxt.starts_with(&tok) {
                        tok = rtxt.to_owned();
                        break;
                    }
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
        let max_stamp = now.saturating_add(Self::MAX_FUTURE_SKEW);
        if self.forgotten.here < 0
            || self.forgotten.here == i64::MAX
            || (now > 0 && self.forgotten.here >= max_stamp)
        {
            self.forgotten.here = 0;
        }
        self.forgotten
            .devices
            .retain(|_, &mut t| t >= 0 && t != i64::MAX && (now <= 0 || t < max_stamp));
    }

    pub fn reload(&mut self) {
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
        let lock_res = ProfileLock::acquire(&self.user_dir);
        let lock_ok = lock_res.is_ok();
        let now = self.now_sec();

        // 1. Forgotten watermarks: preserve existing in-memory watermarks on transient I/O read errors,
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

        // 2. Own zh_learned.tsv + zh_learned.wal (replay WAL strictly in chronological append order)
        let tsv_res = read_file_bytes(&dir.join("zh_learned.tsv"));
        match &tsv_res {
            Ok(Some(tsv_data)) => {
                for e in Self::parse_learned_tsv_bytes(tsv_data) {
                    let key = (e.code.clone(), e.text.clone());
                    let replace = match self.own.get(&key) {
                        None => true,
                        Some(cur) => e.last_time >= cur.last_time,
                    };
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
        if lock_ok && had_wal && forg_res.is_ok() && tsv_res.is_ok() && wal_res.is_ok() {
            self.save_locked();
        }
        drop(lock_res);

        // 3. Other devices' sync/<other>/zh_learned.txt and legacy rime_ice.userdb.txt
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

        // 4. My words & imported word lists
        self.load_my_words();
        self.load_user_words();

        self.rebuild_index();
    }

    fn load_my_words(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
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
            let (p1, p2_opt) = match rest.split_once('\t') {
                Some((c, w)) => (c, Some(w)),
                None => (rest, None),
            };
            let word = trim_ws(p0);
            let code = trim_ws(p1);
            if word.is_empty() || code.is_empty() {
                continue;
            }
            let mut weight = 1000i64;
            if let Some(p2) = p2_opt {
                if let Some(parsed) = parse_i64_strict(trim_ws(p2)) {
                    weight = parsed;
                }
            }
            let canonical = Self::resolve_canonical_code(self.dict.as_deref(), code, word);
            self.my_words.push(CustomEntry {
                code: if canonical.is_empty() {
                    code.to_owned()
                } else {
                    canonical
                },
                compact: strip_spaces(code),
                text: word.to_owned(),
                weight: weight.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                my_word: true,
            });
        }
    }

    fn load_user_words(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
        let Ok(Some(content)) =
            read_file_bytes(&Path::new(&self.user_dir).join("zh_user_words.tsv"))
        else {
            return;
        };
        let mut slice = content.as_slice();
        if slice.starts_with(b"---") {
            if let Some(dots) = slice.windows(5).position(|w| w == b"\n...\n") {
                slice = &slice[dots + 5..];
            }
        }
        for raw_line in slice.split(|&b| b == b'\n') {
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
            let (p1, p2_opt) = match rest.split_once('\t') {
                Some((c, w)) => (c, Some(w)),
                None => (rest, None),
            };
            let word = trim_ws(p0);
            let code = trim_ws(p1);
            if word.is_empty() || code.is_empty() {
                continue;
            }
            let mut weight = 100i64;
            if let Some(p2) = p2_opt {
                if let Some(parsed) = parse_i64_strict(trim_ws(p2)) {
                    weight = parsed;
                }
            }
            let canonical = Self::resolve_canonical_code(self.dict.as_deref(), code, word);
            self.user_words.push(CustomEntry {
                code: if canonical.is_empty() {
                    code.to_owned()
                } else {
                    canonical
                },
                compact: strip_spaces(code),
                text: word.to_owned(),
                weight: weight.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                my_word: false,
            });
        }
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
        for ce in &self.my_words {
            self.custom_by_code
                .entry(ce.code.clone())
                .or_default()
                .push(ce.clone());
            let m = UserMatch {
                text: ce.text.clone(),
                code: ce.code.clone(),
                commits: 0,
                last_time: 0,
                weight: ce.weight,
                learned: true,
                my_word: true,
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
        for ce in &self.user_words {
            self.custom_by_code
                .entry(ce.code.clone())
                .or_default()
                .push(ce.clone());
            let m = UserMatch {
                text: ce.text.clone(),
                code: ce.code.clone(),
                commits: 0,
                last_time: 0,
                weight: ce.weight,
                learned: false,
                my_word: false,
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
                        deleted: e.deleted,
                    };
                }
            }
        }

        let mut matches = Vec::new();
        for (text, sources) in merged {
            let mut max_del = 0i64;
            let mut max_alive = 0i64;
            for r in sources.values() {
                if r.deleted {
                    max_del = max_del.max(r.last_time);
                } else if r.commits > 0 {
                    max_alive = max_alive.max(r.last_time);
                }
            }
            if max_del > 0 && max_del >= max_alive {
                continue;
            }
            if max_alive == 0 {
                continue;
            }
            let mut total_commits = 0i64;
            for r in sources.values() {
                if !r.deleted && r.commits > 0 && r.last_time > max_del {
                    total_commits = total_commits.saturating_add(r.commits as i64);
                }
            }
            if total_commits <= 0 {
                continue;
            }
            matches.push(UserMatch {
                text,
                code: code.to_owned(),
                commits: total_commits.min(1_000_000) as i32,
                last_time: max_alive,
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
            let mut pos = 0usize;
            while pos < code.len() {
                match code[pos..].find(' ') {
                    Some(rel) => {
                        let sp = pos + rel;
                        self.code_prefixes.insert(code[..sp].to_owned());
                        pos = sp + 1;
                    }
                    None => {
                        self.code_prefixes.insert(code.to_owned());
                        break;
                    }
                }
            }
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
        let Ok(_lock) = ProfileLock::acquire(&self.user_dir) else {
            return;
        };
        let dir = PathBuf::from(&self.user_dir);
        let wal_path = dir.join("zh_learned.wal");
        let open_wal = || {
            OpenOptions::new()
                .read(true)
                .append(true)
                .create(true)
                .open(&wal_path)
        };
        let Ok(mut out) = open_wal().or_else(|_| {
            let _ = fs::create_dir_all(&dir);
            open_wal()
        }) else {
            return;
        };
        let mut need_leading_nl = false;
        if let Ok(meta) = out.metadata() {
            if meta.len() > 0 {
                if out.seek(SeekFrom::End(-1)).is_ok() {
                    let mut last = [0u8; 1];
                    if out.read_exact(&mut last).is_ok() && last[0] != b'\n' {
                        need_leading_nl = true;
                    }
                }
                let _ = out.seek(SeekFrom::End(0));
            }
        }
        let line = format!(
            "{}{}\t{}\t{}\t{}\t{}\n",
            if need_leading_nl { "\n" } else { "" },
            e.code,
            e.text,
            e.commits,
            e.last_time,
            if e.deleted { '1' } else { '0' }
        );
        let _ = out.write_all(line.as_bytes());
        let _ = out.flush();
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
        let Ok(_lock) = ProfileLock::acquire(&self.user_dir) else {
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
                let take = match self.own.get(&key) {
                    None => true,
                    Some(cur) => {
                        e.last_time > cur.last_time
                            || (e.last_time == cur.last_time
                                && !cur.deleted
                                && !e.deleted
                                && e.commits > cur.commits)
                    }
                };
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

        // Prune to MAX_LEARNED most recent entries (preferring to keep tombstones over oldest regular entries)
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
        if atomic_write_file(&dir.join("zh_learned.tsv"), &Self::format_learned_tsv(&list)) {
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
        let entry = self.own.entry(key).or_insert_with(|| LearnedEntry {
            code: code.clone(),
            text: simplified_text.to_owned(),
            commits: 0,
            last_time: 0,
            deleted: false,
        });
        let was_deleted = entry.deleted;
        entry.code = code.clone();
        entry.text = simplified_text.to_owned();
        if was_deleted {
            entry.commits = 0;
        }
        entry.commits = entry.commits.saturating_add(1);
        let prev_valid = entry.last_time <= max_stamp;
        let prev_floor = if prev_valid {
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
        entry.deleted = false;
        let cloned = entry.clone();
        self.append_wal(&cloned);
        self.update_code_index(&code);
    }

    pub fn remove_learned(&mut self, raw_code: &str, simplified_text: &str) -> bool {
        if raw_code.is_empty() || simplified_text.is_empty() {
            return false;
        }
        if has_control_char(raw_code) || has_control_char(simplified_text) {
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
        });
        entry.code = code.clone();
        entry.text = simplified_text.to_owned();
        entry.commits = 0;
        let prev_valid = entry.last_time <= max_stamp;
        let mut stamp = if prev_valid {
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
        let lock = match ProfileLock::acquire(&self.user_dir) {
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

        // Merge any external watermarks on disk (e.g. written by Configurator from bridge/on-disk snapshots)
        // under the profile lock so a second forget() before reload() never clobbers future-timestamp watermarks.
        // Bail out before modifying/deleting local files if reading .forgotten, TSV, or WAL fails with a non-NotFound error.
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
            if !atomic_write_file(&forg_path, &Self::format_forgotten(&self.forgotten)) {
                self.forget_error = format!("{}: write failed", forg_path.display());
            }
            for name in ["zh_learned.tsv", "zh_learned.wal"] {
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
