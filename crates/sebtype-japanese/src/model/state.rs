//! Ranking parameters, text helpers, and worker state types for [`crate::model::JapaneseModel`].
//! Apache-2.0, SebType.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use sebtype_core::{Candidate, Field, LIST_WAIT};

use crate::dict::{
    append_utf8, encode_reading, is_hiragana, is_kanji, is_katakana, katakana_to_hiragana,
    utf8_char_count, JaDict, TRIE_LEAF_BIT,
};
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
pub(super) const LM_AFTER_MAX_CHARS: usize = 8;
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

/// Extracts up to `LM_AFTER_MAX_CHARS` leading Japanese characters from right-hand (`after`)
/// cursor context, stopping at the first punctuation/whitespace/non-Japanese clause break.
/// Returns an empty string when `after` does not start with Japanese text.
pub(super) fn extract_after_suffix(after: &str) -> String {
    let mut out = String::new();
    for ch in after.chars().take(LM_AFTER_MAX_CHARS) {
        if !is_japanese_char(ch as u32) {
            break;
        }
        out.push(ch);
    }
    out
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

#[inline]
pub(super) fn is_non_text_field(field: Field) -> bool {
    field != Field::Text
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

fn split_reading_kana_prefix(reading: &str) -> (String, &str) {
    let mut kana = String::with_capacity(reading.len());
    let mut split_byte = reading.len();
    for (idx, ch) in reading.char_indices() {
        let cp = ch as u32;
        if is_hiragana(cp) || cp == 0x30FC {
            kana.push(ch);
        } else if is_katakana(cp) {
            if let Some(h) = char::from_u32(cp - 0x60) {
                kana.push(h);
            }
        } else {
            split_byte = idx;
            break;
        }
    }
    (kana, &reading[split_byte..])
}

#[inline]
fn is_small_ka_ke(ch: char) -> bool {
    matches!(ch, 'ゕ' | 'ゖ' | 'ヵ' | 'ヶ')
}

#[inline]
fn is_kanji_like(ch: char) -> bool {
    is_kanji(ch as u32) || is_small_ka_ke(ch)
}

#[inline]
fn is_hira_or_prolong(ch: char) -> bool {
    let cp = ch as u32;
    is_hiragana(cp) || cp == 0x30FC
}

fn kana_kanji_alignment_plausible(c_norm: &str, r_kana: &str, allow_prefix: bool) -> bool {
    let c_chars: Vec<char> = c_norm.chars().collect();
    let r_chars: Vec<char> = r_kana.chars().collect();
    if c_chars.is_empty() || r_chars.is_empty() {
        return false;
    }
    let m = r_chars.len();
    // dp[r] = reachable at current candidate char index
    let mut cur = vec![false; m + 1];
    cur[0] = true;
    for &ch in &c_chars {
        let mut next = vec![false; m + 1];
        if is_kanji_like(ch) {
            // A kanji character (or ヶ/ヵ compound counter) consumes >= 1 kana mora.
            let mut seen_true = false;
            for r in 0..=m {
                if seen_true {
                    next[r] = true;
                }
                if cur[r] {
                    seen_true = true;
                }
            }
            if allow_prefix && cur[m] {
                next[m] = true;
            }
        } else if is_hira_or_prolong(ch) {
            for r in 0..m {
                if cur[r] && r_chars[r] == ch {
                    next[r + 1] = true;
                }
            }
            if allow_prefix && cur[m] {
                next[m] = true;
            }
        } else {
            // Other characters (e.g. middle dot) only allowed after reading prefix is satisfied.
            if allow_prefix && cur[m] {
                next[m] = true;
            }
        }
        cur = next;
        if allow_prefix && cur[m] {
            return true;
        }
        if !cur.iter().any(|&v| v) {
            return false;
        }
    }
    cur[m]
}

struct DictMatchCtx<'a> {
    dict: &'a JaDict,
    r_kana: &'a str,
    r_offsets: Vec<usize>,
    r_kids: Vec<u8>,
    c_norm: &'a str,
    c_offsets: Vec<usize>,
    allow_prefix: bool,
    visited: Vec<bool>,
}

impl<'a> DictMatchCtx<'a> {
    fn dfs(&mut self, r_pos: usize, c_idx: usize) -> bool {
        let m = self.r_kids.len();
        let cn = self.c_offsets.len() - 1;
        if r_pos == m {
            return self.allow_prefix || c_idx == cn;
        }
        if c_idx >= cn {
            return false;
        }
        let state_key = r_pos * (cn + 1) + c_idx;
        if self.visited[state_key] {
            return false;
        }
        self.visited[state_key] = true;

        let c_byte = self.c_offsets[c_idx];
        let c_rest = &self.c_norm[c_byte..];
        let ch = c_rest.chars().next().unwrap();

        // 1. Literal kana char match (or ヶ/ヵ matching か/が in compounds)
        let r_rest = &self.r_kana[self.r_offsets[r_pos]..];
        let literal_kana_match = if is_small_ka_ke(ch) {
            r_rest.starts_with(ch) || r_rest.starts_with('か') || r_rest.starts_with('が')
        } else {
            is_hira_or_prolong(ch) && r_rest.starts_with(ch)
        };
        if literal_kana_match && self.dfs(r_pos + 1, c_idx + 1) {
            return true;
        }

        // 2. Walk TRIE from r_pos forward
        let mut cur = 0u32;
        let mut cur_valid = true;
        for end_pos in (r_pos + 1)..=m {
            let sub_read = &self.r_kana[self.r_offsets[r_pos]..self.r_offsets[end_pos]];
            if cur_valid {
                if (cur & TRIE_LEAF_BIT) != 0 {
                    cur_valid = false;
                } else if let Some(nxt) = self.dict.trie_step(cur, self.r_kids[end_pos - 1]) {
                    cur = nxt;
                    let mut next_indices = Vec::new();
                    for eid in self.dict.postings_for(cur).iter() {
                        let surf = self.dict.entry_surface(eid, sub_read);
                        if surf.is_empty() {
                            continue;
                        }
                        let surf_norm = katakana_to_hiragana(&surf);
                        if c_rest.starts_with(&surf_norm) {
                            let next_c_byte = c_byte + surf_norm.len();
                            if let Ok(next_c_idx) = self.c_offsets.binary_search(&next_c_byte) {
                                next_indices.push(next_c_idx);
                            }
                        }
                    }
                    for next_c_idx in next_indices {
                        if self.dfs(end_pos, next_c_idx) {
                            return true;
                        }
                    }
                } else {
                    cur_valid = false;
                }
            }

            // 3. Single-kanji reading fallback (SKNJ)
            if is_kanji(ch as u32)
                && self.dict.lookup_single_kanji(sub_read).contains(ch)
                && self.dfs(end_pos, c_idx + 1)
            {
                return true;
            }
        }

        // 4. Prefix completion BFS under the remaining reading prefix r_kana[r_pos..]
        if self.allow_prefix && cur_valid {
            struct Node {
                target: u32,
                read: String,
                depth: u8,
            }
            const MAX_DEPTH: u8 = 6;
            const MAX_VISITED: usize = 400;
            let mut q = Vec::with_capacity(64);
            q.push(Node {
                target: cur,
                read: self.r_kana[self.r_offsets[r_pos]..].to_owned(),
                depth: 0,
            });
            let mut head = 0usize;
            while head < q.len() {
                let target = q[head].target;
                let depth = q[head].depth;
                let read = q[head].read.clone();
                head += 1;

                if depth > 0 {
                    for eid in self.dict.postings_for(target).iter() {
                        let surf = self.dict.entry_surface(eid, &read);
                        if surf.is_empty() {
                            continue;
                        }
                        let surf_norm = katakana_to_hiragana(&surf);
                        if !surf_norm.is_empty() && c_rest.starts_with(&surf_norm) {
                            return true;
                        }
                    }
                }

                if depth < MAX_DEPTH && (target & TRIE_LEAF_BIT) == 0 {
                    self.dict.trie_for_each_child(target, |kid, child_target| {
                        if q.len() >= MAX_VISITED {
                            return;
                        }
                        let mut next_read = read.clone();
                        if (1..=86).contains(&kid) {
                            append_utf8(0x3041 + (kid - 1) as u32, &mut next_read);
                        } else if kid == 87 {
                            append_utf8(0x30FC, &mut next_read);
                        } else {
                            return;
                        }
                        q.push(Node {
                            target: child_target,
                            read: next_read,
                            depth: depth + 1,
                        });
                    });
                }
            }
        }

        false
    }
}

fn dict_reading_matches_candidate(
    dict: &JaDict,
    r_kana: &str,
    c_norm: &str,
    cand_raw: &str,
    allow_prefix: bool,
) -> bool {
    if dict
        .lookup_reading_corrections(r_kana)
        .iter()
        .any(|rc| rc.word == cand_raw)
    {
        return true;
    }

    let mut r_offsets: Vec<usize> = r_kana.char_indices().map(|(i, _)| i).collect();
    r_offsets.push(r_kana.len());
    let m = r_offsets.len() - 1;
    if m == 0 {
        return true;
    }

    let mut c_offsets: Vec<usize> = c_norm.char_indices().map(|(i, _)| i).collect();
    c_offsets.push(c_norm.len());
    let cn = c_offsets.len() - 1;

    let mut r_kids = Vec::with_capacity(m);
    if !encode_reading(r_kana, &mut r_kids) || r_kids.len() != m {
        return true;
    }

    let mut ctx = DictMatchCtx {
        dict,
        r_kana,
        r_offsets,
        r_kids,
        c_norm,
        c_offsets,
        allow_prefix,
        visited: vec![false; (m + 1) * (cn + 1)],
    };
    ctx.dfs(0, 0)
}

/// Validates that an LM-generated touch prediction candidate is consistent with the typed kana
/// reading so context-driven continuations (e.g. `だし`/`でした` for `あした`) are never injected.
pub(super) fn generated_reading_consistent(
    cand: &str,
    reading: &str,
    allow_prefix: bool,
    dict: Option<&JaDict>,
) -> bool {
    if cand.is_empty() || reading.is_empty() {
        return false;
    }
    let Some(first_ch) = cand.chars().next() else {
        return false;
    };
    if !is_japanese_char(first_ch as u32) {
        return false;
    }

    let (r_kana, r_rest) = split_reading_kana_prefix(reading);
    if r_kana.is_empty() {
        return false;
    }
    let eff_prefix = allow_prefix || !r_rest.is_empty();
    let c_norm = katakana_to_hiragana(cand);

    // 1. Pure-kana candidate (no kanji): must match or extend the typed kana reading directly.
    if !has_kanji_text(cand) && !cand.chars().any(is_small_ka_ke) {
        if !c_norm.chars().all(|c| is_hira_or_prolong(c) || c == '・') {
            return false;
        }
        return if eff_prefix {
            c_norm.starts_with(&r_kana)
        } else {
            c_norm == r_kana
        };
    }

    // 2. Mixed kanji+kana leading/trailing kana invariants.
    let lead_kana: String = c_norm
        .chars()
        .take_while(|&c| is_hira_or_prolong(c) && !is_small_ka_ke(c))
        .collect();
    if !lead_kana.is_empty() {
        let lead_ok = if eff_prefix {
            r_kana.starts_with(&lead_kana) || lead_kana.starts_with(&r_kana)
        } else {
            r_kana.starts_with(&lead_kana)
        };
        if !lead_ok {
            return false;
        }
    }
    if !eff_prefix {
        let trail_rev: String = c_norm
            .chars()
            .rev()
            .take_while(|&c| is_hira_or_prolong(c) && !is_small_ka_ke(c))
            .collect();
        if !trail_rev.is_empty() {
            let trail_kana: String = trail_rev.chars().rev().collect();
            if !r_kana.ends_with(&trail_kana) {
                return false;
            }
        }
    }

    // 3. Structural kana-kanji subsequence alignment.
    if !kana_kanji_alignment_plausible(&c_norm, &r_kana, eff_prefix) {
        return false;
    }

    // 4. When a full lexicon is loaded, confirm kanji readings against the TRIE + SKNJ.
    if let Some(d) = dict {
        if d.valid() && d.entry_count() >= 1000 {
            return dict_reading_matches_candidate(d, &r_kana, &c_norm, cand, eff_prefix);
        }
    }

    true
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
    pub(super) after: String,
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
    pub(super) dict: Option<Arc<JaDict>>,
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn load_real_ja_dict() -> JaDict {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/japanese/ja.dict");
        let mut d = JaDict::new();
        assert!(
            d.open_file(&p, 0, 0),
            "failed to open real ja.dict at {}",
            p.display()
        );
        d
    }

    #[test]
    fn generated_reading_consistent_edge_cases() {
        let dict = load_real_ja_dict();

        // 1. Truncated kanji reverse-prefix must be rejected: `しんかん` cannot validate `新`
        //    via `新幹線`, while full `新幹線` passes.
        assert!(!generated_reading_consistent(
            "新",
            "しんかん",
            true,
            Some(&dict)
        ));
        assert!(generated_reading_consistent(
            "新幹線",
            "しんかん",
            true,
            Some(&dict)
        ));

        // 2. Leading non-kana readings must not bypass the filter for unrelated continuations.
        assert!(!generated_reading_consistent(
            "だし",
            "1がつ",
            true,
            Some(&dict)
        ));
        assert!(!generated_reading_consistent(
            "でした",
            "「あした",
            true,
            Some(&dict)
        ));
        assert!(!generated_reading_consistent("だし", "1がつ", true, None));
        assert!(!generated_reading_consistent(
            "でした",
            "「あした",
            true,
            None
        ));

        // 3. ヶ/ヵ counter compounds pass both structural alignment and full-dict verification.
        assert!(generated_reading_consistent(
            "一ヶ月",
            "いっかげつ",
            true,
            None
        ));
        assert!(generated_reading_consistent(
            "一ヶ月",
            "いっかげつ",
            false,
            None
        ));
        assert!(generated_reading_consistent(
            "一ヶ月",
            "いっかげつ",
            true,
            Some(&dict)
        ));
        assert!(generated_reading_consistent(
            "霞ヶ関",
            "かすみがせき",
            true,
            None
        ));
        assert!(generated_reading_consistent(
            "霞ヶ関",
            "かすみがせき",
            true,
            Some(&dict)
        ));

        // 4. BFS must check all already-queued nodes (e.g. later depth-1 children under a dense
        //    prefix like `しん` whose subtree hits MAX_VISITED=400 while expanding earlier siblings).
        assert!(generated_reading_consistent(
            "神話",
            "しん",
            true,
            Some(&dict)
        ));
    }
}
