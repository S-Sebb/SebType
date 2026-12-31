// SebType core: English user history store, personal dictionary, and legacy ver4 migrator.
// Hardened with advisory profile locks, raw byte-line reading, atomic saves, saturating counts,
// future-skew timestamp guards, and preservation of existing files on non-NotFound I/O errors.
// Apache-2.0, SebType.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use sebtype_core::storage::{
    atomic_write_str, has_control_char, now_unix_sec, parse_i32_strict, parse_i64_strict,
    read_file_bytes, ProfileLock, MAX_FUTURE_SKEW_SECS,
};
use sebtype_core::PersonalWord;

use crate::dict::{MemoryTrie, ShortcutTarget, MAX_WORD_LENGTH};
use crate::engine::text::is_leading_apostrophe_contraction;
use crate::unicode::{is_latin_letter, to_lower_latin, to_upper_latin, utf8_decode, utf8_encode};

const BOS_KEY: &str = "\x01";
const HAND_ADDED_FREQUENCY: i32 = 250;
const PERSONAL_PROBABILITY: i32 = 160;
/// Below 15 (whitelist): never autocorrects.
const SHORTCUT_PROBABILITY: u8 = 14;

/// Up to two previous words before the cursor (nearest first), or beginning-of-sentence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NgramContext {
    pub prev: [String; 2],
    pub count: usize,
    /// True when immediately at beginning of sentence (`prev[0]` is empty).
    pub bos: bool,
}

