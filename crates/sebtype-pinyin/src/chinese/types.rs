//! Shared types, ranking constants, and pure helpers for the Chinese LM wrapper.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::mem;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use sebtype_core::{keysym, Candidate, Preedit, LIST_WAIT};

// Tuned ranking constants for Chinese LM scoring, fuzzy/typo gating, and clone hygiene.
pub(super) const SCORED: i32 = 4;
pub(super) const SCORED_PC: i32 = 6;
pub(super) const BEAM: i32 = 3;
pub(super) const SCORED_CTX_SHORT: i32 = 6;
pub(super) const SCORED_CTX_TWO: i32 = 8;
pub(super) const SCORED_PC_CTX_SHORT: i32 = 8;
pub(super) const RANK_WEIGHT: f32 = 0.75;
pub(super) const OWN_RANK: f32 = 4.0;
pub(super) const ALONE_RANK_WEIGHT: f32 = 2.75;
pub(super) const ALONE_OWN_PENALTY: f32 = 6.0;

pub(super) const SYNTHETIC_SENTENCE_PENALTY: f32 = 2.2;
pub(super) const LM_FUZZY_PENALTY: f32 = 2.5;
pub(super) const LM_FUZZY_CLAUSE_PENALTY: f32 = 0.75;
pub(super) const LM_DOUBLE_FUZZY_CLAUSE_EXTRA: f32 = 4.0;
pub(super) const DISABLED_FUZZY_CLAUSE_PENALTY: f32 = 5.5;
pub(super) const DISABLED_DOUBLE_FUZZY_CLAUSE_EXTRA: f32 = 0.5;
pub(super) const DISABLED_FUZZY_RESCUE_COND_GAP: f32 = 13.0;
pub(super) const DISABLED_FUZZY_LONG_RESCUE_COND_GAP: f32 = 6.5;
pub(super) const DISABLED_FUZZY_RESCUE_PLAIN_GAP: f32 = 7.0;
pub(super) const DISABLED_FUZZY_LONG_RESCUE_PLAIN_GAP: f32 = 6.0;
pub(super) const LM_EDIT_PENALTY: f32 = 0.75;
pub(super) const EDIT_COND_GAP: f32 = 1.5;
pub(super) const EDIT_COND_FLOOR: f32 = -2.5;
pub(super) const EDIT_COND_PER_CHAR: f32 = -0.65;
pub(super) const EDIT_WEAK_PLAIN_GAIN: f32 = 3.5;
pub(super) const TWO_EDIT_COND_GAP: f32 = 0.5;
pub(super) const EDIT_EXACT_PLAIN_PER_CHAR: f32 = -6.6;
pub(super) const REAL_WORD_GEN_PLAIN_MARGIN: f32 = 3.5;
pub(super) const REAL_WORD_GEN_PLAIN_PER_CHAR: f32 = -5.6;

pub(super) const PLAIN_TOP: usize = 5;
pub(super) const EXTRA_TAIL_MAX_RANK: usize = 3;
pub(super) const PLAIN_WEIGHT: f32 = 0.78;
pub(super) const OWN_PLAIN_WEIGHT: f32 = 0.83;
pub(super) const NEXT_WORDS_COUNT: usize = 6;
pub(super) const RARE_READING_PENALTY_THRESHOLD: f32 = 3.6;
pub(super) const RARE_READING_PENALTY_WEIGHT: f32 = 0.8;
pub(super) const ARCHAIC_SINGLE_READING_THRESHOLD: f32 = 5.5;
pub(super) const ARCHAIC_SINGLE_READING_WEIGHT: f32 = 2.8;
pub(super) const TYPOS: i32 = 2;
pub(super) const MAX_FIXES: usize = 4;
pub(super) const CONTEXT_BYTES: usize = 1200;
pub(super) const SESSION_BOOST: f32 = 2.0;
pub(super) const LEARNED_FIX_BOOST: f32 = 8.0;
/// Calibrated soft boost for a learned full-span word when competing against another exact
/// full-span parse of a different syllable count under Han context (e.g. `余额` vs `月` on `yue`).
/// Keeps learned recall under neutral context while allowing clear context + LM preference to win.
pub(super) const LEARNED_ALT_SPLIT_BOOST: f32 = 2.0;
pub(super) const LEARNED_NINE_KEY_BOOST: f32 = 1.5;
/// Damped length-normalization exponent for 9-key plain-only cross-length exact-split scoring
/// (no `cond` term) so multi-char exact words win on strong context without flipping neutral Han
/// contexts (`他说`, `我看`) away from 1-char exact parses.
pub(super) const NINE_KEY_PLAIN_SCALE_EXP: f32 = 0.65;
pub(super) const TEACH_CANDIDATES: i32 = 60;
pub(super) const FIX_FLOOR: f32 = 4.0;

