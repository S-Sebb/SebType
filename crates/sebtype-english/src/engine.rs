// SebType core: English on the phone (#244, #789, #870 Phase 3B-4).
// SebType's zero-external-dependency Rust decoder (`dict`, `decoder`, `store`) finds the words
// near the letters typed and keeps learned words; SebType's neural LM (`sebtype_lm::EnglishLm`)
// ranks them, decides what a space corrects, and predicts next words on a background worker thread.
// Exact port of `core/src/english.cpp`. Apache-2.0, SebType.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sebtype_core::{
    keysym, modifier, trace::TraceSection, Candidate, Edit, Engine, Field, Key, KeyRect, Keys,
    Lang, Layout, PersonalWord, Preedit, RecentContext, Segment, Settings,
};
use sebtype_lm::{EnglishLm, Ranked, Word as LmWord};

use crate::decoder::{
    normalized_score, suggest_en_dict, suggest_memory_trie, t9_digit, t9_letters, t9_step_matches,
    t9_suggest_en_dict, t9_suggest_memory_trie, CandidateKind, ContextBoostCallback, DecoderWord,
    FreqCallback, ProximityMap, T9Candidate, T9Step, MAX_RESULTS,
};
use crate::dict::{EnDict, MAX_WORD_LENGTH};
use crate::store::{EnHistoryStore, EnPersonalStore, NgramContext};
use crate::unicode::{
    has_camel_transition, has_internal_upper_latin, is_latin_letter, is_unicode_letter,
    is_unicode_mark, is_unicode_number, to_lower_latin, to_upper_latin, utf8_decode, utf8_encode,
    utf8_encode_cp,
};

/// Fallback autocorrection threshold on normalized Boltzmann confidence, used until the model loads.
const AUTOCORRECT_THRESHOLD: f32 = 0.15;
/// Double-space period timeout.
const DOUBLE_SPACE: Duration = Duration::from_millis(1100);
/// The model's next words asked for; blocked ones leave the list.
const NEXT_WORDS: usize = 5;
/// The text before the cursor kept; the model reads 450..900 of it.
const CONTEXT_CHARS: usize = 1000;
/// How long a space waits for the model's ranking of the word before the decoder's rule decides (#310).
const RANK_WAIT: Duration = Duration::from_millis(400);
/// How long the list shown waits for the model's after a key, so it changes once (#450).
const HOLD: Duration = Duration::from_millis(100);

/// After `"@"`: the common mail domains (#53 B10), most used first.
const EMAIL_DOMAINS: &[&str] = &[
    "gmail.com",
    "outlook.com",
    "hotmail.com",
    "yahoo.com",
    "icloud.com",
    "proton.me",
    "qq.com",
    "163.com",
    "126.com",
    "foxmail.com",
    "live.com",
    "aol.com",
    "gmx.com",
    "mail.com",
    "protonmail.com",
];

const ABBREVIATIONS: &[&str] = &[
    "abbr", "abbrev", "adm", "al", "approx", "apr", "assn", "aug", "ave", "avg", "bldg", "blvd",
    "capt", "cf", "ch", "cit", "cmdr", "co", "cont", "corp", "cpl", "dec", "dept", "dr", "eds",
    "eg", "eq", "esp", "esq", "etc", "excl", "ext", "feb", "fig", "fri", "gov", "govt", "ibid",
    "ie", "inc", "incl", "intl", "jr", "jul", "ln", "lt", "ltd", "maj", "messrs", "misc", "mlle",
    "mme", "mr", "mrs", "ms", "mt", "mx", "natl", "no", "nos", "nov", "oct", "p", "pp", "prof",
    "rd", "sect", "sep", "sept", "sgt", "sq", "sr", "st", "ste", "supt", "tel", "thur", "thurs",
    "tue", "tues", "univ", "v", "viz", "vol", "vols", "vs",
];

pub type ReadyCallback = Arc<dyn Fn() + Send + Sync + 'static>;

/// Paths and configuration for `EnglishEngine` (matches C++ `sebtype::EnglishPaths`).
#[derive(Clone, Debug, Default)]
pub struct EnglishPaths {
    /// Main dictionary (`data/en-dict/en_US.dict`), or a region of a file (length 0: all of it).
    pub dictionary: String,
    pub dictionary_offset: i64,
    pub dictionary_length: i64,
    /// SebType's English neural LM (`engines/sebtype-lm/english.sblm`, or APK path when `model_length > 0`).
    pub model: String,
    /// Learned words directory (`user_dir/en_history.tsv`; migrates legacy ver4 history once).
    pub user_dir: String,
    /// Tests: artificial delay per ranking, as on a slow phone.
    pub rank_delay: Duration,
    /// Android direct APK mmap slice for the LM (length 0: whole file).
    pub model_offset: i64,
    pub model_length: i64,
    /// `0`: default (2 when hardware concurrency > 1, else 1).
    pub threads: usize,
}

#[inline]
fn now_unix_sec() -> i64 {
    if let Ok(v) = std::env::var("SEBTYPE_FIXED_NOW") {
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

#[inline]
fn desc_f32(a: f32, b: f32) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => b.total_cmp(&a),
    }
}

#[inline]
fn ascii_apostrophe(c: u32) -> u32 {
    if c == 0x2019 {
        b'\'' as u32
    } else {
        c
    }
}

fn ascii_apostrophes_vec(cps: &[u32]) -> Vec<u32> {
    cps.iter().map(|&c| ascii_apostrophe(c)).collect()
}

fn ascii_apostrophes_str(s: &str) -> String {
    let cps = ascii_apostrophes_vec(&utf8_decode(s));
    utf8_encode(&cps)
}

fn curly_apostrophes(s: &str) -> String {
    let mut cps = utf8_decode(s);
    for c in &mut cps {
        if *c == b'\'' as u32 {
            *c = 0x2019;
        }
    }
    utf8_encode(&cps)
}

#[inline]
fn is_letter(c: u32) -> bool {
    is_latin_letter(c)
}

#[inline]
fn lower_case(c: u32) -> u32 {
    to_lower_latin(c)
}

#[inline]
fn upper_case(c: u32) -> u32 {
    to_upper_latin(c)
}

#[inline]
fn key_char(sym: u32) -> u32 {
    if sym >= 0x100_0000 {
        sym - 0x100_0000 // X11's Unicode keysyms
    } else if (0x20..0x100).contains(&sym) && sym != 0x7f {
        sym
    } else {
        0
    }
}

/// Separators that end a word and let a space correct it.
#[inline]
fn is_separator(c: u32) -> bool {
    matches!(
        c,
        0x20 | 0x2e | 0x2c | 0x3b | 0x3a | 0x21 | 0x3f | 0x29 | 0x5d | 0x7d | 0x22
    )
}

/// Punctuation that joins the word before it when it comes right after a picked suggestion (#39).
#[inline]
fn joins_word(c: u32) -> bool {
    matches!(c, 0x2e | 0x2c | 0x3b | 0x3a | 0x21 | 0x3f)
}

/// The phantom space a revert took: before any character but word separators, the word connector (`'` or `’`)
/// and Unicode's other symbols (`© ® ° ™`), and before a double quote that opens one.
fn space_before_after_revert(c: u32) -> bool {
    if ascii_apostrophe(c) == b'\'' as u32 {
        return false;
    }
    !matches!(
        c,
        0x09 | 0x0a
            | 0x20
            | 0x00a0
            | 0x28
            | 0x29
            | 0x5b
            | 0x5d
            | 0x7b
            | 0x7d
            | 0x2a
            | 0x26
            | 0x3c
            | 0x3e
            | 0x2b
            | 0x3d
            | 0x7c
            | 0x2e
            | 0x2c
            | 0x3b
            | 0x3a
            | 0x21
            | 0x3f
            | 0x2f
            | 0x5f
            | 0x22
            | 0x2d
            | 0x23
            | 0x24
            | 0x60
            | 0x5c
            | 0x25
            | 0x00bf
            | 0x00a1
            | 0x2014
            | 0x2013
            | 0x201e
            | 0x201c
            | 0x201d
            | 0x00ab
            | 0x00bb
            | 0x2039
            | 0x203a
            | 0x2026
            | 0x061f
            | 0x060c
            | 0x061b
            | 0x7e
            | 0x00a9
            | 0x00ae
            | 0x00b0
            | 0x2122
    )
}

#[inline]
fn keeps_phantom_space(c: u32) -> bool {
    matches!(c, 0x2e | 0x2c | 0x3b | 0x3a | 0x21 | 0x3f | 0x29 | 0x5d | 0x7d)
}

/// Whether `text` (before the cursor) ends inside a double quote or after a digit, where a double quote gets
/// no phantom space.
fn inside_quote_or_after_digit(text: &str) -> bool {
    let cps = utf8_decode(text);
    let Some(&last) = cps.last() else {
        return false;
    };
    if (b'0' as u32..=b'9' as u32).contains(&last) {
        return true;
    }
    let is_space = |c: u32| {
        (0x09..=0x0d).contains(&c)
            || (0x1c..=0x20).contains(&c)
            || c == 0x1680
            || (0x2000..=0x2006).contains(&c)
            || (0x2008..=0x200a).contains(&c)
            || c == 0x2028
            || c == 0x2029
            || c == 0x205f
            || c == 0x3000
    };
    let mut prev = 0u32;
    let mut quotes = 0i32;
    for &c in cps.iter().rev() {
        if c == b'"' as u32 {
            quotes += 1;
            if is_space(prev) {
                return false; // a closing quote
            }
        } else if c == b'\n' as u32 {
            break;
        }
        if is_space(c) && prev == b'"' as u32 {
            return true; // an opening quote
        }
        if is_unicode_letter(c) && prev == b'"' as u32 {
            return false; // a closing one
        }
        prev = c;
    }
    quotes % 2 == 1
}

/// Whether `cps`, two letters or more, are all capitals (`DONT`, `I'LL`; not `I`, `42` or lowercase).
fn in_capitals(cps: &[u32]) -> bool {
    cps.len() > 1
        && cps.iter().all(|&c| c == upper_case(c))
        && cps.iter().any(|&c| c != lower_case(c))
}

#[inline]
fn is_camel_case(cps: &[u32]) -> bool {
    has_camel_transition(cps)
}

fn with_case(word: &str, typed: &[u32]) -> String {
    if typed.is_empty() || typed[0] == lower_case(typed[0]) {
        return word.to_owned();
    }
    let all_caps = in_capitals(typed);
    let mut cps = utf8_decode(word);
    // A word with capitals after its first letter keeps them unless typed in capitals (#568).
    if !all_caps && cps.len() > 1 && cps[1..].iter().any(|&c| c != lower_case(c)) {
        return word.to_owned();
    }
    for (i, c) in cps.iter_mut().enumerate() {
        if all_caps || i == 0 {
            *c = upper_case(*c);
        } else {
            break;
        }
    }
    utf8_encode(&cps)
}

fn lower_case_word(w: &str) -> String {
    let mut out = String::with_capacity(w.len());
    for ch in w.chars() {
        if let Some(lc) = char::from_u32(lower_case(ch as u32)) {
            out.push(lc);
        }
    }
    out
}

/// Keeps the best `capacity` words by score, then shorter first (in code points), then alphabetically;
/// deduplicating by spelling while keeping the higher score.
fn add_result(results: &mut Vec<DecoderWord>, w: DecoderWord, capacity: usize) {
    let before = |a: &DecoderWord, b: &DecoderWord| -> Ordering {
        b.score
            .cmp(&a.score)
            .then_with(|| a.word.chars().count().cmp(&b.word.chars().count()))
            .then_with(|| a.word.cmp(&b.word))
    };
    if let Some(pos) = results.iter().position(|e| e.word == w.word) {
        if before(&w, &results[pos]) == Ordering::Less {
            results.remove(pos);
        } else {
            return;
        }
    }
    let at = results.partition_point(|e| before(e, &w) == Ordering::Less);
    if results.len() < capacity {
        results.insert(at, w);
        return;
    }
    if at == results.len() {
        return;
    }
    results.insert(at, w);
    results.pop();
}

