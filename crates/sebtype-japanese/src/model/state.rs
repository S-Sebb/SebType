//! Ranking parameters, text helpers, and worker state types for [`crate::model::JapaneseModel`].
//! Apache-2.0, SebType.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Condvar, Mutex};
use std::time::Instant;

use sebtype_core::{Candidate, LIST_WAIT};

use crate::dict::{is_hiragana, is_katakana, utf8_char_count};
use crate::engine::RankedConversion;
use crate::lattice::BunsetsuSegment;

use super::JapaneseModelPaths;

// Default ranking parameters (tuned strictly on dev sets).
pub(super) const DEFAULT_SCORED_PC: i32 = 4;
pub(super) const DEFAULT_SCORED_PC_WIDE: i32 = 6;
pub(super) const DEFAULT_SCORED_TOUCH: i32 = 4;
pub(super) const DEFAULT_BEAM_PC: i32 = 0;
pub(super) const DEFAULT_BEAM_TOUCH: i32 = 2;
pub(super) const DEFAULT_RANK_WEIGHT: f32 = 0.35;
pub(super) const DEFAULT_ALONE_RANK_WEIGHT: f32 = 0.9;
pub(super) const DEFAULT_COST_SCALE: f32 = 1100.0;
pub(super) const DEFAULT_ALONE_COST_SCALE: f32 = 600.0;
pub(super) const DEFAULT_SCORE_COST_WINDOW_PC: i32 = 750;
pub(super) const DEFAULT_SCORE_COST_WINDOW_TOUCH: i32 = 750;
pub(super) const DEFAULT_CTX_SCORE_COST_WINDOW_SHORT_PC: i32 = 2000;
pub(super) const DEFAULT_CTX_SCORE_COST_WINDOW_LONG_PC: i32 = 1200;
pub(super) const DEFAULT_CTX_SCORE_COST_WINDOW_SHORT_TOUCH: i32 = 1600;
pub(super) const DEFAULT_CTX_SCORE_COST_WINDOW_LONG_TOUCH: i32 = 1200;
pub(super) const DEFAULT_OWN_PENALTY: f32 = 1.8;
pub(super) const DEFAULT_ALONE_OWN_PENALTY: f32 = 3.2;
pub(super) const DEFAULT_PLAIN_WEIGHT: f32 = 0.0;
pub(super) const DEFAULT_OWN_PLAIN_WEIGHT: f32 = 0.0;
pub(super) const DEFAULT_PLAIN_COUNT: i32 = 0;
pub(super) const NEXT_WORDS: usize = 5;
pub(super) const CONTEXT_BYTES: usize = 1200;
pub(super) const LM_CONTEXT_CHARS: usize = 320;
pub(super) const LM_CONTEXT_KEEP_CHARS: usize = 192;
pub(super) const LM_CONTEXT_MAX_CHARS: usize = 320;
pub(super) const SESSION_BOOST: f32 = 2.0;
pub(super) const MAX_SCORE_KANA: usize = 60;
pub(super) const RE_LOOKUP_CANDIDATES: i32 = 40;

#[inline]
pub(super) fn is_japanese_char(c: u32) -> bool {
    (0x3400..=0x4dbf).contains(&c)
        || (0x4e00..=0x9fff).contains(&c)
        || (0x3041..=0x3096).contains(&c)
        || (0x30a1..=0x30f6).contains(&c)
        || c == 0x30fc
        || c == 0x3005
}

pub(super) fn has_japanese_text(s: &str) -> bool {
    s.chars().any(|c| is_japanese_char(c as u32))
}

pub(super) fn all_japanese_text(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| is_japanese_char(c as u32))
}

pub(super) fn kana_count(s: &str) -> usize {
    s.chars()
        .filter(|&c| {
            let cp = c as u32;
            is_hiragana(cp) || is_katakana(cp) || cp == 0x30fc
        })
        .count()
}

pub(super) fn tail_utf8_chars(s: &str, max_chars: usize) -> String {
    let bytes = s.as_bytes();
    let mut i = bytes.len();
    let mut count = 0usize;
    while i > 0 && count < max_chars {
        i -= 1;
        if (bytes[i] & 0xc0) != 0x80 {
            count += 1;
        }
    }
    s[i..].to_owned()
}

pub(super) fn has_kanji_text(s: &str) -> bool {
    s.chars().any(|c| {
        let cp = c as u32;
        (0x4e00..=0x9fff).contains(&cp) || (0x3400..=0x4dbf).contains(&cp)
    })
}

pub(super) fn has_ascii_alpha(s: &str) -> bool {
    s.bytes().any(|b| b.is_ascii_alphabetic())
}

pub(super) fn is_modifier_key(sym: u32) -> bool {
    (0xffe1..=0xffee).contains(&sym)
}

pub(super) fn generated_length_plausible(
    cand: &str,
    reading_chars: usize,
    allow_prefix_completion: bool,
) -> bool {
    let c_len = utf8_char_count(cand);
    if c_len == 0 || reading_chars == 0 {
        return false;
    }
    if allow_prefix_completion {
        if reading_chars >= 6 && c_len * 4 < reading_chars {
            return false;
        }
        return c_len <= reading_chars + 10;
    }
    if reading_chars >= 8 && c_len * 3 + 2 < reading_chars {
        return false;
    }
    c_len <= reading_chars + 3
}

#[inline]
pub(super) fn desc_f32(a: f32, b: f32) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => b.total_cmp(&a),
    }
}