pub(super) const OBSCURE_EXACT_PLAIN_PER_CHAR: f32 = -6.8;
pub(super) const OBSCURE_EXACT_COND: f32 = -4.0;
pub(super) const BLOWOUT_SAME_LEN_PLAIN_GAIN: f32 = 2.2;
pub(super) const BLOWOUT_SAME_LEN_COND_GAIN: f32 = 1.0;
pub(super) const BLOWOUT_SAME_LEN_COND_FLOOR: f32 = -1.8;
pub(super) const BLOWOUT_DIFF_LEN_PLAIN_GAIN: f32 = 8.0;
pub(super) const BLOWOUT_DIFF_LEN_STRONG_PLAIN_GAIN: f32 = 6.0;
pub(super) const BLOWOUT_DIFF_LEN_STRONG_COND_GAIN: f32 = 3.0;
pub(super) const BLOWOUT_DIFF_LEN_PARTIAL_PLAIN_GAIN: f32 = 5.0;
pub(super) const BLOWOUT_DIFF_LEN_PARTIAL_COND_GAIN: f32 = 1.5;
pub(super) const BLOWOUT_DIFF_LEN_COND_SLACK: f32 = -2.0;
pub(super) const BLOWOUT_FIX_PLAIN_PER_CHAR: f32 = -5.1;
pub(super) const EDIT_BLOWOUT_PLAIN_GAIN: f32 = 6.0;
pub(super) const EDIT_BLOWOUT_TWO_EDIT_PLAIN_GAIN: f32 = 8.0;
pub(super) const EDIT_BLOWOUT_PLAIN_PER_CHAR: f32 = -5.5;

#[inline]
pub(super) fn max_typos_for_len(raw_len: usize) -> i32 {
    if raw_len >= 11 {
        3
    } else {
        TYPOS
    }
}

pub(super) const SENTENCE_CLONE_COND_MARGIN: f32 = 2.0;
pub(super) const SENTENCE_CLONE_PLAIN_MARGIN: f32 = 1.2;
pub(super) const SENTENCE_CLONE_LM_MARGIN: f32 = 2.5;
pub(super) const SENTENCE_CLONE_PLAIN_PER_CHAR: f32 = -5.5;
pub(super) const SENTENCE_CLONE_SECONDARY_COND_MARGIN: f32 = 4.0;
pub(super) const SENTENCE_CLONE_SECONDARY_PLAIN_PER_CHAR: f32 = -6.0;
pub(super) const WORD_TOP_CLONE_SCORE_MARGIN: f32 = 1.5;

#[derive(Clone, Debug, Default)]
pub struct DumpRimeCandidate {
    pub index: i32,
    pub text: String,
    pub simplified: String,
    pub whole: bool,
    pub learned: bool,
    pub sentence: bool,
    pub scored: bool,
    pub cond: f32,
    pub plain: f32,
}

