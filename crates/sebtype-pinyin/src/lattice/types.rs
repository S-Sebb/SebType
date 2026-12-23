//! Shared types, tuned scoring constants, and pure helpers for the Pinyin lattice decoder.

use std::cmp::Ordering;
use std::collections::HashSet;

use crate::dict::PinyinDict;

pub(super) const FUZZY_COST: f32 = 2.75;
pub(super) const PARTIAL_LAST_COST: f32 = 0.25;
pub(super) const ERHUA_COST: f32 = 0.35;
pub(super) const ARCHAIC_SINGLE_READING_THRESHOLD: f32 = 5.5;
pub(super) const ARCHAIC_SINGLE_READING_EXTRA_MULT: f32 = 1.5;

/// Colloquial everyday single-character readings that carry a high `zh.dict` reading penalty
/// relative to their literary/dominant reading, yet must remain first-class on Page 1.
#[inline]
pub(super) fn is_exempt_colloquial_single_reading(text: &str, syl: &str) -> bool {
    matches!(
        (text, syl),
        ("嗯", "ng") | ("那", "nei") | ("哪", "nei") | ("嗨", "hei") | ("咱", "za")
    )
}
pub(super) const ABBR_PENALTY: f32 = 2.8;
pub(super) const NINE_KEY_ABBR2_PENALTY: f32 = 2.5;
pub(super) const NINE_KEY_ABBR3_PENALTY: f32 = 4.8;
pub(super) const NINE_KEY_ABBR4_PENALTY: f32 = 6.5;
pub(super) const WORD_PENALTY: f32 = 1.5;
pub(super) const BACKOFF_PENALTY: f32 = 1.8;
pub(super) const SINGLE_CHAR_BACKOFF_PENALTY: f32 = 2.0;
/// Calibrated boundary weight for cross-word preceding-context bigrams at `pos = start0`.
pub(super) const CONTEXT_BIGRAM_WEIGHT: f32 = 0.65;
pub(super) const CONTEXT_BIGRAM_MAX_BONUS: f32 = 4.0;
pub(super) const PASSTHROUGH_PENALTY: f32 = 25.0;
pub(super) const CN_EN_HYBRID_COST: f32 = 13.0;
pub(super) const CN_EN_ASCII_COST: f32 = 18.0;
pub(super) const CURATED_LATN_MIN_SCORE: f32 = -2.5;
pub(super) const LEARNED_BONUS: f32 = 9.0;
pub(super) const MY_WORD_BONUS: f32 = 11.0;
pub(super) const USER_WORD_BONUS: f32 = 2.5;
pub(super) const SUB_SPAN_LEARNED_BASE: f32 = 0.8;
pub(super) const SUB_SPAN_MY_WORD_BONUS: f32 = 2.0;
pub(super) const SUB_SPAN_USER_WORD_BONUS: f32 = 0.5;
pub(super) const MID_ABBR_SPLIT_EXTRA: f32 = 3.5;
pub(super) const BEAM_WIDTH: usize = 12;
pub(super) const MAX_WORD_SYLS: u8 = 8;
pub(super) const MAX_SINGLE_POSTINGS: usize = 12;
pub(super) const MAX_MULTI_POSTINGS: usize = 8;
pub(super) const MAX_FULL_BEST: usize = 24;
pub(super) const MAX_NINE_KEY_FULL_BEST: usize = 10;
pub(super) const HEAD_FULL_MULTI_WORDS: usize = 6;
pub(super) const COMMON_SINGLE_CHAR_FLOOR: f32 = -15.0;
pub(super) const SYNTHETIC_VS_WORD_MARGIN: f32 = 2.8;
pub(super) const WORD_OVER_SYNTHETIC_MARGIN: f32 = 1.0;
pub(super) const ONE_TWO_TAIL_WINDOW: f32 = 4.0;
pub(super) const NINE_KEY_SINGLE_POSTINGS: usize = 8;
pub(super) const NINE_KEY_MULTI_POSTINGS: usize = 6;
pub(super) const MAX_NINE_KEY_TRIE_EXPANSIONS: usize = 384;
pub(super) const MAX_NINE_KEY_USER_EXPANSIONS: usize = 256;
pub(super) const MAX_NINE_KEY_ABBR_EXPANSIONS: usize = 256;
pub(super) const MAX_NINE_KEY_ABBR_LOOKUPS: usize = 512;
pub(super) const MAX_NINE_KEY_ARCS_PER_POS: usize = 64;
pub(super) const MAX_NINE_KEY_ARCS_PER_END: usize = 8;
pub(super) const MAX_NINE_KEY_SIDEBAR: usize = 32;