/// Whether the period at `dot_pos` in `text` belongs to an ellipsis (`"..."`) or a non-sentence-ending
/// abbreviation (`"etc."`, `"vs."`, `"e.g."`, `"Mr."`) rather than ending a sentence (#728).
fn is_non_sentence_period(text: &str, dot_pos: usize) -> bool {
    let bytes = text.as_bytes();
    if dot_pos >= bytes.len() || bytes[dot_pos] != b'.' {
        return false;
    }
    let from = dot_pos.saturating_sub(32);
    let mut aligned = from;
    while aligned < dot_pos && !text.is_char_boundary(aligned) {
        aligned += 1;
    }
    let cps = utf8_decode(&text[aligned..dot_pos]);
    let mut start = cps.len();
    while start > 0 && is_unicode_letter(cps[start - 1]) {
        start -= 1;
    }
    // Ellipsis ("...") or multi-period abbreviation / domain ("e.g.", "i.e.", "U.S.", "Ph.D.")
    if start > 0 && cps[start - 1] == b'.' as u32 {
        return true;
    }
    if start == cps.len() {
        return false;
    }
    if start > 0 {
        let prev = cps[start - 1];
        if is_unicode_number(prev) || prev == b'_' as u32 || is_unicode_mark(prev) {
            return false;
        }
        if (prev == b'\'' as u32 || prev == 0x2019 || prev == b'-' as u32)
            && ((start > 1
                && (is_unicode_letter(cps[start - 2]) || is_unicode_number(cps[start - 2])))
                || (start == 1 && aligned > 0))
        {
            return false;
        }
    } else if aligned > 0 {
        return false;
    }
    let mut word = String::with_capacity(cps.len() - start);
    for &cp in &cps[start..] {
        if (b'A' as u32..=b'Z' as u32).contains(&cp) {
            word.push((cp as u8 + 32) as char);
        } else if (b'a' as u32..=b'z' as u32).contains(&cp) {
            word.push(cp as u8 as char);
        } else {
            return false;
        }
    }
    ABBREVIATIONS.binary_search(&word.as_str()).is_ok()
}

/// Up to two words before the cursor in the last line of `context`, nearest first.
fn ngram_context(context: &str) -> NgramContext {
    let line = match context.rfind('\n') {
        Some(nl) => &context[nl + 1..],
        None => context,
    };
    let words: Vec<&str> = line
        .split(|c| c == ' ' || c == '\t')
        .filter(|w| !w.is_empty())
        .collect();
    let mut ctx = NgramContext::default();
    for i in 0..2 {
        let Some(at) = words.len().checked_sub(1 + i) else {
            if i == 0 {
                ctx.bos = true;
            }
            break;
        };
        let w = words[at];
        let last = *w.as_bytes().last().unwrap();
        if last == b'!' || last == b'?' || (last == b'.' && !is_non_sentence_period(w, w.len() - 1)) {
            if i == 0 {
                ctx.bos = true;
            }
            break;
        }
        if !last.is_ascii_alphanumeric() && last != b'\'' {
            break;
        }
        if w.chars().count() > MAX_WORD_LENGTH {
            break;
        }
        ctx.prev[i] = w.to_owned();
        ctx.count = i + 1;
    }
    ctx
}

// --- 9-key (T9) English case & preedit helpers (#739) ---

fn apply_t9_case(word: &str, steps: &[T9Step]) -> String {
    if steps.is_empty() || word.is_empty() {
        return word.to_owned();
    }
    if !steps.iter().any(|s| s.upper) {
        return word.to_owned();
    }
    let all_upper = steps.len() > 1 && steps.iter().all(|s| s.upper || s.literal == b'\'' as u32);
    let mut cps = utf8_decode(word);
    if all_upper {
        for c in &mut cps {
            *c = upper_case(*c);
        }
        return utf8_encode(&cps);
    }
    if steps[0].upper {
        // Preserve internal capitals (e.g. iPhone, SebType) when only the first tap was capitalised (#568).
        if !(cps.len() > 1 && cps[1..].iter().any(|&c| c != lower_case(c))) && !cps.is_empty() {
            cps[0] = upper_case(cps[0]);
        }
    }
    // Preserve explicit literal uppercase taps in mixed predictive/literal input (e.g. 4355 + 'O' -> hellO).
    let mut k = 0usize;
    for step in steps {
        if k >= cps.len() {
            break;
        }
        if step.literal != b'\'' as u32 && ascii_apostrophe(cps[k]) == b'\'' as u32 {
            k += 1;
            if k >= cps.len() {
                break;
            }
        }
        if step.literal != 0 && step.upper {
            cps[k] = upper_case(cps[k]);
        }
        k += 1;
    }
    utf8_encode(&cps)
}

fn t9_literal_string(steps: &[T9Step], best_prefix: &str) -> String {
    let all_literal = steps.iter().all(|s| s.literal != 0);
    if all_literal {
        let mut cps = Vec::with_capacity(steps.len());
        for s in steps {
            cps.push(if s.upper {
                upper_case(s.literal)
            } else {
                s.literal
            });
        }
        return utf8_encode(&cps);
    }
    let prefix_cps = utf8_decode(best_prefix);
    let mut out = Vec::with_capacity(steps.len());
    let mut p_idx = 0usize;
    for step in steps {
        if step.literal != 0 {
            out.push(step.literal);
            if step.literal != b'\'' as u32 {
                while p_idx < prefix_cps.len() && ascii_apostrophe(prefix_cps[p_idx]) == b'\'' as u32 {
                    p_idx += 1;
                }
            }
            if p_idx < prefix_cps.len() {
                p_idx += 1;
            }
        } else if p_idx < prefix_cps.len() {
            while p_idx < prefix_cps.len() && prefix_cps[p_idx] == b'\'' as u32 {
                p_idx += 1;
            }
            if p_idx < prefix_cps.len() && t9_step_matches(step, prefix_cps[p_idx]) {
                out.push(lower_case(prefix_cps[p_idx]));
                p_idx += 1;
            } else {
                let ls = t9_letters(step.digit);
                let first = ls.as_bytes().first().copied().unwrap_or(step.digit);
                out.push(first as u32);
            }
        } else {
            let ls = t9_letters(step.digit);
            let first = ls.as_bytes().first().copied().unwrap_or(step.digit);
            out.push(first as u32);
        }
    }
    apply_t9_case(&utf8_encode(&out), steps)
}

fn t9_digit_string(steps: &[T9Step]) -> String {
    let mut out = String::with_capacity(steps.len());
    for s in steps {
        if s.digit != 0 {
            out.push(s.digit as char);
        } else if s.literal != 0 {
            out.push_str(&utf8_encode_cp(s.literal));
        }
    }
    out
}

fn t9_prefix_of(word: &str, steps: &[T9Step]) -> String {
    let cps = utf8_decode(word);
    let mut out = Vec::with_capacity(steps.len() + 2);
    let mut k = 0usize;
    for step in steps {
        if k >= cps.len() {
            break;
        }
        if step.literal != b'\'' as u32 {
            while k < cps.len() && ascii_apostrophe(cps[k]) == b'\'' as u32 {
                out.push(cps[k]);
                k += 1;
            }
            if k >= cps.len() {
                break;
            }
        }
        out.push(cps[k]);
        k += 1;
    }
    utf8_encode(&out)
}

/// The keyboard SebType's harness and #46 use until the frontend sends its own: a 1080 x 640 px QWERTY of
/// 108 x 160 px keys, with comma, space and period on the bottom row.
pub fn default_layout() -> Layout {
    let mut keys = Vec::with_capacity(29);
    let rows = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
    let indent = [0, 54, 162];
    for (r, row) in rows.iter().enumerate() {
        for (i, ch) in row.bytes().enumerate() {
            keys.push(KeyRect {
                code: ch as u32,
                x: indent[r] + (i as i32) * 108,
                y: (r as i32) * 160,
                width: 108,
                height: 160,
            });
        }
    }
    keys.push(KeyRect {
        code: b',' as u32,
        x: 162,
        y: 480,
        width: 108,
        height: 160,
    });
    keys.push(KeyRect {
        code: b' ' as u32,
        x: 270,
        y: 480,
        width: 540,
        height: 160,
    });
    keys.push(KeyRect {
        code: b'.' as u32,
        x: 810,
        y: 480,
        width: 108,
        height: 160,
    });
    Layout {
        width: 1080,
        height: 640,
        keys,
    }
}

struct Correction {
    typed: Vec<u32>,
    xs: Vec<i32>,
    ys: Vec<i32>,
    committed: String,
    learned: String,
    separator: String,
}

struct RankJob {
    context: String,
    typed: String,
    candidates: Vec<sebtype_lm::Candidate>,
    typed_is_word: bool,
    typed_is_learned: bool,
    gen: u64,
    t9: bool,
    t9_cap_start: bool,
    t9_candidates: Vec<T9Candidate>,
    t9_tail: Vec<String>,
}

struct WorkerState {
    rank_wanted: Option<RankJob>,
    ranked_words: Option<Ranked>,
    ranked_gen: u64,
    rank_pending: bool,
    busy: bool,
    busy_start: Option<Instant>,
    busy_until: Option<Instant>,
    ranking_gen: u64,
    rank_time: Duration,
    next_time: Duration,
    stop: bool,
    load_asked: bool,
    load_tried: bool,
    gen: u64,
    next_gen: u64,
    next_asked: u64,
    next_wanted: Option<(String, u64)>,
    next: Vec<LmWord>,
}

impl Default for WorkerState {
    fn default() -> Self {
        Self {
            rank_wanted: None,
            ranked_words: None,
            ranked_gen: u64::MAX,
            rank_pending: false,
            busy: false,
            busy_start: None,
            busy_until: None,
            ranking_gen: u64::MAX,
            rank_time: Duration::ZERO,
            next_time: Duration::ZERO,
            stop: false,
            load_asked: false,
            load_tried: false,
            gen: 0,
            next_gen: u64::MAX,
            next_asked: u64::MAX,
            next_wanted: None,
            next: Vec::new(),
        }
    }
}

impl WorkerState {
    fn expected_in(&self, time: Duration) -> Duration {
        let left = if !self.busy {
            Duration::ZERO
        } else {
            let now = Instant::now();
            let until = self.busy_until.unwrap_or(now);
            let start = self.busy_start.unwrap_or(now);
            if until > now {
                until.saturating_duration_since(now)
            } else {
                until.saturating_duration_since(start)
            }
        };
        if self.busy && self.ranking_gen == self.gen {
            left
        } else {
            left.saturating_add(time)
        }
    }

    fn begin(&mut self, time: Duration, ranking: u64) -> Instant {
        let now = Instant::now();
        self.busy = true;
        self.busy_start = Some(now);
        self.busy_until = Some(now + time);
        self.ranking_gen = ranking;
        now
    }

    fn end_rank(&mut self, start: Instant) {
        self.busy = false;
        let took = start.elapsed();
        self.rank_time = if !self.rank_time.is_zero() {
            (self.rank_time + took) / 2
        } else {
            took
        };
    }

    fn end_next(&mut self, start: Instant) {
        self.busy = false;
        let took = start.elapsed();
        self.next_time = if !self.next_time.is_zero() {
            (self.next_time + took) / 2
        } else {
            took
        };
    }

    fn posted(&mut self) -> Option<Ranked> {
        if !self.rank_pending || self.ranked_gen != self.gen {
            return None;
        }
        self.rank_pending = false;
        self.ranked_words.take()
    }
}