#[derive(Clone)]
pub(super) struct Item {
    pub(super) candidate: Candidate,
    pub(super) base_idx: Option<usize>,
    pub(super) reading: String,
    pub(super) learnable: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum JobKind {
    Prime,
    Conversion,
    List,
    NextWords,
}

pub(super) struct Job {
    pub(super) kind: JobKind,
    pub(super) rev: u64,
    pub(super) context: String,
    pub(super) typed: String,
    pub(super) reading: String,
    pub(super) kana_len: usize,
    pub(super) touch: bool,
    pub(super) pending_non_n: bool,
    pub(super) katakana_mode: bool,
    pub(super) dump: bool,
    pub(super) conversions: Vec<RankedConversion>,
    pub(super) base_texts: Vec<String>,
    pub(super) base_indices: Vec<usize>,
    pub(super) base_costs: Vec<i32>,
    pub(super) base_learned: Vec<bool>,
    pub(super) base_my_word: Vec<bool>,
    pub(super) session_weights: HashMap<String, f32>,
    pub(super) session_inject: Vec<(String, f32)>,
}

#[derive(Clone, Default)]
pub(super) struct ConversionOutcome {
    pub(super) win_index: Option<usize>,
    pub(super) segments: Vec<BunsetsuSegment>,
    pub(super) generated_surface: String,
    pub(super) first_seg_boost: Vec<String>,
}

#[derive(Clone)]
pub(super) struct WorkerResult {
    pub(super) kind: JobKind,
    pub(super) items: Vec<Item>,
    pub(super) conversion: Option<ConversionOutcome>,
}

impl Default for WorkerResult {
    fn default() -> Self {
        Self {
            kind: JobKind::List,
            items: Vec::new(),
            conversion: None,
        }
    }
}

pub(super) struct SharedState {
    pub(super) stop: bool,
    pub(super) loading: bool,
    pub(super) model: bool,
    pub(super) trim_wanted: bool,
    pub(super) wanted: Option<Job>,
    pub(super) result: WorkerResult,
    pub(super) result_rev: Option<u64>,
    pub(super) asked_rev: Option<u64>,
    pub(super) asked_kind: JobKind,
    pub(super) wait_from: Option<Instant>,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            stop: false,
            loading: true,
            model: false,
            trim_wanted: false,
            wanted: None,
            result: WorkerResult::default(),
            result_rev: None,
            asked_rev: None,
            asked_kind: JobKind::List,
            wait_from: None,
        }
    }
}

pub(super) struct WorkerShared {
    pub(super) mutex: Mutex<SharedState>,
    pub(super) wake: Condvar,
    pub(super) done: Condvar,
    pub(super) results: AtomicU64,
    pub(super) rev_now: AtomicU64,
    pub(super) working: AtomicU64,
}

impl WorkerShared {
    pub(super) fn new() -> Self {
        Self {
            mutex: Mutex::new(SharedState::default()),
            wake: Condvar::new(),
            done: Condvar::new(),
            results: AtomicU64::new(0),
            rev_now: AtomicU64::new(0),
            working: AtomicU64::new(u64::MAX),
        }
    }

    pub(super) fn coming(st: &SharedState, rev: u64) -> bool {
        st.asked_rev == Some(rev) && st.result_rev != Some(rev) && (st.model || st.loading)
    }

    pub(super) fn holding(st: &SharedState, rev: u64) -> bool {
        if !Self::coming(st, rev) {
            return false;
        }
        st.wait_from
            .is_some_and(|t| Instant::now().saturating_duration_since(t) < LIST_WAIT)
    }
}

pub(super) fn rank_weight(paths: &JapaneseModelPaths, alone: bool) -> f32 {
    if alone {
        if paths.alone_rank_weight >= 0.0 {
            paths.alone_rank_weight
        } else {
            DEFAULT_ALONE_RANK_WEIGHT
        }
    } else if paths.rank_weight >= 0.0 {
        paths.rank_weight
    } else {
        DEFAULT_RANK_WEIGHT
    }
}

pub(super) fn own_penalty(paths: &JapaneseModelPaths, alone: bool) -> f32 {
    if alone {
        if paths.alone_own_penalty >= 0.0 {
            paths.alone_own_penalty
        } else {
            DEFAULT_ALONE_OWN_PENALTY
        }
    } else if paths.own_penalty >= 0.0 {
        paths.own_penalty
    } else {
        DEFAULT_OWN_PENALTY
    }
}

pub(super) fn plain_weight(paths: &JapaneseModelPaths, own: bool) -> f32 {
    if own {
        if paths.own_plain_weight >= 0.0 {
            paths.own_plain_weight
        } else {
            DEFAULT_OWN_PLAIN_WEIGHT
        }
    } else if paths.plain_weight >= 0.0 {
        paths.plain_weight
    } else {
        DEFAULT_PLAIN_WEIGHT
    }
}

pub(super) fn plain_count(paths: &JapaneseModelPaths) -> i32 {
    if paths.plain_count >= 0 {
        paths.plain_count
    } else {
        DEFAULT_PLAIN_COUNT
    }
}

pub(super) fn score_count(paths: &JapaneseModelPaths, touch: bool) -> i32 {
    if paths.score_count > 0 {
        return paths.score_count;
    }
    if !touch && !paths.next_words {
        return DEFAULT_SCORED_PC_WIDE;
    }
    if touch {
        DEFAULT_SCORED_TOUCH
    } else {
        DEFAULT_SCORED_PC
    }
}

pub(super) fn beam_width(paths: &JapaneseModelPaths, touch: bool) -> i32 {
    if paths.beam < 0 {
        return 0;
    }
    if paths.beam > 0 {
        return paths.beam;
    }
    if touch {
        DEFAULT_BEAM_TOUCH
    } else {
        DEFAULT_BEAM_PC
    }
}