/// Spatial touch model parameters for real `(x, y)` key-coordinate substitution scoring.
pub(super) const TOUCH_DEADZONE_SQ: f32 = 0.04;
pub(super) const TOUCH_BASE_SLIP_PRIOR: f32 = 1.50;
pub(super) const TOUCH_DIST_SCALE: f32 = 3.50;
pub(super) const TOUCH_AMBIG_TYPED_D2: f32 = 0.14;
pub(super) const TOUCH_AMBIG_NEIGHBOR_D2: f32 = 0.75;
pub(super) const TOUCH_SPATIAL_NEIGHBOR_D2: f32 = 0.68;
pub(super) const TOUCH_NEIGHBOR_MAX_D2: f32 = 1.25;
pub(super) const TOUCH_OPPOSITE_MAX_D2: f32 = 1.65;
/// Extra cost above `max(c_swap, c_insert)` for accidental adjacent-key brush insertions
/// (`nihsao` -> `nihao`), so brush deletion recovers fat-finger extra keys without undercutting
/// valid adjacent transpositions (`saunxiang` -> `蒜香`).
pub(super) const BRUSH_INSERT_EXTRA: f32 = 1.50;

/// Per-session adaptive thumb-offset EWMA parameters (in-memory only, never persisted).
pub(super) const TOUCH_BIAS_ALPHA: f32 = 0.08;
pub(super) const TOUCH_BIAS_MAX: f32 = 0.22;
pub(super) const TOUCH_BIAS_OUTLIER: f32 = 0.45;
pub(super) const TOUCH_BIAS_MIN_SAMPLES: u32 = 8;

/// Normalized key rectangle `(cx, cy, 1/w, 1/h)` for one ASCII letter `'a'..='z'`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct TouchKey {
    pub cx: f32,
    pub cy: f32,
    pub inv_w: f32,
    pub inv_h: f32,
    pub valid: bool,
}

/// Precomputed per-letter touch geometry derived from [`sebtype_core::Layout`], plus a bounded
/// in-memory per-session thumb-offset EWMA `(dx_bias, dy_bias)` in normalized key units.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct TouchLayout {
    pub keys: [TouchKey; 26],
    pub valid: bool,
    pub dx_bias: f32,
    pub dy_bias: f32,
    pub bias_samples: u32,
}

/// Classification of a syllable-level DAG edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ArcKind {
    Exact,
    Fuzzy,
    PartialLast,
    Initial,
    Slip,
    Erhua,
}

/// Decoded candidate returned by [`super::PinyinLattice`].
#[derive(Clone, Debug)]
pub struct DecodedCandidate {
    /// Simplified UTF-8 text.
    pub text: String,
    /// Optional comment.
    pub comment: String,
    /// Spaced pinyin for the covered span (e.g. `"ni hao"`).
    pub preedit: String,
    /// Canonical space-separated syllables for learning/deletion.
    pub canonical_code: String,
    /// Byte offset in active input covered by this candidate.
    pub raw_end: usize,
    pub score: f32,
    /// From `UserStore` learned or My words (rank-0 pin).
    pub learned: bool,
    /// Pieced together from >1 lattice arcs.
    pub sentence: bool,
    /// Every syllable was exact full pinyin.
    pub exact_full: bool,
    /// Used Pass 2 typo/slip edit.
    pub has_slip: bool,
    /// Fell back to raw ASCII passthrough.
    pub has_passthrough: bool,
    /// Used a backed-off 1-char -> 1-char transition.
    pub has_single_char_backoff: bool,
    /// Final 1-char word ID if preceded by a backoff transition (`u32::MAX` if none).
    pub backed_off_tail_char_id: u32,
    /// Final 2+-char word ID if preceded by a 1-char word (`u32::MAX` if none).
    pub single_prev_tail_word_id: u32,
    /// UTF-8 byte length of leading lattice arc's text.
    pub first_word_bytes: u8,
    /// UTF-8 byte length of trailing lattice arc's text.
    pub last_word_bytes: u8,
    /// Syllable count of leading lattice arc.
    pub first_word_syls: u8,
    /// Syllable count of second lattice arc (0 if single-word candidate).
    pub second_word_syls: u8,
}