struct SharedState {
    mutex: Mutex<WorkerState>,
    model_mutex: Mutex<Option<EnglishLm>>,
    wake: Condvar,
    ranked: Condvar,
    model_ready: AtomicBool,
}

impl SharedState {
    fn new() -> Self {
        Self {
            mutex: Mutex::new(WorkerState::default()),
            model_mutex: Mutex::new(None),
            wake: Condvar::new(),
            ranked: Condvar::new(),
            model_ready: AtomicBool::new(false),
        }
    }
}

fn log_err(msg: std::fmt::Arguments<'_>) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{msg}");
}

fn worker_loop(paths: EnglishPaths, ready: Option<ReadyCallback>, shared: Arc<SharedState>) {
    #[cfg(target_os = "android")]
    {
        extern "C" {
            fn setpriority(
                which: std::ffi::c_int,
                who: u32,
                prio: std::ffi::c_int,
            ) -> std::ffi::c_int;
        }
        const PRIO_PROCESS: std::ffi::c_int = 0;
        // SAFETY: `setpriority(PRIO_PROCESS, 0, 5)` lowers the calling worker thread's scheduling
        // priority on Android (matching `core/src/english.cpp`).
        unsafe {
            let _ = setpriority(PRIO_PROCESS, 0, 5);
        }
    }

    let mut st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        while !st.stop
            && !(st.load_asked && !st.load_tried)
            && !((st.rank_wanted.is_some() || st.next_wanted.is_some())
                && shared.model_ready.load(AtomicOrdering::Acquire))
        {
            st = shared.wake.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        if st.stop {
            return;
        }
        if st.load_asked && !st.load_tried {
            st.load_tried = true;
            drop(st);
            let _trace = TraceSection::new(c"SebType load");
            let threads = if paths.threads > 0 {
                paths.threads
            } else if thread::available_parallelism().map_or(1, |n| n.get()) > 1 {
                2
            } else {
                1
            };
            match EnglishLm::open(
                &paths.model,
                threads,
                false,
                paths.model_offset,
                paths.model_length,
            ) {
                Ok(lm) => {
                    let mut guard = shared.model_mutex.lock().unwrap_or_else(|e| e.into_inner());
                    *guard = Some(lm);
                    shared.model_ready.store(true, AtomicOrdering::Release);
                }
                Err(e) => {
                    log_err(format_args!("sebtype: {e}"));
                }
            }
            st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            continue;
        }

        if let Some(r) = st.rank_wanted.take() {
            let rank_time = st.rank_time;
            let start = st.begin(rank_time, r.gen);
            drop(st);

            let ranked_res: Result<Ranked, String> = {
                let _trace = TraceSection::new(c"SebType rank");
                let mut guard = shared.model_mutex.lock().unwrap_or_else(|e| e.into_inner());
                match guard.as_mut() {
                    None => Err("sebtype: model not loaded".to_owned()),
                    Some(lm) => {
                        if r.t9 {
                            let mut lm_words = Vec::with_capacity(r.t9_candidates.len());
                            for c in &r.t9_candidates {
                                let mut w = c.word.clone();
                                if r.t9_cap_start && !w.is_empty() {
                                    let mut cps = utf8_decode(&w);
                                    if !(cps.len() > 1
                                        && cps[1..].iter().any(|&cp| cp != lower_case(cp)))
                                    {
                                        cps[0] = upper_case(cps[0]);
                                        w = utf8_encode(&cps);
                                    }
                                }
                                lm_words.push(w);
                            }
                            lm.score_in_context(&r.context, &lm_words).map(|log_probs| {
                                let mut scores = vec![f32::NEG_INFINITY; r.t9_candidates.len()];
                                for (i, c) in r.t9_candidates.iter().enumerate() {
                                    let lp = log_probs.get(i).copied().unwrap_or(f32::NEG_INFINITY);
                                    let user_bonus = if c.from_user {
                                        if !c.from_main { 2.5 } else { 0.6 }
                                    } else {
                                        0.0
                                    };
                                    scores[i] = lp + 0.008 * (c.prob as f32) + user_bonus;
                                }
                                let mut order: Vec<usize> = (0..r.t9_candidates.len()).collect();
                                order.sort_by(|&a, &b| desc_f32(scores[a], scores[b]));
                                let mut strip = Vec::with_capacity(order.len() + r.t9_tail.len());
                                for idx in order {
                                    strip.push(r.t9_candidates[idx].word.clone());
                                }
                                strip.extend(r.t9_tail.iter().cloned());
                                let committed = strip.first().cloned().unwrap_or_default();
                                Ranked { strip, committed }
                            })
                        } else {
                            sebtype_lm::rank(
                                lm,
                                &r.context,
                                &r.typed,
                                &r.candidates,
                                r.typed_is_word,
                                r.typed_is_learned,
                            )
                        }
                    }
                }
            };

            if !paths.rank_delay.is_zero() {
                thread::sleep(paths.rank_delay);
            }

            st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.end_rank(start);
            if r.gen != st.gen {
                continue;
            }
            match ranked_res {
                Ok(ranked) => {
                    st.ranked_words = Some(ranked);
                    st.ranked_gen = r.gen;
                    shared.ranked.notify_all();
                    drop(st);
                    if let Some(ref cb) = ready {
                        cb();
                    }
                    st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                }
                Err(e) => {
                    log_err(format_args!("sebtype: {e}"));
                    st.rank_pending = false;
                    shared.ranked.notify_all();
                    drop(st);
                    if let Some(ref cb) = ready {
                        cb();
                    }
                    st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                }
            }
            continue;
        }

        if let Some((context, gen)) = st.next_wanted.take() {
            if gen != st.gen {
                continue;
            }
            let next_time = st.next_time;
            let start = st.begin(next_time, u64::MAX);
            drop(st);

            let words_res: Result<Vec<LmWord>, String> = {
                let _trace = TraceSection::new(c"SebType next");
                let mut guard = shared.model_mutex.lock().unwrap_or_else(|e| e.into_inner());
                match guard.as_mut() {
                    None => Err("sebtype: model not loaded".to_owned()),
                    Some(lm) => lm.next_words(&context, NEXT_WORDS),
                }
            };

            st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.end_next(start);
            if gen != st.gen {
                continue;
            }
            match words_res {
                Ok(words) => {
                    st.next = words;
                    st.next_gen = gen;
                    drop(st);
                    if let Some(ref cb) = ready {
                        cb();
                    }
                    st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                }
                Err(e) => {
                    log_err(format_args!("sebtype: {e}"));
                    st.next.clear();
                    st.next_gen = gen;
                    drop(st);
                    if let Some(ref cb) = ready {
                        cb();
                    }
                    st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                }
            }
        }
    }
}

pub struct EnglishEngine {
    paths: EnglishPaths,
    main: EnDict,
    history: EnHistoryStore,
    personal: EnPersonalStore,
    personal_words: Vec<PersonalWord>,
    layout: Layout,
    prox: ProximityMap,
    field: Field,
    keys_mode: Keys,
    learning: bool,
    autocorrect: bool,
    double_space_period: bool,
    recent: Option<Arc<RecentContext>>,
    recent_scope: String,
    last_space: Option<Instant>,

    typed: Vec<u32>,
    xs: Vec<i32>,
    ys: Vec<i32>,
    t9_steps: Vec<T9Step>,
    t9_exact: Vec<T9Candidate>,
    t9_completions: Vec<T9Candidate>,
    t9_preedit: String,
    t9_literal: String,
    t9_best_prefix: String,
    t9_all_literal: bool,
    context: String,
    strip: Vec<String>,
    shortcuts: Vec<String>,
    shortcut_spelling: BTreeMap<String, String>,
    correction: bool,
    model_strip: bool,
    domains: bool,
    after_pick: bool,
    last_correction: Option<Correction>,
    phantom_space: bool,
    resumed: bool,
    tail: usize,
    after: String,
    selection: bool,
    decode_pending: bool,
    shown: Vec<String>,
    shown_correction: bool,
    shown_composing: bool,
    shown_gen: u64,
    commit: String,
    edit: Edit,

    shared: Arc<SharedState>,
    worker: Option<JoinHandle<()>>,
}

impl EnglishEngine {
    pub fn new(paths: EnglishPaths, ready: Option<ReadyCallback>) -> Self {
        let mut main = EnDict::new();
        if !main.open_file(&paths.dictionary, paths.dictionary_offset, paths.dictionary_length) {
            log_err(format_args!(
                "sebtype: can't open the English dictionary {}",
                paths.dictionary
            ));
        }
        let mut history = EnHistoryStore::new();
        if !paths.user_dir.is_empty() {
            let _ = history.open(&paths.user_dir);
        }

        let shared = Arc::new(SharedState::new());
        let worker_paths = paths.clone();
        let worker_shared = Arc::clone(&shared);
        let worker = match thread::Builder::new()
            .name("sebtype-en-lm".into())
            .spawn(move || worker_loop(worker_paths, ready, worker_shared))
        {
            Ok(handle) => Some(handle),
            Err(e) => {
                log_err(format_args!(
                    "sebtype: can't start English LM worker thread: {e}"
                ));
                None
            }
        };

        let mut engine = Self {
            paths,
            main,
            history,
            personal: EnPersonalStore::new(),
            personal_words: Vec::new(),
            layout: Layout::default(),
            prox: ProximityMap::new(),
            field: Field::Text,
            keys_mode: Keys::Letters,
            learning: true,
            autocorrect: true,
            double_space_period: false,
            recent: None,
            recent_scope: String::new(),
            last_space: None,

            typed: Vec::new(),
            xs: Vec::new(),
            ys: Vec::new(),
            t9_steps: Vec::new(),
            t9_exact: Vec::new(),
            t9_completions: Vec::new(),
            t9_preedit: String::new(),
            t9_literal: String::new(),
            t9_best_prefix: String::new(),
            t9_all_literal: false,
            context: String::new(),
            strip: Vec::new(),
            shortcuts: Vec::new(),
            shortcut_spelling: BTreeMap::new(),
            correction: false,
            model_strip: false,
            domains: false,
            after_pick: false,
            last_correction: None,
            phantom_space: false,
            resumed: false,
            tail: 0,
            after: String::new(),
            selection: false,
            decode_pending: false,
            shown: Vec::new(),
            shown_correction: false,
            shown_composing: false,
            shown_gen: 0,
            commit: String::new(),
            edit: Edit::default(),

            shared,
            worker,
        };
        engine.set_layout(&default_layout());
        engine
    }

    fn space_ends_sentence(&self) -> bool {
        if !self.context.ends_with(' ') || self.context.len() < 2 {
            return false;
        }
        let Some(ch) = self.context[..self.context.len() - 1].chars().next_back() else {
            return false;
        };
        let c = ch as u32;
        is_letter(c)
            || (b'0' as u32..=b'9' as u32).contains(&c)
            || matches!(c, 0x29 | 0x5d | 0x7d | 0x22 | 0x27)
    }

    fn after_at(&self) -> &str {
        let start = self
            .context
            .rfind(|c| matches!(c, ' ' | '\t' | '\n'))
            .map_or(0, |i| i + 1);
        let word = &self.context[start..];
        match word.rfind('@') {
            Some(at) => &word[at + 1..],
            None => "",
        }
    }

    fn at_email(&self) -> bool {
        let start = self
            .context
            .rfind(|c| matches!(c, ' ' | '\t' | '\n'))
            .map_or(0, |i| i + 1);
        self.context[start..].contains('@')
    }

    fn domains_for(&self, typed: &str) -> Vec<String> {
        let lower = lower_case_word(typed);
        EMAIL_DOMAINS
            .iter()
            .filter(|&&d| d.starts_with(&lower) && lower != d)
            .map(|&d| d.to_owned())
            .collect()
    }