#[derive(Clone, Debug, Default)]
pub struct DumpGenCandidate {
    pub index: i32,
    pub text: String,
    pub simplified: String,
    pub cond: f32,
    pub plain: f32,
    pub edits: i32,
    pub leaves_out: bool,
    pub misread: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DumpFixCandidate {
    pub text: String,
    pub simplified: String,
    pub edits: i32,
    pub leaves_out: bool,
    pub scored: bool,
    pub cond: f32,
    pub plain: f32,
}

/// Snapshot of one Chinese LM ranking + base-engine candidate list (for offline evaluation/dumping).
#[derive(Clone, Debug, Default)]
pub struct ChineseRankDump {
    pub ranked: bool,
    pub alone: bool,
    pub word: bool,
    pub syllables: i32,
    pub letters: i32,
    pub page_size: i32,
    pub score_count: i32,
    pub beam: i32,
    pub max_gen_syllables: i32,
    pub traditional: bool,
    pub rime: Vec<DumpRimeCandidate>,
    pub generated: Vec<DumpGenCandidate>,
    pub fix: Option<DumpFixCandidate>,
}

/// Callback invoked with ranking diagnostics when dump mode is active.
pub type DumpCallback = Arc<dyn Fn(&ChineseRankDump) + Send + Sync>;

/// Configuration for wrapping a base Chinese engine with [`super::Chinese`].
pub struct ChineseModelPaths {
    pub model: String,
    pub shared_model: Option<Arc<sebtype_lm::Model>>,
    pub threads: usize,
    pub rank_delay: Duration,
    pub synchronous: bool,
    pub beam: i32,
    pub readings: String,
    pub next_words: bool,
    pub field_text: bool,
    pub polling: bool,
    pub score_count: i32,
    pub max_gen_syllables: i32,
    pub dump_active: Option<Box<dyn Fn() -> bool + Send>>,
    pub on_dump: Option<DumpCallback>,
    pub dump_score_count: i32,
    pub model_offset: i64,
    pub model_length: i64,
}

impl Default for ChineseModelPaths {
    fn default() -> Self {
        Self {
            model: String::new(),
            shared_model: None,
            threads: 1,
            rank_delay: Duration::ZERO,
            synchronous: false,
            beam: 0,
            readings: String::new(),
            next_words: true,
            field_text: true,
            polling: true,
            score_count: 0,
            max_gen_syllables: 0,
            dump_active: None,
            on_dump: None,
            dump_score_count: 0,
            model_offset: 0,
            model_length: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct MatchResult {
    pub edits: i32,
    pub swaps: i32,
    pub cut_short: i32,
    pub enabled_fuzzy: i32,
    pub double_fuzzy: i32,
    pub disabled_fuzzy: i32,
    pub disabled_double_fuzzy: i32,
    pub rare_reading_penalty: f32,
}

impl MatchResult {
    #[inline]
    pub(super) fn is_exact(&self) -> bool {
        self.edits == 0
            && self.cut_short == 0
            && self.enabled_fuzzy == 0
            && self.disabled_fuzzy == 0
    }

    #[inline]
    pub(super) fn is_exact_or_enabled_fuzzy(&self) -> bool {
        self.edits == 0 && self.cut_short == 0 && self.disabled_fuzzy == 0
    }
}

#[derive(Clone, Debug)]
pub(super) struct Variant {
    pub text: String,
    pub enabled_fuzzy: i32,
    pub double_fuzzy: i32,
    pub disabled_fuzzy: i32,
    pub disabled_double_fuzzy: i32,
    pub rare_reading_q4: u64,
}

#[derive(Clone)]
pub(super) struct Item {
    pub candidate: Candidate,
    /// Base engine candidate index, or `None` if synthesized/generated by the LM.
    pub rime: Option<i32>,
    pub simplified: String,
    pub misread: bool,
    pub after_page1: bool,
    pub deferred: bool,
    pub page_end: bool,
    /// `true` when this candidate is a verified exact/enabled-fuzzy full-span parse matching one
    /// of the input's valid canonical syllable counts (used to allow cross-split context wins over
    /// learned pinning without letting typo fixes or partial prefixes override learned words).
    pub exact_split: bool,
    pub code: String,
}

#[derive(Default)]
pub(super) struct Job {
    pub rev: u64,
    pub context: String,
    pub input: String,
    pub rime: Vec<String>,
    pub rime_index: Vec<i32>,
    pub rime_sentence: Vec<bool>,
    pub rime_learned: Vec<bool>,
    pub rime_alt_split: Vec<bool>,
    pub rime_exact_word: Vec<bool>,
    pub traditional: bool,
    pub rime_extra: Vec<bool>,
    pub fixes: Vec<(String, bool, bool, bool)>,
    pub page_size: i32,
    pub fuzzy_mask: u16,
    pub syllables: Vec<String>,
    pub exact_counts_mask: u64,
    pub has_alt_exact_splits: bool,
    pub word: bool,
    pub has_whole_word: bool,
    pub nine_key: bool,
    pub dump: bool,
    pub score_count: i32,
    pub dump_rime: Vec<DumpRimeCandidate>,
    pub session_weights: HashMap<String, f32>,
    pub session_inject: Vec<(String, f32)>,
}

pub(super) struct SharedState {
    pub stop: bool,
    pub loading: bool,
    pub model: bool,
    pub trim_wanted: bool,
    pub wanted: Option<Job>,
    pub result: Vec<Item>,
    pub result_rev: u64,
    pub asked_rev: u64,
    pub wait_from: Option<Instant>,
}

impl SharedState {
    pub(super) fn coming(&self, rev: u64) -> bool {
        self.asked_rev == rev && self.result_rev != rev && (self.model || self.loading)
    }

    pub(super) fn holding(&self, rev: u64) -> bool {
        self.coming(rev)
            && self
                .wait_from
                .is_some_and(|wf| Instant::now().saturating_duration_since(wf) < LIST_WAIT)
    }
}

pub(super) struct Shared {
    pub mutex: Mutex<SharedState>,
    pub wake: Condvar,
    pub done: Condvar,
    pub results: AtomicU64,
    pub rev_now: AtomicU64,
    pub working: AtomicU64,
}

pub(super) struct WorkerConfig {
    pub model: String,
    pub shared_model: Option<Arc<sebtype_lm::Model>>,
    pub threads: usize,
    pub rank_delay: Duration,
    pub beam: i32,
    pub readings: String,
    pub next_words: bool,
    pub polling: bool,
    pub max_gen_syllables: i32,
    pub on_dump: Option<DumpCallback>,
    pub dump_score_count: i32,
    pub model_offset: i64,
    pub model_length: i64,
}

#[inline]
pub(super) fn han(c: char) -> bool {
    let cp = c as u32;
    (0x3400..=0x4dbf).contains(&cp)
        || (0x4e00..=0x9fff).contains(&cp)
        || (0x20000..=0x3134f).contains(&cp)
}

#[inline]
pub(super) fn desc_f32(a: f32, b: f32) -> Ordering {
    if a > b {
        Ordering::Less
    } else if b > a {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

pub(super) fn syllables(preedit: &str) -> usize {
    let mut n = 0usize;
    let mut in_syl = false;
    for b in preedit.bytes() {
        let letter = b.is_ascii_lowercase() || b >= 0x80;
        if letter && !in_syl {
            n += 1;
        }
        in_syl = letter;
    }
    n
}

pub(super) fn syllable_list(preedit: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let b = preedit.as_bytes();
    let mut i = 0usize;
    while i <= b.len() {
        if i + 1 < b.len() && b[i] == 0xc3 && b[i + 1] == 0xbc {
            cur.push('v');
            i += 2;
        } else if i < b.len() && b[i].is_ascii_lowercase() {
            cur.push(b[i] as char);
            i += 1;
        } else {
            if !cur.is_empty() {
                out.push(mem::take(&mut cur));
            }
            i += 1;
        }
    }
    out
}

pub(super) fn whole_input(text: &str, syllable_count: usize) -> bool {
    let mut n = 0usize;
    for c in text.chars() {
        if !han(c) {
            return false;
        }
        n += 1;
    }
    n == syllable_count
}

pub(super) fn whole_input_mask(text: &str, count_mask: u64) -> bool {
    let mut n = 0usize;
    for c in text.chars() {
        if !han(c) {
            return false;
        }
        n += 1;
    }
    n > 0 && n < 64 && (count_mask & (1u64 << n)) != 0
}

pub(super) fn is_latin_rime_first(c: &Candidate) -> bool {
    if c.partial || c.sentence || c.text.is_empty() {
        return false;
    }
    c.text.bytes().any(|b| b.is_ascii_alphabetic())
}

pub(super) fn active_preedit_text(p: &Preedit) -> String {
    if let Some(last) = p.segments.last().filter(|s| s.highlight) {
        return last.text.clone();
    }
    p.text()
}

pub(super) fn locked_prefix_text(p: &Preedit) -> String {
    if !p.segments.last().is_some_and(|last| last.highlight) {
        return String::new();
    }
    p.segments[..p.segments.len() - 1]
        .iter()
        .map(|s| s.text.as_str())
        .collect()
}

pub(super) fn digit_of(sym: u32) -> Option<u8> {
    if (b'0' as u32..=b'9' as u32).contains(&sym) {
        Some((sym - b'0' as u32) as u8)
    } else if (keysym::KP_0..=keysym::KP_9).contains(&sym) {
        Some((sym - keysym::KP_0) as u8)
    } else {
        None
    }
}

pub(super) fn commits_first(sym: u32) -> bool {
    if !(0x21..=0x7e).contains(&sym) {
        return false;
    }
    let c = sym as u8;
    !c.is_ascii_alphanumeric() && !matches!(c, b'\'' | b'-' | b'=' | b'[' | b']')
}

#[inline]
pub(super) fn digit_slot(d: u8) -> i32 {
    if d == 0 {
        9
    } else {
        (d - 1) as i32
    }
}

pub(super) fn picks(sym: u32, nine_key: bool, page_size: i32) -> bool {
    sym == keysym::SPACE
        || (!nine_key && digit_of(sym).is_some_and(|d| digit_slot(d) < page_size))
        || commits_first(sym)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digit_zero_maps_to_slot_nine_on_ten_item_pages() {
        assert_eq!(digit_slot(0), 9);
        assert_eq!(digit_slot(1), 0);
        assert!(!picks(b'0' as u32, false, 6));
        assert!(!picks(b'0' as u32, false, 9));
        assert!(picks(b'0' as u32, false, 10));
        assert!(picks(keysym::KP_0, false, 10));
        assert!(!picks(b'0' as u32, true, 10));
    }
}