/// Lightweight prediction result (for fallback next-word prediction before the neural LM loads).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PredictedWord {
    pub word: String,
    pub score: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LegacyWord {
    pub word: String,
    pub count: i32,
    pub valid: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct WordEntry {
    count: i32,
    last_time: i64,
    valid: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct NgramEntry {
    count: i32,
    last_time: i64,
}

/// Snapshot of the exact mutations performed by a single [`EnHistoryStore::learn_with_undo`] call
/// so autocorrect revert restores prior counts, validity, and n-grams without wiping the word.
#[derive(Clone, Debug)]
pub struct LearnUndo {
    word: String,
    prev_word: Option<WordEntry>,
    prev_ngrams: Vec<(String, Option<NgramEntry>)>,
    superseded_words: Vec<(String, WordEntry)>,
    superseded_ngrams: Vec<(String, String, NgramEntry, Option<NgramEntry>)>,
    now_sec: i64,
}

const LOCK_NAME: &str = "en_history.lock";

fn is_valid_ngram_token(s: &str) -> bool {
    if s.is_empty() || has_control_char(s) {
        return false;
    }
    let cps = utf8_decode(s);
    if cps.len() > MAX_WORD_LENGTH {
        return false;
    }
    let mut has_letter = false;
    for &c in &cps {
        if is_latin_letter(c) {
            has_letter = true;
        } else if !((b'0' as u32..=b'9' as u32).contains(&c) || c == b'\'' as u32 || c == 0x2019) {
            return false;
        }
    }
    if !has_letter {
        return false;
    }
    if cps[0] == b'\'' as u32 || cps[0] == 0x2019 {
        let ascii = utf8_encode(&ascii_apostrophes_cps(cps));
        return is_leading_apostrophe_contraction(&ascii);
    }
    true
}

fn lower_ascii_and_latin(s: &str) -> String {
    let cps = utf8_decode(s);
    let mut out = String::with_capacity(s.len());
    for c in cps {
        if let Some(ch) = char::from_u32(to_lower_latin(c)) {
            out.push(ch);
        }
    }
    out
}

fn ascii_apostrophes_cps(mut cps: Vec<u32>) -> Vec<u32> {
    for c in &mut cps {
        if *c == 0x2019 {
            *c = b'\'' as u32;
        }
    }
    cps
}

fn trigram_key(prev2: &str, prev1: &str) -> String {
    let mut k = String::with_capacity(prev2.len() + 1 + prev1.len());
    k.push_str(prev2);
    k.push('\x02');
    k.push_str(prev1);
    k
}

#[inline]
fn read_be32(p: &[u8]) -> u32 {
    ((p[0] as u32) << 24) | ((p[1] as u32) << 16) | ((p[2] as u32) << 8) | (p[3] as u32)
}

#[inline]
fn read_be24(p: &[u8]) -> u32 {
    ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | (p[2] as u32)
}

#[inline]
fn read_be16(p: &[u8]) -> u16 {
    ((p[0] as u16) << 8) | (p[1] as u16)
}

fn read_ver4_sint24(buf: &[u8], pos: &mut usize) -> i32 {
    if *pos + 3 > buf.len() {
        return 0;
    }
    let b0 = buf[*pos];
    if b0 < 0x80 {
        let v = read_be24(&buf[*pos..*pos + 3]) as i32;
        *pos += 3;
        return v;
    }
    let mag = ((((b0 & 0x7F) as u32) << 16) | (read_be16(&buf[*pos + 1..*pos + 3]) as u32)) as i32;
    *pos += 3;
    -mag
}

fn read_ver4_code_point(buf: &[u8], pos: &mut usize, out: &mut u32, is_end: &mut bool) -> bool {
    *is_end = false;
    if *pos >= buf.len() {
        return false;
    }
    let b = buf[*pos];
    if b < 0x20 {
        if b == 0x1F {
            *pos += 1;
            *is_end = true;
            return true;
        }
        if *pos + 3 > buf.len() {
            return false;
        }
        *out = read_be24(&buf[*pos..*pos + 3]);
        *pos += 3;
        return true;
    }
    *pos += 1;
    *out = b as u32;
    true
}

// --- Legacy ver4 word extractor (one-time migration from earlier user-history directories) ---

#[derive(Clone, Copy, Default)]
struct LegacyMeta {
    count: i32,
    valid: bool,
}

fn read_ver4_has_historical_info(header_path: &Path) -> Option<bool> {
    let raw = fs::read(header_path).ok()?;
    const NEEDLE: &[u8] = b"HAS_HISTORICAL_INFO\x1f";
    if let Some(pos) = raw.windows(NEEDLE.len()).position(|w| w == NEEDLE) {
        let val_pos = pos + NEEDLE.len();
        if val_pos < raw.len() && raw[val_pos] == b'0' {
            return Some(false);
        }
    }
    Some(true)
}

fn parse_ver4_unigram_meta(
    buf: &[u8],
    has_historical_info: bool,
    meta_out: &mut HashMap<u32, LegacyMeta>,
) -> bool {
    const ROOT_POS: usize = 128;
    const ENTRY_SIZE: usize = 7;
    const VALUE_FLAG: u32 = 0x40_0000;
    const VALUE_MASK: u32 = 0x3F_FFFF;
    const LINK_FLAG: u32 = 0x80_0000;
    const LINK_MASK: u32 = 0x7F_FFFF;
    const REJECT_FLAGS: u8 = 0x01 | 0x02 | 0x04 | 0x08 | 0x10;

    if buf.len() < ROOT_POS + ENTRY_SIZE || !(buf.len() - ROOT_POS).is_multiple_of(ENTRY_SIZE) {
        return false;
    }
    let num_entries = (buf.len() - ROOT_POS) / ENTRY_SIZE;
    let read_entry = |idx: usize| -> Option<(u32, u32)> {
        if idx >= num_entries {
            return None;
        }
        let off = ROOT_POS + idx * ENTRY_SIZE;
        Some((
            read_be32(&buf[off..off + 4]),
            read_be24(&buf[off + 4..off + 7]),
        ))
    };

    let mut bitmap_stack: Vec<usize> = vec![0];
    let mut visited: HashSet<usize> = HashSet::new();

    while let Some(bm_idx) = bitmap_stack.pop() {
        if !visited.insert(bm_idx) {
            continue;
        }
        let Some((bitmap, link)) = read_entry(bm_idx) else {
            return false;
        };
        if (link & (VALUE_FLAG | LINK_FLAG)) != 0 || bitmap == 0 {
            continue;
        }
        let child_count = bitmap.count_ones() as usize;
        let table_idx = link as usize;
        if table_idx == 0 || table_idx + child_count > num_entries {
            return false;
        }

        for k in 0..child_count {
            let Some((f0, f1)) = read_entry(table_idx + k) else {
                return false;
            };
            let is_value = (f1 & VALUE_FLAG) != 0;
            let is_link = (f1 & LINK_FLAG) != 0;
            if !is_value && !is_link {
                if f0 != 0 {
                    bitmap_stack.push(table_idx + k);
                }
                continue;
            }

            let encoded: u64 = if is_link {
                let val_idx = (f1 & LINK_MASK) as usize;
                let Some((vf0, vf1)) = read_entry(val_idx) else {
                    return false;
                };
                ((vf0 as u64) << 24) | (vf1 as u64)
            } else {
                let raw_val = f1 & VALUE_MASK;
                if raw_val == VALUE_MASK {
                    continue;
                }
                raw_val as u64
            };

            if has_historical_info {
                let flags = ((encoded >> 48) & 0xFF) as u8;
                let count = (encoded & 0xFFFF) as i32;
                if (flags & REJECT_FLAGS) == 0 && count > 0 {
                    meta_out.insert(f0, LegacyMeta { count, valid: true });
                }
            } else {
                let flags = ((encoded >> 8) & 0xFF) as u8;
                let prob = (encoded & 0xFF) as u8;
                if (flags & REJECT_FLAGS) == 0 && prob > 0 {
                    meta_out.insert(
                        f0,
                        LegacyMeta {
                            count: 1,
                            valid: true,
                        },
                    );
                }
            }
        }
    }
    true
}

/// SebType's own English user-history store (`userDir/en_history.tsv`), with forgetting-curve decay,
/// bigram/trigram context boosting, flock-serialized atomic saves, corruption resilience, and
/// one-time legacy ver4 history migration.
#[derive(Default)]
pub struct EnHistoryStore {
    user_dir: String,
    words: HashMap<String, WordEntry>,
    /// Keyed by context string (`"\x01"` for `<BOS>`, `"prev1"` for bigram, `"prev2\x02prev1"` for trigram)
    /// -> map of target word -> `NgramEntry`.
    ngrams: HashMap<String, HashMap<String, NgramEntry>>,
    trie: MemoryTrie,
    dirty: bool,
    load_error: bool,
    forget_error: String,
}

impl EnHistoryStore {
    pub const HEADER: &'static str = "# SebType en_history 1\n";
    pub const MAX_WORDS: usize = 10_000;
    pub const MAX_NGRAMS: usize = 20_000;
    /// Unknown typed word becomes valid after 3 uses.
    pub const AUTO_VALIDATE_COUNT: i32 = 3;
    /// Maximum plausible clock skew into the future (+1 day); timestamps beyond this are guarded.
    pub const MAX_FUTURE_SKEW: i64 = MAX_FUTURE_SKEW_SECS;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn forget_error(&self) -> &str {
        &self.forget_error
    }

    fn file_path(&self) -> PathBuf {
        Path::new(&self.user_dir).join("en_history.tsv")
    }

    pub fn has(&self, word: &str) -> bool {
        self.trie.has(word)
    }

    pub fn trie(&self) -> &MemoryTrie {
        &self.trie
    }

    fn decayed_count(count: i32, last_time: i64, now_sec: i64) -> f32 {
        if count <= 0 {
            return 0.0;
        }
        let age_sec = now_sec.saturating_sub(last_time).max(0) as f64;
        let age_days = age_sec / 86_400.0;
        // Gentle 30-day half-life forgetting curve so recent words stay prominent and unused words fade.
        ((count as f64) * 0.5_f64.powf(age_days / 30.0)) as f32
    }

    fn unigram_freq(eff_count: f32) -> u8 {
        if eff_count <= 0.0 {
            return 1;
        }
        let score = 85.0 + 18.0 * (1.0 + eff_count).log2();
        (score.round() as i32).clamp(1, 225) as u8
    }

    fn ngram_freq(eff_count: f32) -> u8 {
        if eff_count <= 0.0 {
            return 1;
        }
        let score = 155.0 + 18.0 * (1.0 + eff_count).log2();
        (score.round() as i32).clamp(1, 245) as u8
    }

    /// Extracts validated words from a legacy ver4 dictionary directory (`.header` + `.body` files).
    /// Returns `None` if the directory's binary files are unreadable or malformed.
    pub fn extract_legacy_ver4_words(dict_dir: impl AsRef<Path>) -> Option<Vec<LegacyWord>> {
        let dict_dir = dict_dir.as_ref();
        if !dict_dir.is_dir() {
            return None;
        }
        let mut body_path: Option<PathBuf> = None;
        let mut header_path: Option<PathBuf> = None;
        let mut has_any_entry = false;
        let entries = fs::read_dir(dict_dir).ok()?;
        for ent in entries {
            let ent = ent.ok()?;
            has_any_entry = true;
            let p = ent.path();
            match p.extension().and_then(|e| e.to_str()) {
                Some("body") => body_path = Some(p),
                Some("header") => header_path = Some(p),
                _ => {}
            }
        }
        if !has_any_entry {
            return Some(Vec::new()); // confirmed empty legacy directory
        }
        let body_path = body_path?;
        let raw = fs::read(&body_path).ok()?;
        if raw.len() < 4 {
            return None;
        }

        // Split .body into length-prefixed sections using overflow-safe bounds checks.
        let mut sections: Vec<&[u8]> = Vec::new();
        let mut off = 0usize;
        while off < raw.len() {
            if raw.len() - off < 4 {
                return None;
            }
            let sec_size = read_be32(&raw[off..off + 4]) as usize;
            off += 4;
            if sec_size > raw.len() - off {
                return None;
            }
            sections.push(&raw[off..off + sec_size]);
            off += sec_size;
        }
        if sections.is_empty() || sections[0].is_empty() {
            return None;
        }

        // Parse unigram validity metadata from section 2 when present.
        let mut unigram_meta: HashMap<u32, LegacyMeta> = HashMap::new();
        let mut has_meta = false;
        if sections.len() >= 3 && !sections[2].is_empty() {
            let has_hist = match header_path.as_deref() {
                Some(hp) => read_ver4_has_historical_info(hp)?,
                None => true,
            };
            has_meta = parse_ver4_unigram_meta(sections[2], has_hist, &mut unigram_meta);
            if !has_meta {
                return None; // corrupted language-model section; do not drop the legacy dir
            }
        }

        let trie = sections[0];
        let len = trie.len();
        let mut out = Vec::new();
        let mut stack: Vec<(usize, Vec<u32>)> = vec![(0, Vec::new())];
        let mut visited_arrays: HashSet<usize> = HashSet::new();

        const OFFSET_INVALID: i32 = 0;
        const OFFSET_ZERO: i32 = 0x7F_FFFF;
        const MASK_MOVED: u8 = 0xC0;
        const FLAG_MOVED: u8 = 0x40;
        const FLAG_DELETED: u8 = 0x80;
        const FLAG_WILL_BE_NON_TERM: u8 = 0x00;
        const FLAG_MULTI: u8 = 0x20;
        const FLAG_TERMINAL: u8 = 0x10;

        while let Some((mut array_pos, prefix)) = stack.pop() {
            while array_pos < len {
                if !visited_arrays.insert(array_pos) {
                    return None;
                }
                let mut pos = array_pos;
                let mut count = trie[pos] as u32;
                pos += 1;
                if (count & 0x80) != 0 {
                    if pos >= len {
                        return None;
                    }
                    count = ((count & 0x7F) << 8) | (trie[pos] as u32);
                    pos += 1;
                }

                for _ in 0..count {
                    if pos >= len {
                        return None;
                    }
                    let mut node_pos = pos;
                    let mut next_sibling_pos = 0usize;
                    let mut valid_node = false;
                    let mut flags = 0u8;
                    let mut terminal_id = 0u32;
                    let mut chars: Vec<u32> = Vec::new();
                    let mut children_pos = len;

                    for hops in 0..8 {
                        if node_pos >= len {
                            return None;
                        }
                        let mut p = node_pos;
                        let head_pos = node_pos;
                        flags = trie[p];
                        p += 1;
                        if p + 3 > len {
                            return None;
                        }
                        let parent_off = read_ver4_sint24(trie, &mut p);
                        chars.clear();
                        if (flags & FLAG_MULTI) != 0 {
                            let mut saw_end = false;
                            while p < len {
                                let mut cp = 0u32;
                                let mut is_end = false;
                                if !read_ver4_code_point(trie, &mut p, &mut cp, &mut is_end) {
                                    return None;
                                }
                                if is_end {
                                    saw_end = true;
                                    break;
                                }
                                if chars.len() < MAX_WORD_LENGTH {
                                    chars.push(cp);
                                }
                            }
                            if !saw_end {
                                return None;
                            }
                        } else {
                            let mut cp = 0u32;
                            let mut is_end = false;
                            if !read_ver4_code_point(trie, &mut p, &mut cp, &mut is_end) || is_end {
                                return None;
                            }
                            chars.push(cp);
                        }
                        if (flags & FLAG_TERMINAL) != 0 {
                            if p + 4 > len {
                                return None;
                            }
                            terminal_id = read_be32(&trie[p..p + 4]);
                            p += 4;
                        }
                        if p + 3 > len {
                            return None;
                        }
                        let child_base = p;
                        let child_off = read_ver4_sint24(trie, &mut p);
                        if hops == 0 {
                            next_sibling_pos = p;
                        }
                        if (flags & MASK_MOVED) == FLAG_MOVED {
                            if parent_off == OFFSET_INVALID {
                                return None;
                            }
                            let dest = if parent_off == OFFSET_ZERO {
                                head_pos as i64
                            } else {
                                head_pos as i64 + parent_off as i64
                            };
                            if dest < 0 || (dest as usize) >= len {
                                return None;
                            }
                            node_pos = dest as usize;
                            continue;
                        }
                        if child_off != OFFSET_INVALID {
                            let cp_target = if child_off == OFFSET_ZERO {
                                child_base as i64
                            } else {
                                child_base as i64 + child_off as i64
                            };
                            if cp_target < 0 || (cp_target as usize) >= len {
                                return None;
                            }
                            children_pos = cp_target as usize;
                        }
                        valid_node = true;
                        break;
                    }
                    if !valid_node || next_sibling_pos <= pos {
                        return None;
                    }
                    pos = next_sibling_pos;

                    let move_state = flags & MASK_MOVED;
                    let deleted = move_state == FLAG_DELETED;
                    let non_term = move_state == FLAG_WILL_BE_NON_TERM;
                    let mut word = prefix.clone();
                    word.extend_from_slice(&chars);
                    if (flags & FLAG_TERMINAL) != 0
                        && !deleted
                        && !non_term
                        && !word.is_empty()
                        && word.len() < MAX_WORD_LENGTH
                        && word[0] >= 0x20
                    {
                        if has_meta {
                            if let Some(m) = unigram_meta.get(&terminal_id) {
                                if m.valid {
                                    out.push(LegacyWord {
                                        word: utf8_encode(&word),
                                        count: m.count.max(1),
                                        valid: true,
                                    });
                                }
                            }
                        } else {
                            out.push(LegacyWord {
                                word: utf8_encode(&word),
                                count: (Self::AUTO_VALIDATE_COUNT - 1).max(1),
                                valid: false,
                            });
                        }
                    }
                    if children_pos < len && word.len() < MAX_WORD_LENGTH {
                        stack.push((children_pos, word));
                    }
                }

                if pos + 3 > len {
                    return None;
                }
                let link_pos = pos;
                let link_off = read_ver4_sint24(trie, &mut pos);
                if link_off == OFFSET_INVALID {
                    break;
                }
                let next_arr = link_pos as i64 + link_off as i64;
                if next_arr < 0 || (next_arr as usize) >= len {
                    return None;
                }
                array_pos = next_arr as usize;
            }
        }
        Some(out)
    }

    pub fn open(&mut self, user_dir: impl Into<String>) -> bool {
        self.user_dir = user_dir.into();
        self.words.clear();
        self.ngrams.clear();
        self.trie.clear();
        self.dirty = false;
        self.load_error = false;
        self.forget_error.clear();
        if self.user_dir.is_empty() {
            return true;
        }

        let Ok(_lock) = ProfileLock::acquire(&self.user_dir, LOCK_NAME) else {
            self.load_error = true;
            return false;
        };
        let path = self.file_path();
        let now = now_unix_sec();

        match read_file_bytes(&path) {
            Ok(Some(bytes)) => {
                self.parse_history_bytes(&bytes);
            }
            Ok(None) => {}
            Err(_) => {
                // Non-NotFound read error: preserve the existing file on disk and refuse destructive overwrites.
                self.load_error = true;
                return false;
            }
        }

        // One-time migration from legacy ver4 user-history directories.
        let mut migrated_dirs: Vec<PathBuf> = Vec::new();
        for sub in ["en_history", "UserHistoryDictionary.en_US.dict"] {
            let legacy_dir = Path::new(&self.user_dir).join(sub);
            if self.collect_legacy_dir(&legacy_dir, now) {
                migrated_dirs.push(legacy_dir);
            }
        }

        self.rebuild_trie(now);
        let saved = !self.dirty || self.save_locked(now);
        if saved {
            for dir in migrated_dirs {
                let _ = fs::remove_dir_all(dir);
            }
        }
        true
    }

    fn collect_legacy_dir(&mut self, dir_path: &Path, now: i64) -> bool {
        if !dir_path.is_dir() {
            return false;
        }
        let Some(legacy_words) = Self::extract_legacy_ver4_words(dir_path) else {
            return false;
        };
        let max_valid = now.saturating_add(Self::MAX_FUTURE_SKEW);
        for lw in legacy_words {
            if lw.word.is_empty() || has_control_char(&lw.word) {
                continue;
            }
            let e = self.words.entry(lw.word).or_default();
            e.count = e.count.max(lw.count);
            e.last_time = if e.last_time <= max_valid {
                e.last_time.max(now)
            } else {
                now
            };
            if lw.valid {
                e.valid = true;
            }
            self.dirty = true;
        }
        true
    }

    /// Parses raw bytes line-by-line, tolerating invalid UTF-8 rows, malformed columns, and
    /// truncated trailing lines (without trailing `'\n'`) without losing valid rows.
    fn parse_history_bytes(&mut self, content: &[u8]) {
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
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() == 5 && cols[0] == "W" {
                let word = cols[1];
                if word.is_empty() || has_control_char(word) {
                    continue;
                }
                let Some(count) = parse_i32_strict(cols[2]) else {
                    continue;
                };
                if count <= 0 {
                    continue;
                }
                if cols[3] != "0" && cols[3] != "1" {
                    continue;
                }
                let valid = cols[3] == "1";
                let Some(last_time) = parse_i64_strict(cols[4]) else {
                    continue;
                };
                self.words.insert(
                    word.to_owned(),
                    WordEntry {
                        count,
                        last_time,
                        valid,
                    },
                );
            } else if cols.len() == 6 && cols[0] == "B" {
                let p1 = cols[1];
                let p2 = cols[2];
                let target = cols[3];
                let p1_valid = (p1 == BOS_KEY && p2.is_empty()) || is_valid_ngram_token(p1);
                if !p1_valid
                    || (!p2.is_empty() && !is_valid_ngram_token(p2))
                    || target.is_empty()
                    || has_control_char(target)
                {
                    continue;
                }
                let Some(count) = parse_i32_strict(cols[4]) else {
                    continue;
                };
                if count <= 0 {
                    continue;
                }
                let Some(last_time) = parse_i64_strict(cols[5]) else {
                    continue;
                };
                let ctx_key = if p2.is_empty() {
                    p1.to_owned()
                } else {
                    trigram_key(p2, p1)
                };
                self.ngrams
                    .entry(ctx_key)
                    .or_default()
                    .insert(target.to_owned(), NgramEntry { count, last_time });
            }
        }
    }

    fn rebuild_trie(&mut self, now_sec: i64) {
        self.trie.clear();
        for (word, e) in &self.words {
            if !e.valid {
                continue;
            }
            let cps = utf8_decode(word);
            if cps.is_empty() || cps.len() >= MAX_WORD_LENGTH {
                continue;
            }
            let freq = Self::unigram_freq(Self::decayed_count(e.count, e.last_time, now_sec));
            self.trie.put(&cps, freq, false, Vec::new(), true);
        }
    }

    pub fn learn(
        &mut self,
        ctx: &NgramContext,
        word: &str,
        known_or_picked: bool,
        now_sec: i64,
        supersede_plain_case: bool,
    ) {
        let _ = self.learn_with_undo(ctx, word, known_or_picked, now_sec, supersede_plain_case);
    }

    pub fn learn_with_undo(
        &mut self,
        ctx: &NgramContext,
        word: &str,
        known_or_picked: bool,
        now_sec: i64,
        supersede_plain_case: bool,
    ) -> Option<LearnUndo> {
        if word.is_empty() || has_control_char(word) {
            return None;
        }
        let cps = utf8_decode(word);
        if cps.is_empty() || cps.len() >= MAX_WORD_LENGTH {
            return None;
        }
        let max_valid = now_sec.saturating_add(Self::MAX_FUTURE_SKEW);
        let prev_word = self.words.get(word).copied();
        let mut superseded_words: Vec<(String, WordEntry)> = Vec::new();
        let mut superseded_ngrams: Vec<(String, String, NgramEntry, Option<NgramEntry>)> =
            Vec::new();

        if supersede_plain_case {
            // Plain-case forms (no internal capitals) can only be the all-lowercase or title-case spelling:
            // look both up in O(1) instead of scanning the entire history table.
            let target_lower = lower_ascii_and_latin(word);
            let mut stale: Vec<String> = Vec::new();
            let mut check_stale = |cand: String| {
                if !cand.is_empty()
                    && cand != word
                    && self.words.contains_key(&cand)
                    && !stale.contains(&cand)
                {
                    stale.push(cand);
                }
            };
            let mut title_cps = utf8_decode(&target_lower);
            check_stale(target_lower);
            if !title_cps.is_empty() {
                title_cps[0] = to_upper_latin(title_cps[0]);
                check_stale(utf8_encode(&title_cps));
            }
            if !stale.is_empty() {
                let mut merged = self.words.get(word).copied().unwrap_or_default();
                if merged.last_time > max_valid {
                    merged.last_time = 0;
                }
                for old_key in &stale {
                    if let Some(old_word) = self.words.remove(old_key) {
                        superseded_words.push((old_key.clone(), old_word));
                        merged.count = merged.count.saturating_add(old_word.count);
                        if old_word.last_time <= max_valid {
                            merged.last_time = merged.last_time.max(old_word.last_time);
                        }
                        if old_word.valid {
                            merged.valid = true;
                        }
                    }
                    let old_cps = utf8_decode(old_key);
                    self.trie.remove_word(&old_cps);
                    for (ctx_key, targets) in self.ngrams.iter_mut() {
                        let Some(old_ngram) = targets.remove(old_key) else {
                            continue;
                        };
                        let prev_dst = targets.get(word).copied();
                        superseded_ngrams.push((
                            ctx_key.clone(),
                            old_key.clone(),
                            old_ngram,
                            prev_dst,
                        ));
                        let dst = targets.entry(word.to_owned()).or_default();
                        dst.count = dst.count.saturating_add(old_ngram.count);
                        if dst.last_time > max_valid {
                            dst.last_time = 0;
                        }
                        if old_ngram.last_time <= max_valid {
                            dst.last_time = dst.last_time.max(old_ngram.last_time);
                        }
                    }
                }
                self.words.insert(word.to_owned(), merged);
            }
        }

        let entry = self.words.entry(word.to_owned()).or_default();
        entry.count = entry.count.saturating_add(1);
        entry.last_time = now_sec;
        if known_or_picked || entry.count >= Self::AUTO_VALIDATE_COUNT {
            entry.valid = true;
        }
        if entry.valid {
            let freq = Self::unigram_freq(Self::decayed_count(entry.count, now_sec, now_sec));
            self.trie.put(&cps, freq, false, Vec::new(), true);
        }

        // Record bigram / BOS / trigram context (always stored; emitted only once target word is valid).
        let mut prev_ngrams: Vec<(String, Option<NgramEntry>)> = Vec::new();
        if ctx.bos {
            let targets = self.ngrams.entry(BOS_KEY.to_owned()).or_default();
            prev_ngrams.push((BOS_KEY.to_owned(), targets.get(word).copied()));
            let ne = targets.entry(word.to_owned()).or_default();
            ne.count = ne.count.saturating_add(1);
            ne.last_time = now_sec;
        } else if ctx.count >= 1 && is_valid_ngram_token(&ctx.prev[0]) {
            let p0 = lower_ascii_and_latin(&ctx.prev[0]);
            {
                let targets = self.ngrams.entry(p0.clone()).or_default();
                prev_ngrams.push((p0.clone(), targets.get(word).copied()));
                let be = targets.entry(word.to_owned()).or_default();
                be.count = be.count.saturating_add(1);
                be.last_time = now_sec;
            }
            if ctx.count >= 2 && is_valid_ngram_token(&ctx.prev[1]) {
                let p1 = lower_ascii_and_latin(&ctx.prev[1]);
                let tkey = trigram_key(&p1, &p0);
                let targets = self.ngrams.entry(tkey.clone()).or_default();
                prev_ngrams.push((tkey, targets.get(word).copied()));
                let te = targets.entry(word.to_owned()).or_default();
                te.count = te.count.saturating_add(1);
                te.last_time = now_sec;
            }
        }
        self.dirty = true;
        Some(LearnUndo {
            word: word.to_owned(),
            prev_word,
            prev_ngrams,
            superseded_words,
            superseded_ngrams,
            now_sec,
        })
    }

    pub fn rollback_learn(&mut self, undo: LearnUndo) {
        for (ctx_key, prev_entry) in undo.prev_ngrams.into_iter().rev() {
            match prev_entry {
                Some(e) => {
                    self.ngrams
                        .entry(ctx_key)
                        .or_default()
                        .insert(undo.word.clone(), e);
                }
                None => {
                    let remove_ctx = if let Some(targets) = self.ngrams.get_mut(&ctx_key) {
                        targets.remove(&undo.word);
                        targets.is_empty()
                    } else {
                        false
                    };
                    if remove_ctx {
                        self.ngrams.remove(&ctx_key);
                    }
                }
            }
        }
        for (ctx_key, old_key, old_entry, prev_dst) in undo.superseded_ngrams.into_iter().rev() {
            let targets = self.ngrams.entry(ctx_key).or_default();
            targets.insert(old_key, old_entry);
            match prev_dst {
                Some(e) => {
                    targets.insert(undo.word.clone(), e);
                }
                None => {
                    targets.remove(&undo.word);
                }
            }
        }
        let cps = utf8_decode(&undo.word);
        match undo.prev_word {
            Some(e) => {
                self.words.insert(undo.word.clone(), e);
                if e.valid {
                    let freq =
                        Self::unigram_freq(Self::decayed_count(e.count, e.last_time, undo.now_sec));
                    self.trie.put(&cps, freq, false, Vec::new(), true);
                } else {
                    self.trie.remove_word(&cps);
                }
            }
            None => {
                self.words.remove(&undo.word);
                self.trie.remove_word(&cps);
            }
        }
        for (old_key, old_word) in undo.superseded_words.into_iter().rev() {
            self.words.insert(old_key.clone(), old_word);
            if old_word.valid {
                let old_cps = utf8_decode(&old_key);
                let freq = Self::unigram_freq(Self::decayed_count(
                    old_word.count,
                    old_word.last_time,
                    undo.now_sec,
                ));
                self.trie.put(&old_cps, freq, false, Vec::new(), true);
            }
        }
        self.dirty = true;
    }

    pub fn remove_word(&mut self, word: &str) {
        if word.is_empty() {
            return;
        }
        self.words.remove(word);
        for targets in self.ngrams.values_mut() {
            targets.remove(word);
        }
        let cps = utf8_decode(word);
        self.trie.remove_word(&cps);
        self.dirty = true;
    }

    pub fn has_context(&self, ctx: &NgramContext) -> bool {
        if self.ngrams.is_empty() {
            return false;
        }
        if ctx.bos {
            return self.ngrams.contains_key(BOS_KEY);
        }
        if ctx.count >= 1 && !ctx.prev[0].is_empty() {
            let p0 = lower_ascii_and_latin(&ctx.prev[0]);
            if self.ngrams.contains_key(&p0) {
                return true;
            }
            if ctx.count >= 2
                && !ctx.prev[1].is_empty()
                && self
                    .ngrams
                    .contains_key(&trigram_key(&lower_ascii_and_latin(&ctx.prev[1]), &p0))
            {
                return true;
            }
        }
        false
    }

    pub fn context_freq(&self, ctx: &NgramContext, word: &str, base_freq: u8, now_sec: i64) -> u8 {
        let mut best = base_freq;
        let mut check_key = |key: &str, bonus: i32| {
            let Some(targets) = self.ngrams.get(key) else {
                return;
            };
            let Some(ne) = targets.get(word) else {
                return;
            };
            let eff = Self::decayed_count(ne.count, ne.last_time, now_sec);
            if eff <= 0.05 {
                return;
            }
            let freq = (Self::ngram_freq(eff) as i32 + bonus).clamp(1, 250) as u8;
            best = best.max(freq);
        };

        if ctx.bos {
            check_key(BOS_KEY, 0);
        } else if ctx.count >= 1 && !ctx.prev[0].is_empty() {
            let p0 = lower_ascii_and_latin(&ctx.prev[0]);
            check_key(&p0, 0);
            if ctx.count >= 2 && !ctx.prev[1].is_empty() {
                check_key(&trigram_key(&lower_ascii_and_latin(&ctx.prev[1]), &p0), 8);
            }
        }
        best
    }

    pub fn predict(
        &self,
        ctx: &NgramContext,
        max_results: usize,
        now_sec: i64,
    ) -> Vec<PredictedWord> {
        if max_results == 0 {
            return Vec::new();
        }
        let mut scores: HashMap<&str, i32> = HashMap::new();
        let mut collect = |key: &str, bonus: i32| {
            let Some(targets) = self.ngrams.get(key) else {
                return;
            };
            for (word, ne) in targets {
                let Some(we) = self.words.get(word) else {
                    continue;
                };
                if !we.valid {
                    continue;
                }
                let eff = Self::decayed_count(ne.count, ne.last_time, now_sec);
                if eff <= 0.05 {
                    continue;
                }
                let s = (Self::ngram_freq(eff) as i32) * 1000 + bonus;
                let cur = scores.entry(word.as_str()).or_insert(0);
                if s > *cur {
                    *cur = s;
                }
            }
        };

        if ctx.bos {
            collect(BOS_KEY, 0);
        } else if ctx.count >= 1 && !ctx.prev[0].is_empty() {
            let p0 = lower_ascii_and_latin(&ctx.prev[0]);
            collect(&p0, 0);
            if ctx.count >= 2 && !ctx.prev[1].is_empty() {
                collect(
                    &trigram_key(&lower_ascii_and_latin(&ctx.prev[1]), &p0),
                    10_000,
                );
            }
        }

        let mut out: Vec<PredictedWord> = scores
            .into_iter()
            .map(|(w, s)| PredictedWord {
                word: w.to_owned(),
                score: s,
            })
            .collect();
        out.sort_unstable_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.word.len().cmp(&b.word.len()))
                .then_with(|| a.word.cmp(&b.word))
        });
        out.truncate(max_results);
        out
    }

    pub fn save(&mut self) -> bool {
        if self.user_dir.is_empty() || !self.dirty {
            return true;
        }
        if self.load_error {
            // Preserve unreadable existing en_history.tsv instead of overwriting with partial state.
            return false;
        }
        let Ok(_lock) = ProfileLock::acquire(&self.user_dir, LOCK_NAME) else {
            return false;
        };
        self.save_locked(now_unix_sec())
    }

    fn save_locked(&mut self, now: i64) -> bool {
        if self.user_dir.is_empty() || !self.dirty {
            return true;
        }
        if self.load_error {
            return false;
        }

        let dest = self.file_path();
        // Verify we can read (or confirm absence of) existing file before replacing it.
        if read_file_bytes(&dest).is_err() {
            return false;
        }

        // Prune words if exceeding cap, keeping highest decayed count, and keep in-memory trie in sync.
        let mut pruned_words = false;
        if self.words.len() > Self::MAX_WORDS {
            let mut ranked: Vec<(f32, String)> = self
                .words
                .iter()
                .map(|(w, e)| (Self::decayed_count(e.count, e.last_time, now), w.clone()))
                .collect();
            ranked.select_nth_unstable_by(Self::MAX_WORDS, |a, b| b.0.total_cmp(&a.0));
            for (_, w) in &ranked[Self::MAX_WORDS..] {
                self.words.remove(w);
            }
            pruned_words = true;
        }
        if pruned_words {
            self.rebuild_trie(now);
        }

        // Collect n-grams (pruning stale or deleted targets).
        struct FlatNgram {
            p1: String,
            p2: String,
            word: String,
            e: NgramEntry,
            score: f32,
        }
        let mut flat: Vec<FlatNgram> = Vec::new();
        for (ctx_key, targets) in &self.ngrams {
            let (p1, p2) = match ctx_key.split_once('\x02') {
                None => (ctx_key.as_str(), ""),
                Some((prev2, prev1)) => (prev1, prev2),
            };
            for (word, &ne) in targets {
                if !self.words.contains_key(word) {
                    continue;
                }
                let sc = Self::decayed_count(ne.count, ne.last_time, now);
                if sc < 0.01 {
                    continue;
                }
                flat.push(FlatNgram {
                    p1: p1.to_owned(),
                    p2: p2.to_owned(),
                    word: word.clone(),
                    e: ne,
                    score: sc,
                });
            }
        }
        if flat.len() > Self::MAX_NGRAMS {
            flat.select_nth_unstable_by(Self::MAX_NGRAMS, |a, b| b.score.total_cmp(&a.score));
            flat.truncate(Self::MAX_NGRAMS);
        }

        let mut out =
            String::with_capacity(Self::HEADER.len() + (self.words.len() + flat.len()) * 36);
        out.push_str(Self::HEADER);
        for (w, e) in &self.words {
            out.push_str("W\t");
            out.push_str(w);
            out.push('\t');
            out.push_str(&e.count.to_string());
            out.push('\t');
            out.push(if e.valid { '1' } else { '0' });
            out.push('\t');
            out.push_str(&e.last_time.to_string());
            out.push('\n');
        }
        for n in &flat {
            out.push_str("B\t");
            out.push_str(&n.p1);
            out.push('\t');
            out.push_str(&n.p2);
            out.push('\t');
            out.push_str(&n.word);
            out.push('\t');
            out.push_str(&n.e.count.to_string());
            out.push('\t');
            out.push_str(&n.e.last_time.to_string());
            out.push('\n');
        }

        if atomic_write_str(&dest, &out).is_err() {
            return false;
        }
        self.dirty = false;
        true
    }

    pub fn forget(&mut self) {
        self.forget_error.clear();
        let _lock = match ProfileLock::acquire(&self.user_dir, LOCK_NAME) {
            Ok(lock) => lock,
            Err(e) => {
                self.forget_error = format!("lock en_history.lock: {e}");
                return;
            }
        };
        self.words.clear();
        self.ngrams.clear();
        self.trie.clear();
        self.dirty = false;
        if self.user_dir.is_empty() {
            self.load_error = false;
            return;
        }
        let dest = self.file_path();
        match fs::remove_file(&dest) {
            Ok(()) => self.load_error = false,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.load_error = false,
            Err(e) => {
                self.forget_error = format!("remove en_history.tsv: {e}");
            }
        }
        let mut tmp_os = dest.as_os_str().to_os_string();
        tmp_os.push(".tmp");
        let _ = fs::remove_file(PathBuf::from(tmp_os));
        let _ = fs::remove_dir_all(Path::new(&self.user_dir).join("en_history"));
    }
}