    fn list(&mut self) -> Vec<String> {
        if !self.holding() {
            self.shown = self.current_list();
            self.shown_correction = self.correction;
            self.shown_composing = self.composing_now();
            self.shown_gen = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner()).gen;
        }
        self.shown.clone()
    }

    fn holding(&self) -> bool {
        if self.t9_composing() {
            return false;
        }
        if self.composing_now() && self.decode_pending {
            return true;
        }
        if !self.shared.model_ready.load(AtomicOrdering::Acquire) {
            return false;
        }
        let st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        if self.composing_now() {
            return st.rank_pending
                && st.ranked_gen != st.gen
                && st.expected_in(st.rank_time) <= HOLD;
        }
        st.next_asked == st.gen
            && st.next_gen != st.gen
            && self.field == Field::Text
            && self.main.valid()
            && !self.at_email()
            && st.expected_in(st.next_time) <= HOLD
    }

    fn known(&self, word: &str) -> bool {
        let small = lower_case_word(word);
        let mut cps = utf8_decode(&small);
        if !cps.is_empty() {
            cps[0] = upper_case(cps[0]);
        }
        let titled = utf8_encode(&cps);
        for w in [word, small.as_str(), titled.as_str()] {
            if self.main.has(w) || self.history.has(w) || self.personal.has(w) {
                return true;
            }
        }
        false
    }

    fn current_list(&mut self) -> Vec<String> {
        if self.composing_now() {
            self.take_ranking();
            return self.strip.clone();
        }
        self.domains = self.at_email();
        if self.domains {
            let suffix = self.after_at().to_owned();
            return self.domains_for(&suffix);
        }
        if self.field != Field::Text || !self.main.valid() {
            return Vec::new();
        }
        let mut words: Vec<String> = Vec::new();
        {
            let st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            if st.next_gen == st.gen {
                for w in &st.next {
                    if self.known(&w.word) {
                        words.push(w.word.clone());
                    }
                }
            }
        }
        if words.is_empty() && !self.paths.user_dir.is_empty() {
            let ctx = ngram_context(&ascii_apostrophes_str(&self.context));
            let now = now_unix_sec();
            for w in self.history.predict(&ctx, MAX_RESULTS, now) {
                if !words.contains(&w.word) {
                    words.push(w.word);
                }
            }
        }
        words.retain(|w| !self.main.offensive(w) && !self.main.offensive(&lower_case_word(w)));
        words
    }

    fn typed_changed(&mut self) {
        self.changed();
        self.decode_pending = true;
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        st.rank_pending = false;
        st.rank_wanted = None;
    }

    #[inline]
    fn t9_active(&self) -> bool {
        self.keys_mode == Keys::NineKey
    }

    #[inline]
    fn t9_composing(&self) -> bool {
        !self.t9_steps.is_empty()
    }

    #[inline]
    fn composing_now(&self) -> bool {
        !self.typed.is_empty() || !self.t9_steps.is_empty()
    }

    fn current_preedit_text(&self) -> String {
        if self.t9_composing() {
            self.t9_preedit.clone()
        } else {
            utf8_encode(&self.typed)
        }
    }

    fn spelt_t9(&self, w: &str) -> String {
        if let Some(saved) = self.shortcut_spelling.get(w) {
            return saved.clone();
        }
        if let Some(saved) = self.personal.spellings().get(w) {
            return apply_t9_case(saved, &self.t9_steps);
        }
        apply_t9_case(w, &self.t9_steps)
    }

    fn show_t9(&mut self, ranked_main: &[String], tail: &[String]) {
        let mut ranked_words: Vec<String> = Vec::new();
        let push_to = |dst: &mut Vec<String>, w: String| {
            if !w.is_empty() && !dst.contains(&w) {
                dst.push(w);
            }
        };

        if self.t9_all_literal {
            let lit_lower = lower_case_word(&self.t9_literal);
            let mut promoted = false;
            for w in ranked_main {
                let sw = self.spelt_t9(w);
                if lower_case_word(&sw) == lit_lower {
                    push_to(&mut ranked_words, sw);
                    promoted = true;
                    break;
                }
            }
            if !promoted {
                push_to(&mut ranked_words, self.t9_literal.clone());
            }
            for w in ranked_main {
                push_to(&mut ranked_words, self.spelt_t9(w));
            }
            push_to(&mut ranked_words, self.t9_literal.clone());
        } else {
            for w in ranked_main {
                push_to(&mut ranked_words, self.spelt_t9(w));
            }
        }

        if self.t9_all_literal || !self.t9_exact.is_empty() {
            self.t9_preedit = ranked_words
                .first()
                .cloned()
                .unwrap_or_else(|| self.t9_literal.clone());
        } else if !ranked_words.is_empty() && !self.t9_completions.is_empty() {
            self.t9_preedit = t9_prefix_of(&ranked_words[0], &self.t9_steps);
        } else {
            self.t9_preedit = self.t9_literal.clone();
        }

        self.strip.clear();
        if let Some(first) = ranked_words.first() {
            push_to(&mut self.strip, first.clone());
        }
        let shortcuts_snapshot = self.shortcuts.clone();
        for s in &shortcuts_snapshot {
            let sp = self.spelt_t9(s);
            push_to(&mut self.strip, sp);
        }
        for w in ranked_words.iter().skip(1) {
            push_to(&mut self.strip, w.clone());
        }
        for w in tail {
            let sp = self.spelt_t9(w);
            push_to(&mut self.strip, sp);
        }
        if self.t9_exact.is_empty() && !self.t9_literal.is_empty() {
            push_to(&mut self.strip, self.t9_literal.clone());
        }
        if self.t9_exact.is_empty() && !self.t9_all_literal {
            let digits = t9_digit_string(&self.t9_steps);
            if !digits.is_empty() {
                push_to(&mut self.strip, digits);
            }
        }
        if self.strip.is_empty() && !self.t9_literal.is_empty() {
            self.strip.push(self.t9_literal.clone());
        }

        self.correction = self
            .strip
            .first()
            .is_some_and(|first| first == &self.t9_preedit);
    }

    fn t9_decode_now(&mut self) {
        self.changed();
        self.decode_pending = true;
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.rank_pending = false;
            st.rank_wanted = None;
        }
        self.model_strip = false;
        self.domains = false;
        self.shortcuts.clear();
        self.shortcut_spelling.clear();
        self.t9_exact.clear();
        self.t9_completions.clear();
        self.t9_all_literal = self.t9_steps.iter().all(|s| s.literal != 0);

        let mut best_prefix = self.t9_best_prefix.clone();
        if self.t9_steps.len() < MAX_WORD_LENGTH {
            best_prefix.clear();
            for w in &self.personal_words {
                let sc = ascii_apostrophes_vec(&utf8_decode(&w.shortcut));
                if sc.len() != self.t9_steps.len() {
                    continue;
                }
                if sc
                    .iter()
                    .zip(&self.t9_steps)
                    .all(|(&cp, step)| t9_step_matches(step, cp))
                {
                    let key = ascii_apostrophes_str(&w.word);
                    if !self.shortcuts.contains(&key) {
                        self.shortcuts.push(key.clone());
                    }
                    self.shortcut_spelling.entry(key).or_insert_with(|| w.word.clone());
                }
            }

            let mut exact_by_word: BTreeMap<String, T9Candidate> = BTreeMap::new();
            let mut comp_by_lower: BTreeMap<String, T9Candidate> = BTreeMap::new();
            let mut merge = |cands: Vec<T9Candidate>, shortcuts: &mut Vec<String>| {
                for c in cands {
                    if c.shortcut {
                        if !shortcuts.contains(&c.word) {
                            shortcuts.push(c.word);
                        }
                        continue;
                    }
                    let (bucket, key) = if c.exact {
                        (&mut exact_by_word, c.word.clone())
                    } else {
                        (&mut comp_by_lower, lower_case_word(&c.word))
                    };
                    match bucket.get_mut(&key) {
                        None => {
                            bucket.insert(key, c);
                        }
                        Some(cur) => {
                            cur.from_user |= c.from_user;
                            cur.from_main |= c.from_main;
                            if (c.from_user && !cur.from_main) || c.prob > cur.prob {
                                cur.word = c.word;
                                cur.prob = cur.prob.max(c.prob);
                            }
                        }
                    }
                }
            };

            if self.main.valid() {
                let ctx = ngram_context(&ascii_apostrophes_str(&self.context));
                let now = now_unix_sec();
                let main_cands = t9_suggest_en_dict(&self.main, &self.t9_steps, Some(&mut best_prefix));
                merge(main_cands, &mut self.shortcuts);
                if !self.history.trie().empty() {
                    let hist_cb = |w: &str, f: u8| self.history.context_freq(&ctx, w, f, now);
                    let hist_cands = t9_suggest_memory_trie(
                        self.history.trie(),
                        &self.t9_steps,
                        Some(&hist_cb),
                        Some(&mut best_prefix),
                    );
                    merge(hist_cands, &mut self.shortcuts);
                }
                if !self.personal.empty() {
                    let pers_cands = t9_suggest_memory_trie(
                        self.personal.trie(),
                        &self.t9_steps,
                        None,
                        Some(&mut best_prefix),
                    );
                    merge(pers_cands, &mut self.shortcuts);
                }
            }

            let rank_score = |c: &T9Candidate| -> i32 {
                c.prob + if c.from_user && !c.from_main { 20 } else if c.from_user { 10 } else { 0 }
            };
            let mut exact_lowers: HashSet<String> = HashSet::new();
            for (_, c) in exact_by_word {
                exact_lowers.insert(lower_case_word(&c.word));
                self.t9_exact.push(c);
            }
            self.t9_exact.sort_by(|a, b| {
                rank_score(b)
                    .cmp(&rank_score(a))
                    .then_with(|| a.word.cmp(&b.word))
            });
            for (k, c) in comp_by_lower {
                if !exact_lowers.contains(&k) {
                    self.t9_completions.push(c);
                }
            }
            self.t9_completions.sort_by(|a, b| {
                rank_score(b)
                    .cmp(&rank_score(a))
                    .then_with(|| a.word.cmp(&b.word))
            });
            self.t9_best_prefix = self
                .t9_exact
                .first()
                .map(|c| c.word.clone())
                .unwrap_or_else(|| best_prefix.clone());
        }

        self.t9_literal = t9_literal_string(&self.t9_steps, &best_prefix);
        let mut main_list: Vec<String> = self.t9_exact.iter().map(|c| c.word.clone()).collect();
        let mut tail_list: Vec<String> = Vec::new();
        for c in &self.t9_completions {
            if self.t9_exact.is_empty() {
                main_list.push(c.word.clone());
            } else {
                tail_list.push(c.word.clone());
            }
        }
        self.show_t9(&main_list, &tail_list);
    }

    fn effective_lm_context(&self) -> String {
        if self.field != Field::Text || self.recent_scope.is_empty() {
            return self.context.clone();
        }
        let Some(ref recent) = self.recent else {
            return self.context.clone();
        };
        let rec = recent.recent_text(&self.recent_scope, CONTEXT_CHARS);
        RecentContext::compose_context(&rec, &self.context, CONTEXT_CHARS)
    }

    fn t9_dispatch_lm(&mut self) {
        if !self.shared.model_ready.load(AtomicOrdering::Acquire)
            || self.t9_steps.is_empty()
            || self.t9_steps.len() >= MAX_WORD_LENGTH
        {
            return;
        }
        const MAX_LM_EXACT: usize = 12;
        const MAX_LM_COMPLETIONS: usize = 8;
        let pool = if !self.t9_exact.is_empty() {
            &self.t9_exact
        } else {
            &self.t9_completions
        };
        if pool.len() < 2 {
            return;
        }
        let limit = if !self.t9_exact.is_empty() {
            MAX_LM_EXACT
        } else {
            MAX_LM_COMPLETIONS
        };

        // Sentence-start capitalization MUST reflect live on-screen `self.context` only.
        let live_end = self
            .context
            .as_bytes()
            .iter()
            .rposition(|&b| !matches!(b, b' ' | b'\n' | b'\t'));
        let t9_cap_start = self.t9_steps[0].upper
            || match live_end {
                None => true,
                Some(idx) => {
                    let b = self.context.as_bytes()[idx];
                    b == b'\n'
                        || b == b'!'
                        || b == b'?'
                        || (b == b'.' && !is_non_sentence_period(&self.context, idx))
                }
            };

        let mut t9_candidates = Vec::new();
        let mut t9_tail = Vec::new();
        for (i, c) in pool.iter().enumerate() {
            if i < limit {
                t9_candidates.push(c.clone());
            } else {
                t9_tail.push(c.word.clone());
            }
        }
        if !self.t9_exact.is_empty() {
            for c in &self.t9_completions {
                t9_tail.push(c.word.clone());
            }
        }
        let ctx = self.effective_lm_context();
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        let gen = st.gen;
        st.rank_wanted = Some(RankJob {
            context: ctx,
            typed: String::new(),
            candidates: Vec::new(),
            typed_is_word: false,
            typed_is_learned: false,
            gen,
            t9: true,
            t9_cap_start,
            t9_candidates,
            t9_tail,
        });
        st.rank_pending = true;
        self.shared.wake.notify_all();
    }

    fn decode_typed(&mut self) {
        self.decode_pending = false;
        let letters = ascii_apostrophes_vec(&self.typed);
        let typed = utf8_encode(&letters);
        self.correction = false;
        self.model_strip = false;
        self.strip.clear();

        // Right after "@": domains, never a correction.
        self.domains = self.context.ends_with('@');
        if self.domains {
            self.strip = self.domains_for(&typed);
            return;
        }
        if !self.main.valid() {
            return;
        }

        let context = ngram_context(&ascii_apostrophes_str(&self.context));
        let now = now_unix_sec();
        let has_hist_ctx = self.history.has_context(&context);
        let session_boosts: HashMap<String, f32> = if self.field == Field::Text
            && self.learning
            && !self.recent_scope.is_empty()
        {
            self.recent
                .as_ref()
                .map(|r| r.session_weights(&self.recent_scope, Some(Lang::English)))
                .unwrap_or_default()
        } else {
            HashMap::new()
        };

        let record_hit = |dst: &mut Vec<DecoderWord>, w: &DecoderWord| {
            for e in dst.iter_mut() {
                if e.word == w.word {
                    if w.score > e.score {
                        *e = w.clone();
                    }
                    return;
                }
            }
            dst.push(w.clone());
        };

        let mut personal_hits: Vec<DecoderWord> = Vec::new();
        let mut history_hits: Vec<DecoderWord> = Vec::new();
        let results = {
            let hist_freq_closure = |w: &str, f: u8| self.history.context_freq(&context, w, f, now);
            let hist_freq_cb: FreqCallback<'_> = &hist_freq_closure;
            let dict_boost_closure = |w: &str| -> f32 {
                let mut boost = 0.0f32;
                if has_hist_ctx {
                    let cf = self.history.context_freq(&context, w, 0, now);
                    if cf > 0 {
                        boost = boost.max((cf as f32 / 250.0).min(1.0));
                    }
                }
                if !session_boosts.is_empty() {
                    let lw = w.to_ascii_lowercase();
                    if let Some(&sw) = session_boosts.get(&lw) {
                        boost = boost.max(0.85 * sw);
                    }
                }
                boost
            };
            let dict_ctx_boost: Option<ContextBoostCallback<'_>> =
                if has_hist_ctx || !session_boosts.is_empty() {
                    Some(&dict_boost_closure)
                } else {
                    None
                };
            suggest_all_lexicons(
                &self.main,
                &self.personal,
                &self.history,
                &self.prox,
                &letters,
                &self.xs,
                &self.ys,
                hist_freq_cb,
                dict_ctx_boost,
                &mut personal_hits,
                &mut history_hits,
                &record_hit,
            )
        };

        let typed_lower: Vec<u32> = letters.iter().map(|&c| lower_case(c)).collect();
        self.shortcuts.clear();
        self.shortcut_spelling.clear();
        for w in &self.personal_words {
            let sc_lower: Vec<u32> = ascii_apostrophes_vec(&utf8_decode(&w.shortcut))
                .into_iter()
                .map(lower_case)
                .collect();
            if sc_lower == typed_lower {
                let ascii_w = ascii_apostrophes_str(&w.word);
                if !self.shortcuts.contains(&ascii_w) {
                    self.shortcuts.push(ascii_w.clone());
                }
                self.shortcut_spelling
                    .entry(ascii_w)
                    .or_insert_with(|| w.word.clone());
            }
        }
        if let Some(first) = results.first() {
            if first.kind == CandidateKind::Shortcut && !self.shortcuts.contains(&first.word) {
                self.shortcuts.push(first.word.clone());
            }
        }

        let typed_lower_text = lower_case_word(&typed);
        let typed_camel = is_camel_case(&letters);
        let main_has_lower = self.main.has(&typed_lower_text);

        // 1-commit same-app SessionCache entity supply & autocorrect shield (#815).
        let mut session_words: Vec<String> = Vec::new();
        let mut session_exact = false;
        if self.field == Field::Text
            && self.learning
            && !self.recent_scope.is_empty()
            && !typed_lower_text.is_empty()
        {
            if let Some(ref recent) = self.recent {
                for m in recent.matching_entries(
                    &self.recent_scope,
                    &typed_lower_text,
                    6,
                    Some(Lang::English),
                ) {
                    let w = ascii_apostrophes_str(&m.text);
                    let wcps = utf8_decode(&w);
                    if wcps.len() < 2 || wcps.len() >= MAX_WORD_LENGTH {
                        continue;
                    }
                    if !wcps.iter().all(|&c| is_letter(c) || c == b'\'' as u32) {
                        continue;
                    }
                    if self.main.offensive(&w) || self.main.offensive(&lower_case_word(&w)) {
                        continue;
                    }
                    let wl = lower_case_word(&w);
                    if !wl.starts_with(&typed_lower_text) {
                        continue;
                    }
                    if wl == typed_lower_text {
                        session_exact = true;
                    }
                    if !session_words.contains(&w) {
                        session_words.push(w);
                    }
                }
            }
        }

        // Non-LM autocorrect rule (used before the model loads or if a ranking times out).
        let mut committed = typed.clone();
        let mut strip: Vec<String> = Vec::new();
        let mut typed_found = session_exact;
        for w in &results {
            if w.word == typed {
                typed_found = true;
            } else {
                if typed_camel
                    && !main_has_lower
                    && lower_case_word(&w.word) == typed_lower_text
                    && !is_camel_case(&utf8_decode(&w.word))
                {
                    continue;
                }
                if !strip.contains(&w.word) {
                    strip.push(w.word.clone());
                }
            }
        }
        if typed_lower_text.len() >= 2 {
            let mut added_user = 0usize;
            for hits in [&personal_hits, &history_hits] {
                for w in hits {
                    if added_user >= 2 {
                        break;
                    }
                    if !is_camel_case(&utf8_decode(&w.word)) {
                        continue;
                    }
                    let wl = lower_case_word(&w.word);
                    if wl == typed_lower_text
                        || !wl.starts_with(&typed_lower_text)
                        || self.main.has(&w.word)
                    {
                        continue;
                    }
                    if !strip.contains(&w.word) {
                        let pos = strip.len().min(1 + added_user);
                        strip.insert(pos, w.word.clone());
                        added_user += 1;
                    }
                }
            }
        }
        for sw in &session_words {
            if lower_case_word(sw) != typed_lower_text && !strip.contains(sw) {
                strip.push(sw.clone());
            }
        }
        if let (Some(first), Some(strip_first)) = (results.first(), strip.first()) {
            let whitelisted = first.kind == CandidateKind::Whitelist;
            let first_is_main_camel =
                self.main.has(&first.word) && is_camel_case(&utf8_decode(&first.word));
            let preserve_mixed = typed_camel && !main_has_lower && !first_is_main_camel;
            let allowed = whitelisted || (letters.len() > 1 && !typed_found && !preserve_mixed);
            let strong = whitelisted
                || (first.appropriate_for_autocorrect
                    && normalized_score(&letters, &first.word, first.score) >= AUTOCORRECT_THRESHOLD);
            if allowed && first.kind != CandidateKind::Shortcut && strong {
                committed = strip_first.clone();
            }
        }
        self.show(strip, committed);

        if !self.shared.model_ready.load(AtomicOrdering::Acquire)
            || letters.is_empty()
            || letters.len() >= MAX_WORD_LENGTH
        {
            return;
        }

        let lowered = if typed != typed_lower_text {
            let hist_freq_closure = |w: &str, f: u8| self.history.context_freq(&context, w, f, now);
            let hist_freq_cb: FreqCallback<'_> = &hist_freq_closure;
            let dict_boost_closure = |w: &str| -> f32 {
                let mut boost = 0.0f32;
                if has_hist_ctx {
                    let cf = self.history.context_freq(&context, w, 0, now);
                    if cf > 0 {
                        boost = boost.max((cf as f32 / 250.0).min(1.0));
                    }
                }
                if !session_boosts.is_empty() {
                    let lw = w.to_ascii_lowercase();
                    if let Some(&sw) = session_boosts.get(&lw) {
                        boost = boost.max(0.85 * sw);
                    }
                }
                boost
            };
            let dict_ctx_boost: Option<ContextBoostCallback<'_>> =
                if has_hist_ctx || !session_boosts.is_empty() {
                    Some(&dict_boost_closure)
                } else {
                    None
                };
            suggest_all_lexicons(
                &self.main,
                &self.personal,
                &self.history,
                &self.prox,
                &typed_lower,
                &self.xs,
                &self.ys,
                hist_freq_cb,
                dict_ctx_boost,
                &mut personal_hits,
                &mut history_hits,
                &record_hit,
            )
        } else {
            Vec::new()
        };
        let ranked: &[DecoderWord] = if typed != typed_lower_text {
            &lowered
        } else {
            &results
        };

        let user_has = |w: &str| self.history.has(w) || self.personal.has(w);
        let all_caps = |w: &str| in_capitals(&utf8_decode(w));
        let pick_user_case = |pool: &[DecoderWord], has_fn: &dyn Fn(&str) -> bool| -> String {
            let mut mixed_match = String::new();
            let mut plain_match = String::new();
            for dw in pool {
                let w = &dw.word;
                if lower_case_word(w) != typed_lower_text || all_caps(w) || !has_fn(w) {
                    continue;
                }
                if is_camel_case(&utf8_decode(w)) {
                    if mixed_match.is_empty() {
                        mixed_match = w.clone();
                    }
                } else if plain_match.is_empty() {
                    plain_match = w.clone();
                }
            }
            if !mixed_match.is_empty() {
                return with_case(&mixed_match, &letters);
            }
            if !plain_match.is_empty() {
                return if typed_camel {
                    typed.clone()
                } else {
                    with_case(&plain_match, &letters)
                };
            }
            String::new()
        };

        let mut learned = String::new();
        if !self.main.has(&typed) {
            if self.personal.has(&typed) {
                learned = typed.clone();
            } else if !main_has_lower {
                learned = pick_user_case(&personal_hits, &|w| self.personal.has(w));
            }
            if learned.is_empty() && self.history.has(&typed) {
                if !typed_camel && !main_has_lower {
                    for dw in &history_hits {
                        if lower_case_word(&dw.word) == typed_lower_text
                            && is_camel_case(&utf8_decode(&dw.word))
                            && self.history.has(&dw.word)
                        {
                            learned = with_case(&dw.word, &letters);
                            break;
                        }
                    }
                }
                if learned.is_empty() {
                    learned = typed.clone();
                }
            }
            if learned.is_empty() && !main_has_lower {
                learned = pick_user_case(&history_hits, &|w| self.history.has(w));
                if learned.is_empty() && session_exact {
                    let mut mixed_session = String::new();
                    let mut plain_session = String::new();
                    for w in &session_words {
                        if lower_case_word(w) != typed_lower_text {
                            continue;
                        }
                        if w == &typed {
                            learned = typed.clone();
                            break;
                        }
                        if all_caps(w) {
                            continue;
                        }
                        if is_camel_case(&utf8_decode(w)) {
                            if mixed_session.is_empty() {
                                mixed_session = w.clone();
                            }
                        } else if plain_session.is_empty() {
                            plain_session = w.clone();
                        }
                    }
                    if learned.is_empty() {
                        if !mixed_session.is_empty() {
                            learned = with_case(&mixed_session, &letters);
                        } else if !plain_session.is_empty() {
                            learned = if typed_camel {
                                typed.clone()
                            } else {
                                with_case(&plain_session, &letters)
                            };
                        } else {
                            learned = typed.clone();
                        }
                    }
                }
            }
        }

        let score_against: &[u32] = if typed != typed_lower_text {
            &typed_lower
        } else {
            &letters
        };

        let stray = letters.len() > 1 && letters[1..].iter().any(|&c| c != lower_case(c));
        let mut main_camel_exact = String::new();
        let mut has_main_camel_cand = false;
        if stray && learned.is_empty() && !self.main.has(&typed) && !main_has_lower && !all_caps(&typed)
        {
            for (i, r) in ranked.iter().enumerate() {
                if !is_camel_case(&utf8_decode(&r.word)) || !self.main.has(&r.word) {
                    continue;
                }
                if lower_case_word(&r.word) == typed_lower_text {
                    if main_camel_exact.is_empty() {
                        main_camel_exact = r.word.clone();
                    }
                    has_main_camel_cand = true;
                    break;
                }
                if i == 0 && normalized_score(score_against, &r.word, r.score) >= AUTOCORRECT_THRESHOLD
                {
                    has_main_camel_cand = true;
                }
            }
        }

        let read_small =
            learned.is_empty() && !self.main.has(&typed) && stray && !all_caps(&typed) && main_has_lower;
        let read_main_camel = learned.is_empty() && stray && !main_camel_exact.is_empty();
        let cased: &[u32] = if read_small { &typed_lower } else { &letters };
        let word = if !learned.is_empty() {
            learned.clone()
        } else if read_main_camel {
            main_camel_exact
        } else {
            utf8_encode(cased)
        };
        let word_camel = is_camel_case(&utf8_decode(&word));
        let has_in_ranked = |w: &str| ranked.iter().any(|r| r.word == w);

        let preserve_typed =
            !learned.is_empty() || (typed_camel && !main_has_lower && !has_main_camel_cand);
        let mut lm_candidates: Vec<sebtype_lm::Candidate> = Vec::new();
        let mut typed_is_word = false;

        for w in ranked {
            let same = w.word == word || with_case(&w.word, cased) == word;
            typed_is_word |= same;
            if self.shortcuts.contains(&w.word) {
                continue;
            }
            let small = lower_case_word(&w.word);
            if !same
                && small == typed_lower_text
                && !self.main.has(&w.word)
                && !is_camel_case(&utf8_decode(&w.word))
                && (typed_camel || word_camel)
            {
                continue;
            }
            if !same
                && small != w.word
                && !all_caps(&w.word)
                && small.contains('\'')
                && has_in_ranked(&small)
            {
                continue;
            }
            lm_candidates.push(sebtype_lm::Candidate {
                word: if same { word.clone() } else { w.word.clone() },
                decoder_score: normalized_score(score_against, &w.word, w.score),
                learned: !same
                    && small.starts_with(&typed_lower_text)
                    && !self.main.has(&w.word)
                    && user_has(&w.word),
            });
        }

        // Ensure up to 2 learned/personal mixed-case exact-prefix completions stay inside sebtype_lm's scored pool (#858).
        if typed_lower_text.len() >= 2 {
            let mut user_promoted = 0usize;
            let mut user_insert_pos = lm_candidates.len().min(1);
            let mut ensure_prefix_candidate = |dw: &DecoderWord| {
                if user_promoted >= 2 {
                    return;
                }
                if !is_camel_case(&utf8_decode(&dw.word)) {
                    return;
                }
                let wl = lower_case_word(&dw.word);
                if wl == typed_lower_text
                    || !wl.starts_with(&typed_lower_text)
                    || self.main.has(&dw.word)
                    || !user_has(&dw.word)
                {
                    return;
                }
                if self.shortcuts.contains(&dw.word) {
                    return;
                }
                for i in 0..lm_candidates.len() {
                    if lower_case_word(&lm_candidates[i].word) != wl {
                        continue;
                    }
                    if lm_candidates[i].word != dw.word {
                        return;
                    }
                    if i > user_insert_pos {
                        let cand = lm_candidates.remove(i);
                        lm_candidates.insert(user_insert_pos, cand);
                        user_insert_pos += 1;
                    } else {
                        user_insert_pos = user_insert_pos.max(i + 1);
                    }
                    user_promoted += 1;
                    return;
                }
                lm_candidates.insert(
                    user_insert_pos,
                    sebtype_lm::Candidate::learned(
                        dw.word.clone(),
                        normalized_score(score_against, &dw.word, dw.score),
                    ),
                );
                user_insert_pos += 1;
                user_promoted += 1;
            };
            for dw in &personal_hits {
                ensure_prefix_candidate(dw);
            }
            for dw in &history_hits {
                ensure_prefix_candidate(dw);
            }
        }

        // Inject up to 2 recent SessionCache prefix completions near the front.
        let mut injected = 0usize;
        let mut insert_pos = lm_candidates.len().min(1);
        for sw in &session_words {
            if injected >= 2 {
                break;
            }
            let sw_lower = lower_case_word(sw);
            if sw_lower == typed_lower_text {
                continue;
            }
            let dup = lm_candidates
                .iter()
                .any(|c| lower_case_word(&c.word) == sw_lower);
            if dup {
                continue;
            }
            lm_candidates.insert(
                insert_pos,
                sebtype_lm::Candidate {
                    word: sw.clone(),
                    decoder_score: 1.0,
                    learned: !self.main.has(sw),
                },
            );
            insert_pos += 1;
            injected += 1;
        }

        let lm_ctx = self.effective_lm_context();
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        let gen = st.gen;
        st.rank_wanted = Some(RankJob {
            context: lm_ctx,
            typed: word,
            candidates: lm_candidates,
            typed_is_word,
            typed_is_learned: preserve_typed,
            gen,
            t9: false,
            t9_cap_start: false,
            t9_candidates: Vec::new(),
            t9_tail: Vec::new(),
        });
        st.rank_pending = true;
        self.shared.wake.notify_all();
    }

    fn show(&mut self, mut strip: Vec<String>, mut committed: String) {
        let typed = utf8_encode(&self.typed);
        let letters = ascii_apostrophes_str(&typed);
        let before = self.context.as_bytes().last().copied().unwrap_or(b' ');
        if !self.autocorrect
            || self.resumed
            || before == b'.'
            || before == b'/'
            || before == b':'
            || before.is_ascii_digit()
        {
            if committed != letters
                && lower_case_word(&committed) == lower_case_word(&letters)
                && is_camel_case(&utf8_decode(&committed))
                && !strip.contains(&committed)
            {
                strip.insert(0, committed);
            }
            committed = letters.clone();
        }
        let ps = self.personal.spellings();
        let spelt = |w: &str| -> String {
            if w == letters {
                return typed.clone();
            }
            if let Some(saved) = self.shortcut_spelling.get(w) {
                return with_case(saved, &self.typed);
            }
            if let Some(saved) = ps.get(w) {
                return with_case(saved, &self.typed);
            }
            if typed != letters {
                with_case(&curly_apostrophes(w), &self.typed)
            } else {
                with_case(w, &self.typed)
            }
        };
        for w in &mut strip {
            *w = spelt(w);
        }
        committed = spelt(&committed);
        self.strip.clear();
        self.correction = committed != typed;
        if self.correction {
            self.strip.push(committed);
        }
        self.strip.push(typed.clone());
        for w in strip {
            if w != typed && !self.strip.contains(&w) {
                self.strip.push(w);
            }
        }
    }

    fn take_ranking(&mut self) {
        let ranked = {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.posted()
        };
        if let Some(r) = ranked {
            self.show_ranking(&r);
        }
    }

    fn take_ranking_for_space(&mut self) {
        let _trace = TraceSection::new(c"SebType space");
        let outcome;
        let ranked = {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            if !st.rank_pending {
                outcome = if self.model_strip { c"ready" } else { c"none" };
            } else if st.ranked_gen == st.gen {
                outcome = c"ready";
            } else if st.expected_in(st.rank_time) > RANK_WAIT {
                outcome = c"skipped";
            } else {
                let (guard, res) = self
                    .shared
                    .ranked
                    .wait_timeout_while(st, RANK_WAIT, |s| s.rank_pending && s.ranked_gen != s.gen)
                    .unwrap_or_else(|e| e.into_inner());
                st = guard;
                outcome = if !res.timed_out() || st.ranked_gen == st.gen {
                    c"waited"
                } else {
                    c"late"
                };
            }
            st.posted()
        };
        if let Some(r) = ranked {
            self.show_ranking(&r);
        }
        let _mark = TraceSection::new(outcome);
    }

    fn show_ranking(&mut self, ranked: &Ranked) {
        if self.t9_composing() {
            self.show_t9(&ranked.strip, &[]);
            self.model_strip = true;
            return;
        }
        let mut strip = self.shortcuts.clone();
        strip.extend(ranked.strip.iter().cloned());
        let committed = if self.shortcuts.is_empty() {
            ranked.committed.clone()
        } else {
            ascii_apostrophes_str(&utf8_encode(&self.typed))
        };
        self.show(strip, committed);
        self.model_strip = true;
    }

    fn decision(&mut self) -> String {
        if self.t9_composing() {
            if self.decode_pending {
                self.decode_pending = false;
                self.t9_dispatch_lm();
            }
            self.take_ranking_for_space();
            return self.t9_preedit.clone();
        }
        if self.decode_pending {
            self.decode_typed();
        }
        self.take_ranking_for_space();
        if self.correction {
            self.strip.first().cloned().unwrap_or_default()
        } else {
            utf8_encode(&self.typed)
        }
    }

    fn commit_t9_decision(&mut self) {
        let learnable = !self.t9_exact.is_empty() || self.t9_all_literal;
        let chosen = self.decision();
        if learnable {
            let _ = self.commit_word(&chosen, false);
        } else {
            self.reset_word();
            self.commit.push_str(&chosen);
            self.context.push_str(&chosen);
        }
    }

    fn commit_typed(&mut self) {
        self.leave_tail();
        if self.t9_composing() {
            let text = self.t9_preedit.clone();
            self.reset_word();
            self.commit.push_str(&text);
            self.context.push_str(&text);
            return;
        }
        if self.typed.is_empty() {
            return;
        }
        let typed = utf8_encode(&self.typed);
        self.reset_word();
        self.commit.push_str(&typed);
        self.context.push_str(&typed);
    }

    fn commit_word(&mut self, word: &str, picked: bool) -> String {
        let learned = self.learn_word(word, picked);
        self.reset_word();
        self.commit.push_str(word);
        self.context.push_str(word);
        learned
    }

    fn learn_word(&mut self, typed: &str, picked: bool) -> String {
        let word = ascii_apostrophes_str(typed);
        let word_cps = utf8_decode(&word);
        if !self.learning
            || self.paths.user_dir.is_empty()
            || !self.main.valid()
            || word.is_empty()
            || word_cps.len() >= MAX_WORD_LENGTH
        {
            return String::new();
        }
        if !word_cps.iter().any(|&c| is_letter(c)) {
            return String::new();
        }
        let lower_word = lower_case_word(&word);
        if self.main.offensive(&word) || self.main.offensive(&lower_word) {
            return String::new();
        }
        let mut learned = word.clone();
        let end = self
            .context
            .as_bytes()
            .iter()
            .rposition(|&b| b != b' ' && b != b'\t');
        let sentence_start = match end {
            None => true,
            Some(idx) => {
                let b = self.context.as_bytes()[idx];
                b == b'\n'
                    || b == b'!'
                    || b == b'?'
                    || (b == b'.' && !is_non_sentence_period(&self.context, idx))
            }
        };
        let all_upper = in_capitals(&word_cps);
        let camel = is_camel_case(&word_cps);
        let internal_mixed = has_internal_upper_latin(&word_cps) && !all_upper;
        let keep_mixed = camel || (internal_mixed && (picked || !self.main.has(&lower_word)));
        let known =
            self.main.has(&word) || self.history.has(&word) || self.personal.has(&word);
        if sentence_start
            && !keep_mixed
            && (self.main.has(&lower_word) || (!known && !all_upper))
        {
            learned = lower_word.clone();
        }
        let ctx = ngram_context(&ascii_apostrophes_str(&self.context));
        self.history.learn(
            &ctx,
            &learned,
            known || picked,
            now_unix_sec(),
            keep_mixed && !self.main.has(&lower_word),
        );
        learned
    }

    fn revert(&mut self, last: Correction) -> bool {
        if !self.paths.user_dir.is_empty() && !last.learned.is_empty() {
            self.history.remove_word(&last.learned);
        }
        let typed = utf8_encode(&last.typed);
        self.edit.delete_before =
            (last.committed.chars().count() + last.separator.chars().count()) as i32;
        let drop_bytes = (last.committed.len() + last.separator.len()).min(self.context.len());
        let mut new_len = self.context.len() - drop_bytes;
        while new_len > 0 && !self.context.is_char_boundary(new_len) {
            new_len -= 1;
        }
        self.context.truncate(new_len);
        if last.separator == " " {
            self.typed = last.typed;
            self.xs = last.xs;
            self.ys = last.ys;
            self.resumed = true;
            self.phantom_space = true;
            self.typed_changed();
        } else {
            self.commit.push_str(&typed);
            self.commit.push_str(&last.separator);
            self.context.push_str(&typed);
            self.context.push_str(&last.separator);
            self.changed();
        }
        true
    }

    fn reopen(&mut self, deleted: i32) -> bool {
        if self.field != Field::Text || !self.main.valid() || self.t9_active() {
            return false;
        }
        let is_part = |c: u32| is_letter(c) || ascii_apostrophe(c) == b'\'' as u32;
        let mut reopen_start = self
            .context
            .len()
            .saturating_sub(4 * MAX_WORD_LENGTH);
        while reopen_start < self.context.len() && !self.context.is_char_boundary(reopen_start) {
            reopen_start += 1;
        }
        let before = utf8_decode(&self.context[reopen_start..]);
        let mut start = before.len();
        while start > 0 && is_part(before[start - 1]) {
            start -= 1;
        }
        let mut word: Vec<u32> = before[start..].to_vec();

        let mut after_end_byte = self.after.len().min(4 * MAX_WORD_LENGTH);
        while after_end_byte > 0 && !self.after.is_char_boundary(after_end_byte) {
            after_end_byte -= 1;
        }
        let after_cps = utf8_decode(&self.after[..after_end_byte]);
        let mut end = 0usize;
        while end < after_cps.len() && is_part(after_cps[end]) {
            end += 1;
        }
        while end > 0 && !is_letter(after_cps[end - 1]) {
            end -= 1;
        }
        word.extend_from_slice(&after_cps[..end]);

        let leading = word
            .iter()
            .position(|&c| is_letter(c))
            .unwrap_or(word.len());
        let tail = end;
        let head = word.len() - tail;
        if leading == word.len() || leading > head || word.len() >= MAX_WORD_LENGTH {
            return false;
        }
        word.drain(..leading);

        let head_bytes = utf8_encode(&word[..word.len() - tail]).len();
        let tail_bytes = utf8_encode(&after_cps[..end]).len();
        let new_ctx_len = self.context.len().saturating_sub(head_bytes);
        self.context.truncate(new_ctx_len);
        self.after.drain(..tail_bytes.min(self.after.len()));

        self.edit.recompose = true;
        self.edit.compose_before = (head - leading) as i32 + deleted;
        self.edit.compose_after = tail as i32;
        self.typed = word;
        self.xs.clear();
        self.ys.clear();
        for &c in &self.typed {
            let (x, y) = self.prox.key_center(lower_case(ascii_apostrophe(c)));
            self.xs.push(x);
            self.ys.push(y);
        }
        self.tail = tail;
        self.resumed = true;
        self.load_model();
        self.typed_changed();
        true
    }

    fn reopen_before_deleted(&mut self) -> bool {
        if self.selection
            || self.context.len() < 2
            || self
                .after
                .chars()
                .next()
                .is_some_and(|ch| is_letter(ch as u32))
        {
            return false;
        }
        let last = *self.context.as_bytes().last().unwrap();
        if last >= 0x80 || is_letter(last as u32) || last == b'\'' {
            return false;
        }
        self.context.pop();
        if self.reopen(1) {
            return true;
        }
        self.context.push(last as char);
        false
    }

    fn leave_tail(&mut self) {
        if self.tail == 0 {
            return;
        }
        let keep = self.typed.len().saturating_sub(self.tail);
        let tail_text = utf8_encode(&self.typed[keep..]);
        self.after.insert_str(0, &tail_text);
        self.typed.truncate(keep);
        self.xs.truncate(keep);
        self.ys.truncate(keep);
        self.tail = 0;
        self.edit.recompose = true;
        self.edit.compose_before = self.typed.len() as i32;
        self.edit.compose_after = 0;
        if self.typed.is_empty() {
            self.reset_word();
        } else {
            self.typed_changed();
        }
    }

    fn reset_word(&mut self) {
        self.typed.clear();
        self.xs.clear();
        self.ys.clear();
        self.strip.clear();
        self.t9_steps.clear();
        self.t9_exact.clear();
        self.t9_completions.clear();
        self.t9_preedit.clear();
        self.t9_literal.clear();
        self.t9_best_prefix.clear();
        self.t9_all_literal = false;
        self.correction = false;
        self.decode_pending = false;
        self.resumed = false;
        self.phantom_space = false;
        self.tail = 0;
        self.last_correction = None;
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        st.rank_pending = false;
        st.rank_wanted = None;
    }

    fn drop_last_char(&mut self) {
        RecentContext::pop_last_utf8_char(&mut self.context);
    }

    fn changed(&mut self) {
        let wants_next = self.field == Field::Text
            && self.typed.is_empty()
            && self.t9_steps.is_empty()
            && (self.context.is_empty() || self.context.ends_with(' '));
        let next_ctx = if wants_next {
            Some(if self.context.is_empty() {
                String::new()
            } else {
                self.effective_lm_context()
            })
        } else {
            None
        };
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        st.gen = st.gen.wrapping_add(1);
        st.next.clear();
        if let Some(ctx) = next_ctx {
            let gen = st.gen;
            st.next_wanted = Some((ctx, gen));
            st.next_asked = gen;
            if self.shared.model_ready.load(AtomicOrdering::Acquire) {
                self.shared.wake.notify_all();
            }
        }
    }

    fn load_model(&self) {
        if self.paths.model.is_empty() || self.worker.is_none() {
            return;
        }
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        if st.load_asked {
            return;
        }
        st.load_asked = true;
        self.shared.wake.notify_all();
    }
}