impl Default for DecodedCandidate {
    fn default() -> Self {
        Self {
            text: String::new(),
            comment: String::new(),
            preedit: String::new(),
            canonical_code: String::new(),
            raw_end: 0,
            score: 0.0,
            learned: false,
            sentence: false,
            exact_full: false,
            has_slip: false,
            has_passthrough: false,
            has_single_char_backoff: false,
            backed_off_tail_char_id: u32::MAX,
            single_prev_tail_word_id: u32::MAX,
            first_word_bytes: 0,
            last_word_bytes: 0,
            first_word_syls: 0,
            second_word_syls: 0,
        }
    }
}

/// A 9-key syllable or prefix locked via the syllable-prefix sidebar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LockedSyllable {
    pub raw_start: usize,
    pub raw_end: usize,
    pub next_pos: usize,
    pub syl_id: u16,
    pub init_id: u8,
    pub text: String,
    pub is_prefix: bool,
}

/// One entry in the 9-key syllable-prefix disambiguation sidebar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NineKeySidebarEntry {
    pub text: String,
    pub raw_start: usize,
    pub raw_end: usize,
    pub next_pos: usize,
    pub syl_id: u16,
    pub init_id: u8,
    pub is_prefix: bool,
}

#[derive(Clone, Debug, Default)]
pub struct NineKeyDecodeResult {
    pub candidates: Vec<DecodedCandidate>,
    pub sidebar: Vec<NineKeySidebarEntry>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct FuzzyTarget {
    pub syl_id: u16,
    pub cost: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SlipTarget {
    pub syl_id: u16,
    pub cost: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SylArc {
    pub start: u16,
    pub end: u16,
    pub next_pos: u16,
    pub syl_id: u16,
    pub lo_syl: u16,
    pub hi_syl: u16,
    pub init_id: u8,
    pub cost: f32,
    pub kind: ArcKind,
    pub edits: u8,
    pub locked: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct WordArc {
    pub end: u16,
    pub next_pos: u16,
    pub word_id: Option<u32>,
    pub text: String,
    pub preedit: String,
    pub canonical_code: String,
    pub unigram: f32,
    pub extra_cost: f32,
    pub user_bonus: f32,
    pub syl_count: u8,
    pub edits: u8,
    pub learned: bool,
    pub exact_full: bool,
    pub has_passthrough: bool,
    pub ends_with_sep: bool,
    pub unlocked_syl_id: u16,
    pub my_word: bool,
    pub user_commits: i32,
    pub user_last_time: i64,
    pub user_weight: i32,
    pub is_latin: bool,
    pub is_abbr: bool,
}

impl WordArc {
    #[inline]
    pub(super) fn effective_score(&self) -> f32 {
        self.unigram - self.extra_cost + self.user_bonus
    }

    pub(super) fn to_candidate(&self, raw_end: usize, score: f32) -> DecodedCandidate {
        DecodedCandidate {
            text: self.text.clone(),
            preedit: self.preedit.clone(),
            canonical_code: self.canonical_code.clone(),
            raw_end,
            score,
            learned: self.learned,
            exact_full: self.exact_full,
            has_slip: self.edits > 0,
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct NineKeyPartialPrefix {
    pub text: String,
    pub best_uni: f32,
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

pub(super) fn has_abbrev_token(code: &str) -> bool {
    code.split(' ').filter(|t| !t.is_empty()).any(|tok| {
        let b = tok.as_bytes();
        (b.len() == 1 && !matches!(b[0], b'a' | b'e' | b'o' | b'm' | b'n'))
            || matches!(tok, "zh" | "ch" | "sh")
    })
}

#[inline]
pub(super) fn utf8_cp_count(s: &str) -> usize {
    s.chars().count()
}

pub(super) fn initial_text_of(iid: u8) -> &'static str {
    const INIT_TEXT: [&str; 27] = [
        "", "a", "b", "c", "ch", "d", "e", "f", "g", "h", "j", "k", "l", "m", "n", "o", "p", "q",
        "r", "s", "sh", "t", "w", "x", "y", "z", "zh",
    ];
    INIT_TEXT.get(iid as usize).copied().unwrap_or("")
}

pub(super) fn nine_key_single_initials(digit: u8) -> &'static [u8] {
    match digit {
        b'2' => &[1, 2, 3],
        b'3' => &[5, 6, 7],
        b'4' => &[8, 9],
        b'5' => &[10, 11, 12],
        b'6' => &[13, 14, 15],
        b'7' => &[16, 17, 18, 19],
        b'8' => &[21],
        b'9' => &[22, 23, 24, 25],
        _ => &[],
    }
}

pub(super) fn nine_key_digraph_initial(d0: u8, d1: u8) -> Option<u8> {
    if d1 != b'4' {
        return None;
    }
    match d0 {
        b'2' => Some(4),  // ch
        b'7' => Some(20), // sh
        b'9' => Some(26), // zh
        _ => None,
    }
}

pub(super) fn expand_abbr_init(iid: u8) -> ([u8; 2], usize) {
    match iid {
        25 => ([25, 26], 2), // z -> z, zh
        3 => ([3, 4], 2),    // c -> c, ch
        19 => ([19, 20], 2), // s -> s, sh
        _ => ([iid, 0], 1),
    }
}

#[inline]
pub(super) fn skip_quotes(s: &[u8], mut pos: usize) -> usize {
    while pos < s.len() && s[pos] == b'\'' {
        pos += 1;
    }
    pos
}

pub(super) fn strip_quotes(s: &str) -> String {
    s.chars().filter(|&c| c != '\'').collect()
}

pub(super) fn join_preedit(prev: &str, prev_sep: bool, next: &str) -> String {
    if prev.is_empty() {
        return next.to_owned();
    }
    let mut out = String::with_capacity(prev.len() + 1 + next.len());
    out.push_str(prev);
    out.push(if prev_sep { '\'' } else { ' ' });
    out.push_str(next);
    out
}

pub(super) fn push_unique(
    out: &mut Vec<DecodedCandidate>,
    seen: &mut HashSet<String>,
    max_cands: usize,
    c: DecodedCandidate,
) {
    if out.len() < max_cands && seen.insert(c.text.clone()) {
        out.push(c);
    }
}

/// Returns `true` for gendered ZWJ emoji variants (`🙇‍♂️`, `🙇‍♀️`, `👩‍❤️‍👨`, etc.) so the
/// neutral base emoji is always preferred as the single primary emoji.
fn is_gendered_zwj_variant(emo: &str) -> bool {
    emo.ends_with("\u{200D}\u{2642}\u{FE0F}")
        || emo.ends_with("\u{200D}\u{2640}\u{FE0F}")
        || emo.ends_with("\u{200D}\u{2642}")
        || emo.ends_with("\u{200D}\u{2640}")
        || (emo.contains('\u{200D}') && emo.contains('\u{2764}'))
}

/// Inserts at most one primary emoji associated with `out[0]`:
/// - For 1-char / single-syllable inputs, placed at slot `#6` (index 5) so top homophones stay
///   uninterrupted on Page 1.
/// - For multi-char inputs, placed cleanly after the top full-span words (before shorter prefixes
///   begin, capped at slots `#2..=#5`) so prefix groups are never split in half.
pub(super) fn insert_emoji_candidates(
    dict: &PinyinDict,
    out: &mut Vec<DecodedCandidate>,
    seen: &mut HashSet<String>,
    max_cands: usize,
) {
    let Some(top) = out.first() else {
        return;
    };
    let emojis = dict.lookup_emoji(&top.text);
    if emojis.is_empty() {
        return;
    }
    let top_chars = utf8_cp_count(&top.text);
    let top_pre = top.preedit.clone();
    let top_raw_end = top.raw_end;
    let top_score = top.score;

    let Some(emo) = emojis
        .iter()
        .find(|e| !seen.contains(*e) && !is_gendered_zwj_variant(e))
        .or_else(|| emojis.iter().find(|e| !seen.contains(*e)))
        .cloned()
    else {
        return;
    };
    if !seen.insert(emo.clone()) {
        return;
    }
    let insert_at = if top_chars <= 1 {
        5usize.min(out.len())
    } else {
        let first_prefix = out
            .iter()
            .position(|c| c.raw_end < top_raw_end)
            .unwrap_or(out.len());
        first_prefix.clamp(1, 4).min(out.len())
    };
    out.insert(
        insert_at,
        DecodedCandidate {
            text: emo,
            preedit: top_pre,
            raw_end: top_raw_end,
            score: top_score - 0.1,
            ..Default::default()
        },
    );
    if out.len() > max_cands {
        out.truncate(max_cands);
    }
}