/// Pure in-memory personal dictionary store (rebuilt directly from `Settings::english_words`, zero disk I/O).
#[derive(Default)]
pub struct EnPersonalStore {
    trie: MemoryTrie,
    /// Lookup spelling (ASCII `'`) -> saved spelling.
    spellings: BTreeMap<String, String>,
}

impl EnPersonalStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.trie.clear();
        self.spellings.clear();
    }

    #[inline]
    pub fn empty(&self) -> bool {
        self.trie.empty()
    }

    pub fn has(&self, word: &str) -> bool {
        self.trie.has(word)
    }

    pub fn trie(&self) -> &MemoryTrie {
        &self.trie
    }

    pub fn spellings(&self) -> &BTreeMap<String, String> {
        &self.spellings
    }

    pub fn rebuild(&mut self, words: &[PersonalWord]) {
        self.clear();
        if words.is_empty() {
            return;
        }

        #[derive(Default)]
        struct Entry {
            is_word: bool,
            freq: u8,
            shortcuts: Vec<ShortcutTarget>,
        }
        let mut entries: BTreeMap<Vec<u32>, Entry> = BTreeMap::new();
        let valid = |cps: &[u32]| !cps.is_empty() && cps.len() < MAX_WORD_LENGTH;

        for w in words {
            let cps = ascii_apostrophes_cps(utf8_decode(&w.word));
            if !valid(&cps) {
                continue;
            }
            let lookup_word = utf8_encode(&cps);
            self.spellings
                .entry(lookup_word.clone())
                .or_insert_with(|| w.word.clone());
            let prob = ((w.frequency as i64 * PERSONAL_PROBABILITY as i64)
                / HAND_ADDED_FREQUENCY as i64)
                .clamp(1, 255) as u8;
            let we = entries.entry(cps).or_default();
            we.is_word = true;
            we.freq = we.freq.max(prob);

            let sc = ascii_apostrophes_cps(utf8_decode(&w.shortcut));
            if !valid(&sc) {
                continue;
            }
            let se = entries.entry(sc).or_default();
            se.freq = se.freq.max(prob);
            se.shortcuts.push(ShortcutTarget {
                word: lookup_word,
                freq: SHORTCUT_PROBABILITY,
            });
        }

        for (cps, e) in entries {
            self.trie.put(&cps, e.freq, !e.is_word, e.shortcuts, true);
        }
    }
}