impl Drop for EnglishEngine {
    fn drop(&mut self) {
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.stop = true;
        }
        self.shared.wake.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        self.save();
    }
}

impl Engine for EnglishEngine {
    fn key(&mut self, k: &Key) -> bool {
        if k.release || self.field == Field::Password {
            return false;
        }
        let c = key_char(k.sym);
        let correction = self.last_correction.take();
        let phantom = std::mem::take(&mut self.phantom_space);

        if (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) != 0 {
            self.commit_typed();
            return false;
        }
        if self.field != Field::Text {
            if k.sym == keysym::BACK_SPACE {
                self.drop_last_char();
            } else if c != 0 {
                self.context.push_str(&utf8_encode_cp(c));
            }
            self.changed();
            return false;
        }

        let after_pick = std::mem::take(&mut self.after_pick);
        self.leave_tail();
        let t9 = self.t9_active();

        if k.sym == keysym::BACK_SPACE {
            if let Some(corr) = correction {
                return self.revert(corr);
            }
            if self.t9_composing() {
                self.t9_steps.pop();
                if self.t9_steps.is_empty() {
                    self.reset_word();
                    self.changed();
                } else {
                    self.t9_decode_now();
                }
                return true;
            }
            if self.typed.is_empty() {
                if self.reopen_before_deleted() {
                    return true;
                }
                self.drop_last_char();
                self.changed();
                return false;
            }
            self.typed.pop();
            self.xs.pop();
            self.ys.pop();
            self.typed_changed();
            return true;
        }

        if t9
            && ((b'2' as u32..=b'9' as u32).contains(&c)
                || is_letter(c)
                || (ascii_apostrophe(c) == b'\'' as u32 && self.t9_composing()))
        {
            if phantom && ascii_apostrophe(c) != b'\'' as u32 {
                if self.t9_composing() {
                    self.commit_t9_decision();
                } else if !self.typed.is_empty() {
                    let word = utf8_encode(&self.typed);
                    let _ = self.commit_word(&word, false);
                }
                self.commit.push(' ');
                self.context.push(' ');
            }
            if !self.typed.is_empty() {
                self.commit_typed();
            }
            if self.t9_steps.is_empty() {
                self.load_model();
            }
            if (b'2' as u32..=b'9' as u32).contains(&c) {
                self.t9_steps.push(T9Step {
                    digit: c as u8,
                    literal: 0,
                    upper: (k.mods & (modifier::SHIFT | modifier::LOCK)) != 0,
                });
            } else if is_letter(c) {
                self.t9_steps.push(T9Step {
                    digit: t9_digit(c),
                    literal: lower_case(c),
                    upper: c != lower_case(c),
                });
            } else {
                self.t9_steps.push(T9Step {
                    digit: 0,
                    literal: b'\'' as u32,
                    upper: false,
                });
            }
            self.t9_decode_now();
            return true;
        }

        if is_letter(c) || (ascii_apostrophe(c) == b'\'' as u32 && !self.typed.is_empty()) {
            if self.t9_composing() {
                self.commit_t9_decision();
            }
            if phantom && ascii_apostrophe(c) != b'\'' as u32 {
                if !self.typed.is_empty() {
                    let word = utf8_encode(&self.typed);
                    let _ = self.commit_word(&word, false);
                }
                self.commit.push(' ');
                self.context.push(' ');
            }
            if self.typed.is_empty() {
                self.load_model();
            }
            self.typed.push(c);
            let (x, y) = if k.x >= 0 {
                (k.x, k.y)
            } else {
                self.prox.key_center(lower_case(ascii_apostrophe(c)))
            };
            self.xs.push(x);
            self.ys.push(y);
            self.typed_changed();
            return true;
        }

        if k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER || k.sym == keysym::TAB {
            if self.t9_composing() {
                self.commit_t9_decision();
            } else if !self.typed.is_empty() {
                let dec = self.decision();
                let _ = self.commit_word(&dec, false);
            }
            self.context
                .push(if k.sym == keysym::TAB { '\t' } else { '\n' });
            self.changed();
            return false;
        }

        if c != 0 && is_separator(c) {
            let now = Instant::now();
            let last_space = std::mem::replace(
                &mut self.last_space,
                if c == b' ' as u32 { Some(now) } else { None },
            );
            // Two spaces after a word (or a space after a picked one): ". ", double-space period.
            let rapid_double_space = last_space
                .is_some_and(|prev| now.saturating_duration_since(prev) < DOUBLE_SPACE);
            if c == b' ' as u32
                && self.double_space_period
                && !self.composing_now()
                && (after_pick || rapid_double_space)
                && self.space_ends_sentence()
            {
                self.context.pop();
                self.edit.delete_before = 1;
                self.commit.push_str(". ");
                self.context.push_str(". ");
                self.last_space = None;
                self.changed();
                return true;
            }
            let quote_space = phantom
                && c == b'"' as u32
                && !inside_quote_or_after_digit(&format!(
                    "{}{}",
                    self.context,
                    self.current_preedit_text()
                ));
            let sep_str = utf8_encode_cp(c);
            if after_pick && joins_word(c) && self.context.ends_with(' ') {
                self.context.pop();
                self.edit.delete_before = 1;
            } else if self.t9_composing() {
                self.commit_t9_decision();
            } else if !self.typed.is_empty() {
                let typed_copy = self.typed.clone();
                let xs_copy = self.xs.clone();
                let ys_copy = self.ys.clone();
                let committed = self.decision();
                let learned = self.commit_word(&committed, false);
                if committed != utf8_encode(&typed_copy) {
                    self.last_correction = Some(Correction {
                        typed: typed_copy,
                        xs: xs_copy,
                        ys: ys_copy,
                        committed,
                        learned,
                        separator: sep_str.clone(),
                    });
                }
            }
            if quote_space {
                self.commit.push(' ');
                self.context.push(' ');
            }
            self.commit.push_str(&sep_str);
            self.context.push_str(&sep_str);
            if self.edit.delete_before != 0 {
                self.commit.push(' ');
                self.context.push(' ');
            }
            self.phantom_space =
                phantom && (keeps_phantom_space(c) || (c == b'"' as u32 && !quote_space));
            self.changed();
            return true;
        }

        // Digits, symbols, and cursor keys: keep word as typed; restore phantom space before digit/symbol.
        if self.t9_composing() {
            self.commit_t9_decision();
        } else {
            self.commit_typed();
        }
        if phantom && c != 0 && space_before_after_revert(c) {
            self.commit.push(' ');
            self.context.push(' ');
        }
        if c != 0 {
            self.context.push_str(&utf8_encode_cp(c));
        }
        self.changed();
        false
    }

    fn settle(&mut self) -> bool {
        if !self.decode_pending {
            return false;
        }
        if self.t9_composing() {
            self.decode_pending = false;
            self.t9_dispatch_lm();
            return true;
        }
        self.decode_typed();
        true
    }

    fn move_cursor(&mut self, chars: i32) {
        if self.t9_composing() {
            if chars >= 0 && (chars as usize) < self.t9_preedit.chars().count() {
                self.reset_word();
                self.changed();
            }
            return;
        }
        if !self.typed.is_empty() {
            let clamped = (chars.max(0) as usize).min(self.typed.len());
            self.tail = self.typed.len() - clamped;
        }
    }

    fn take_commit(&mut self) -> String {
        std::mem::take(&mut self.commit)
    }

    fn take_edit(&mut self) -> Edit {
        std::mem::take(&mut self.edit)
    }

    fn preedit(&mut self) -> Preedit {
        if self.t9_composing() {
            self.take_ranking();
            if self.t9_preedit.is_empty() {
                return Preedit::default();
            }
            let len = self.t9_preedit.len() as i32;
            return Preedit {
                segments: vec![Segment::new(self.t9_preedit.clone(), true, false)],
                cursor: len,
            };
        }
        if self.typed.is_empty() {
            return Preedit::default();
        }
        let text = utf8_encode(&self.typed);
        let head_len = utf8_encode(&self.typed[..self.typed.len() - self.tail]).len() as i32;
        Preedit {
            segments: vec![Segment::new(text, true, false)],
            cursor: head_len,
        }
    }

    fn composing(&mut self) -> bool {
        self.composing_now()
    }

    fn flush(&mut self) {
        if self.t9_composing() {
            self.commit_t9_decision();
        } else {
            self.commit_typed();
        }
    }

    fn clear(&mut self) {
        self.reset_word();
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        if max <= 0 {
            return Vec::new();
        }
        let l = self.list();
        l.into_iter()
            .take(max as usize)
            .map(Candidate::new)
            .collect()
    }

    fn candidate_at(&mut self, index: i32) -> Option<Candidate> {
        if index < 0 {
            return None;
        }
        let l = self.list();
        l.get(index as usize).cloned().map(Candidate::new)
    }

    fn highlighted(&mut self) -> i32 {
        if self.shown_correction { 0 } else { -1 }
    }

    fn select_at(&mut self, index: i32) {
        if self.field == Field::Password || index < 0 {
            return;
        }
        let Some(w) = self.shown.get(index as usize).cloned() else {
            return;
        };
        if self.shown_composing && !self.composing_now() {
            return;
        }
        let cur_gen = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner()).gen;
        if self.t9_composing() && self.shown_gen != cur_gen {
            return;
        }
        if self.domains {
            if !self.composing_now() {
                let suffix = self.after_at().to_owned();
                self.edit.delete_before = suffix.chars().count() as i32;
                let new_len = self.context.len().saturating_sub(suffix.len());
                self.context.truncate(new_len);
            }
            self.reset_word();
            self.commit.push_str(&w);
            self.context.push_str(&w);
            self.changed();
            return;
        }
        let _ = self.commit_word(&w, true);
        if self.after.starts_with(' ') {
            self.after.remove(0);
            self.edit.cursor = 1;
        } else {
            self.commit.push(' ');
        }
        self.context.push(' ');
        self.after_pick = true;
        self.changed();
    }

    fn latin(&mut self) -> bool {
        false
    }
    fn set_latin(&mut self, _on: bool) {}
    fn shift_tap_switches(&mut self, _sym: u32) -> bool {
        false
    }
    fn alternate(&mut self) -> bool {
        false
    }
    fn set_alternate(&mut self, _on: bool) {}

    fn set_field(&mut self, field: Field) {
        self.field = field;
        self.reset_word();
        if field == Field::Password {
            self.context.clear();
            self.after.clear();
            self.selection = false;
        }
        self.changed();
    }

    fn set_keys(&mut self, keys: Keys, _landscape: bool) {
        self.keys_mode = keys;
    }

    fn apply_settings(&mut self, s: &Settings, learning: bool) {
        self.learning = learning;
        self.autocorrect = s.autocorrect;
        self.double_space_period = s.double_space_period;
        if s.english_words != self.personal_words {
            self.personal_words = s.english_words.clone();
            self.personal.rebuild(&self.personal_words);
        }
    }

    fn set_layout(&mut self, layout: &Layout) {
        self.layout = layout.clone();
        self.prox.set_layout(layout);
    }

    fn set_recent_context(&mut self, recent: Option<Arc<RecentContext>>, scope: &str) {
        let same_ptr = match (&self.recent, &recent) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        if same_ptr && self.recent_scope == scope {
            return;
        }
        let switched_app = !self.recent_scope.is_empty() && !scope.is_empty() && self.recent_scope != scope;
        self.recent = recent;
        self.recent_scope = scope.to_owned();

        self.strip.clear();
        self.shown.clear();
        self.shown_correction = false;
        self.shown_composing = false;
        self.correction = false;
        self.model_strip = false;
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.rank_pending = false;
            st.rank_wanted = None;
            st.ranked_gen = u64::MAX;
            st.next.clear();
            st.next_wanted = None;
            st.next_gen = u64::MAX;
        }
        if self.t9_composing() {
            self.t9_decode_now();
            self.t9_dispatch_lm();
        } else if !self.typed.is_empty() {
            self.changed();
            self.decode_typed();
        } else {
            if switched_app {
                self.context.clear();
                self.after.clear();
                self.selection = false;
                self.last_correction = None;
                self.phantom_space = false;
                self.after_pick = false;
            }
            self.changed();
        }
    }

    fn set_context(&mut self, before: &str, after: &str, selection: bool) {
        self.reset_word();
        if self.field == Field::Password {
            self.context.clear();
            self.after.clear();
            self.selection = false;
        } else {
            self.context = RecentContext::utf8_tail(before, CONTEXT_CHARS);
            self.after = after.to_owned();
            self.selection = selection;
        }
        self.changed();
        if !self.selection && self.reopen(0) {
            self.decode_typed();
        }
    }

    fn save(&mut self) {
        if !self.paths.user_dir.is_empty() {
            let _ = self.history.save();
        }
    }

    fn trim(&mut self) {
        if let Ok(mut guard) = self.shared.model_mutex.try_lock() {
            if let Some(ref mut lm) = *guard {
                lm.trim();
            }
        }
    }

    fn forget(&mut self) {
        if !self.paths.user_dir.is_empty() {
            self.history.forget();
        }
        self.context.clear();
        self.after.clear();
        self.selection = false;
        self.reset_word();
        self.changed();
    }

    fn forget_error(&self) -> String {
        self.history.forget_error().to_owned()
    }
}

#[allow(clippy::too_many_arguments)]
fn suggest_all_lexicons<F: Fn(&mut Vec<DecoderWord>, &DecoderWord)>(
    main: &EnDict,
    personal: &EnPersonalStore,
    history: &EnHistoryStore,
    prox: &ProximityMap,
    input: &[u32],
    xs: &[i32],
    ys: &[i32],
    hist_freq_cb: FreqCallback<'_>,
    dict_ctx_boost: Option<ContextBoostCallback<'_>>,
    p_hits: &mut Vec<DecoderWord>,
    h_hits: &mut Vec<DecoderWord>,
    record_hit: &F,
) -> Vec<DecoderWord> {
    let mut out = Vec::new();
    for w in suggest_en_dict(main, prox, input, xs, ys, MAX_RESULTS, dict_ctx_boost) {
        add_result(&mut out, w, MAX_RESULTS);
    }
    let mut personal_mixed_by_lower: HashMap<String, String> = HashMap::new();
    if !personal.empty() {
        for w in suggest_memory_trie(personal.trie(), prox, input, xs, ys, None, MAX_RESULTS) {
            record_hit(p_hits, &w);
            if is_camel_case(&utf8_decode(&w.word)) {
                personal_mixed_by_lower
                    .entry(lower_case_word(&w.word))
                    .or_insert_with(|| w.word.clone());
            }
            add_result(&mut out, w, MAX_RESULTS);
        }
    }
    if !history.trie().empty() {
        for mut w in suggest_memory_trie(
            history.trie(),
            prox,
            input,
            xs,
            ys,
            Some(hist_freq_cb),
            MAX_RESULTS,
        ) {
            if !main.has(&w.word) && !is_camel_case(&utf8_decode(&w.word)) {
                if let Some(mixed) = personal_mixed_by_lower.get(&lower_case_word(&w.word)) {
                    w.word = mixed.clone();
                }
            }
            record_hit(h_hits, &w);
            add_result(&mut out, w, MAX_RESULTS);
        }
    }
    out
}

/// Factory function creating a boxed `sebtype_core::Engine` for English.
pub fn make_english(paths: EnglishPaths, ready: Option<ReadyCallback>) -> Box<dyn Engine> {
    Box::new(EnglishEngine::new(paths, ready))
}
