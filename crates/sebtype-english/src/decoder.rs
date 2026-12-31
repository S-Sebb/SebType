//! Native Rust English spatial autocorrect, completion, and 9-key (T9) decoder.
//! Apache-2.0, SebType.

use std::cmp::Ordering;
use std::collections::{BTreeMap, VecDeque};

use sebtype_core::Layout;

use crate::dict::{
    EnDict, Lexicon, MemoryTrie, NodeView, ShortcutTarget, MAX_WORD_LENGTH, NO_OFFSET,
};
use crate::unicode::{base_ascii_letter, to_base_lower, to_lower_latin, utf8_decode, utf8_encode};

pub const MAX_RESULTS: usize = 18;
pub const SCORE_SCALE: i32 = 1_000_000;
pub const WHITELIST_SCORE: i32 = 2_000_000_000;

// --- SebType Noisy-Channel Scoring Model ---
// Beam search accumulates a negative log-likelihood (NLL) in edit-equivalent units from
// 2D key-center distance, unified edit penalties, and the dictionary's quantized log-frequency
// prior. Final scores convert NLL to a Gaussian RBF likelihood exp(-beta * (nll / norm)^2) in (0, 1)
// (plus 1.0 for exact non-completion matches), and normalized_score() applies an exponential
// edit-distance decay so downstream LM ranking sees a smooth log-likelihood.
const TOUCH_WEIGHT: f32 = 0.20;
const TOUCH_DEADZONE_SQ: f32 = 0.0625;
const NEIGHBOR_RADIUS: f32 = 1.20;
const SLIP_COST: f32 = 0.15;
const PRIOR_WEIGHT: f32 = 1.25;
const CONTEXT_BOOST_WEIGHT: f32 = 0.38;
const OMIT_COST: f32 = 0.50;
const INSERT_COST: f32 = 0.75;
const TRANSPOSE_COST: f32 = 0.60;
const SUB_COST: f32 = 0.90;
const SPLIT_COST: f32 = 0.75;
const COMPLETE_COST: f32 = 0.50;
const SCORE_BETA: f32 = 3.5;
const LENGTH_NORM_SLOPE: f32 = 0.15;
const EDIT_DECAY: f32 = 1.25;
const STYLE_MISMATCH_COST: f32 = 0.02;
const MIN_SPLIT_FREQ: u8 = 64;

const BEAM_WIDTH_FIRST: usize = 260;
const BEAM_WIDTH: usize = 170;
const MAX_MULTI_WORD_PER_LAYER: usize = 40;
const FUZZY_COMPLETION_SEEDS: usize = 16;
const MAX_FUZZY_COMPLETION_VISITS: i32 = 180;
const MAX_EXACT_COMPLETION_VISITS: i32 = 4000;
const MAX_EXACT_COMPLETION_VISITS_LEN1: i32 = 600;
const MAX_COMPLETION_DEPTH: i32 = 14;

const VOWEL_MASK: u32 = 1u32 // 'a'
    | (1u32 << (b'e' - b'a'))
    | (1u32 << (b'i' - b'a'))
    | (1u32 << (b'o' - b'a'))
    | (1u32 << (b'u' - b'a'))
    | (1u32 << (b'y' - b'a'));

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum CandidateKind {
    /// Normal dictionary / learned / completion word.
    #[default]
    Word = 0,
    /// Non-whitelist shortcut (e.g. personal dictionary shortcut; never autocorrects).
    Shortcut = 1,
    /// Whitelist shortcut (e.g. `i -> I`, `dont -> don't`, `alot -> a lot`).
    Whitelist = 2,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecoderWord {
    pub word: String,
    pub score: i32,
    pub kind: CandidateKind,
    pub appropriate_for_autocorrect: bool,
}

impl Default for DecoderWord {
    fn default() -> Self {
        Self {
            word: String::new(),
            score: 0,
            kind: CandidateKind::Word,
            appropriate_for_autocorrect: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct T9Step {
    /// `'2'..='9'` for T9 tap, or `0` for explicit apostrophe.
    pub digit: u8,
    /// Non-zero when explicitly entered (long-press letter, multi-tap, or apostrophe).
    pub literal: u32,
    /// Shift / auto-caps active on this tap.
    pub upper: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct T9Candidate {
    pub word: String,
    pub prob: i32,
    pub exact: bool,
    pub from_user: bool,
    pub from_main: bool,
    pub shortcut: bool,
}

/// Optional frequency callback: given `(word, trie_freq)`, returns context-adjusted frequency (`0..=255`).
pub type FreqCallback<'a> = &'a dyn Fn(&str, u8) -> u8;

/// Optional lightweight context-boost callback: given a candidate word, returns a bounded boost in `[0, 1]`
/// applied strictly to prior rarity so contextual completions and typo candidates rise into the top-6 LM pool
/// without reducing spatial edit cost, destabilizing autocorrect thresholds, or breaking exact-word preservation.
pub type ContextBoostCallback<'a> = &'a dyn Fn(&str) -> f32;

#[derive(Clone, Copy, Debug)]
pub struct TapInfo {
    /// `'a'..='z'` or `0`.
    pub primary_base: u8,
    /// Raw typed codepoint.
    pub primary_code: u32,
    /// Bit `i` set if `('a' + i)` is proximate to this tap.
    pub prox_mask: u32,
    /// 2D Gaussian squared key-cell distance from tap to each key center `'a'..='z'`.
    pub dist: [f32; 26],
    pub has_space_prox: bool,
    pub dist_space: f32,
}

impl Default for TapInfo {
    fn default() -> Self {
        Self {
            primary_base: 0,
            primary_code: 0,
            prox_mask: 0,
            dist: [4.0; 26],
            has_space_prox: false,
            dist_space: 4.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct KeyGeom {
    code: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    cx: f32,
    cy: f32,
}

/// Precomputed keyboard layout geometry for fast touch-to-key distance and proximity lookup.
#[derive(Clone, Debug)]
pub struct ProximityMap {
    keys: Vec<KeyGeom>,
    letter_idx: [i32; 26],
    space_idx: i32,
    key_w: f32,
    key_h: f32,
}

impl Default for ProximityMap {
    fn default() -> Self {
        Self::new()
    }
}

impl ProximityMap {
    pub fn new() -> Self {
        Self {
            keys: Vec::new(),
            letter_idx: [-1; 26],
            space_idx: -1,
            key_w: 108.0,
            key_h: 160.0,
        }
    }

    pub fn set_layout(&mut self, layout: &Layout) {
        self.keys.clear();
        self.letter_idx.fill(-1);
        self.space_idx = -1;

        let mut sizes: BTreeMap<(i32, i32), i32> = BTreeMap::new();
        for k in &layout.keys {
            if k.code >= b' ' as u32 {
                *sizes.entry((k.width, k.height)).or_insert(0) += 1;
            }
        }
        let mut best_size: Option<(i32, i32)> = None;
        let mut best_count = -1i32;
        for (&dim, &cnt) in &sizes {
            if cnt > best_count {
                best_count = cnt;
                best_size = Some(dim);
            }
        }
        self.key_w = match best_size {
            Some((w, _)) if w > 0 => w as f32,
            _ => 108.0,
        };
        self.key_h = match best_size {
            Some((_, h)) if h > 0 => h as f32,
            _ => 160.0,
        };

        for k in &layout.keys {
            if k.code < b' ' as u32 {
                continue;
            }
            let g = KeyGeom {
                code: k.code,
                x: k.x,
                y: k.y,
                w: k.width,
                h: k.height,
                cx: k.x as f32 + k.width as f32 * 0.5,
                cy: k.y as f32 + k.height as f32 * 0.5,
            };
            let idx = self.keys.len() as i32;
            self.keys.push(g);
            let b = base_ascii_letter(k.code);
            if b.is_ascii_lowercase() && self.letter_idx[(b - b'a') as usize] < 0 {
                self.letter_idx[(b - b'a') as usize] = idx;
            }
            if k.code == b' ' as u32 && self.space_idx < 0 {
                self.space_idx = idx;
            }
        }
    }

    pub fn key_center(&self, code: u32) -> (i32, i32) {
        let b = base_ascii_letter(code);
        if b.is_ascii_lowercase() {
            let idx = self.letter_idx[(b - b'a') as usize];
            if idx >= 0 {
                let g = &self.keys[idx as usize];
                return (g.x + g.w / 2, g.y + g.h / 2);
            }
        }
        for g in &self.keys {
            if g.code == code {
                return (g.x + g.w / 2, g.y + g.h / 2);
            }
        }
        (-1, -1)
    }

    pub fn build_taps(&self, typed: &[u32], xs: &[i32], ys: &[i32]) -> Vec<TapInfo> {
        let mut out = vec![TapInfo::default(); typed.len()];
        let inv_w = if self.key_w > 0.0 {
            1.0 / self.key_w
        } else {
            1.0 / 108.0
        };
        let inv_h = if self.key_h > 0.0 {
            1.0 / self.key_h
        } else {
            1.0 / 160.0
        };
        let prox_thresh = NEIGHBOR_RADIUS * self.key_w;
        let prox_thresh_sq = prox_thresh * prox_thresh;

        for (i, &cp) in typed.iter().enumerate() {
            let t = &mut out[i];
            t.primary_code = cp;
            t.primary_base = base_ascii_letter(cp);
            t.dist.fill(4.0);

            let mut px = xs.get(i).copied().unwrap_or(-1);
            let mut py = ys.get(i).copied().unwrap_or(-1);
            if px < 0 || py < 0 {
                let (cx, cy) = self.key_center(to_lower_latin(cp));
                px = cx;
                py = cy;
            }
            if px < 0 || py < 0 {
                if t.primary_base.is_ascii_lowercase() {
                    let bi = (t.primary_base - b'a') as usize;
                    t.dist[bi] = 0.0;
                    t.prox_mask = 1u32 << bi;
                }
                continue;
            }

            let fx = px as f32;
            let fy = py as f32;
            for b in 0..26usize {
                let idx = self.letter_idx[b];
                if idx < 0 || (idx as usize) >= self.keys.len() {
                    continue;
                }
                let g = &self.keys[idx as usize];
                let nx = (fx - g.cx) * inv_w;
                let ny = (fy - g.cy) * inv_h;
                let d2 = nx * nx + ny * ny;
                t.dist[b] = if d2 <= TOUCH_DEADZONE_SQ { 0.0 } else { d2 };

                let (x0, x1) = if g.w >= 0 {
                    (g.x as f32, (g.x + g.w) as f32)
                } else {
                    ((g.x + g.w) as f32, g.x as f32)
                };
                let (y0, y1) = if g.h >= 0 {
                    (g.y as f32, (g.y + g.h) as f32)
                } else {
                    ((g.y + g.h) as f32, g.y as f32)
                };
                let rx = fx - fx.clamp(x0, x1);
                let ry = fy - fy.clamp(y0, y1);
                if rx * rx + ry * ry < prox_thresh_sq {
                    t.prox_mask |= 1u32 << b;
                }
            }
            if t.primary_base.is_ascii_lowercase() {
                t.prox_mask |= 1u32 << (t.primary_base - b'a');
            }

            if self.space_idx >= 0 {
                let sg = &self.keys[self.space_idx as usize];
                let (sx0, sx1) = if sg.w >= 0 {
                    (sg.x as f32, (sg.x + sg.w) as f32)
                } else {
                    ((sg.x + sg.w) as f32, sg.x as f32)
                };
                let (sy0, sy1) = if sg.h >= 0 {
                    (sg.y as f32, (sg.y + sg.h) as f32)
                } else {
                    ((sg.y + sg.h) as f32, sg.y as f32)
                };
                let rx = fx - fx.clamp(sx0, sx1);
                let ry = fy - fy.clamp(sy0, sy1);
                if rx * rx + ry * ry < prox_thresh_sq {
                    t.has_space_prox = true;
                    let sw = (sx1 - sx0).max(0.0);
                    let cx = fx.clamp(sx0 + sw * 0.1, sx0 + sw * 0.9);
                    let nx = (fx - cx) * inv_w;
                    let ny = (fy - sg.cy) * inv_h;
                    let d2 = nx * nx + ny * ny;
                    t.dist_space = if d2 <= TOUCH_DEADZONE_SQ { 0.0 } else { d2 };
                }
            }
        }
        out
    }
}

#[inline]
fn word_rarity(freq: u8) -> f32 {
    (255 - freq as i32) as f32 / 255.0
}

#[inline]
fn is_intentional_omission_char(c: u32) -> bool {
    c == b'\'' as u32 || c == b'-' as u32
}

#[inline]
fn is_spelling_confusion(mut a: u8, mut b: u8) -> bool {
    if !a.is_ascii_lowercase() || !b.is_ascii_lowercase() {
        return false;
    }
    let ma = 1u32 << (a - b'a');
    let mb = 1u32 << (b - b'a');
    if (ma & VOWEL_MASK) != 0 && (mb & VOWEL_MASK) != 0 {
        return true;
    }
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    (a == b'c' && matches!(b, b'k' | b's' | b'z'))
        || (a == b's' && b == b'z')
        || (a == b'g' && b == b'j')
        || (a == b'f' && b == b'v')
        || (a == b'd' && b == b't')
        || (a == b'b' && b == b'p')
}

#[inline]
fn asc_f32(a: f32, b: f32) -> Ordering {
    a.total_cmp(&b)
}

#[derive(Clone, Copy)]
struct BeamState {
    node_offset: u32,
    children_offset: u32,
    shortcuts_offset: u32,
    edge_pos: u8,
    char_count: u8,
    freq: u8,
    flags: u8,

    spatial_cost: f32,
    prev_word_lang_cost: f32,
    edits: u8,
    prox_count: u8,
    word_count: u8,
    exact_flags: u8,
    word_len: u8,
    word: [u32; MAX_WORD_LENGTH],
}

impl Default for BeamState {
    fn default() -> Self {
        Self {
            node_offset: NO_OFFSET,
            children_offset: NO_OFFSET,
            shortcuts_offset: NO_OFFSET,
            edge_pos: 0,
            char_count: 0,
            freq: 0,
            flags: 0,
            spatial_cost: 0.0,
            prev_word_lang_cost: 0.0,
            edits: 0,
            prox_count: 0,
            word_count: 1,
            exact_flags: 1,
            word_len: 0,
            word: [0; MAX_WORD_LENGTH],
        }
    }
}

impl BeamState {
    #[inline]
    fn is_at_node_end(&self) -> bool {
        self.char_count == 0 || self.edge_pos + 1 >= self.char_count
    }
    #[inline]
    fn is_terminal(&self) -> bool {
        (self.flags & 1) != 0 && self.is_at_node_end()
    }
    #[inline]
    fn is_not_a_word(&self) -> bool {
        (self.flags & 2) != 0
    }
    #[inline]
    fn is_offensive(&self) -> bool {
        (self.flags & 4) != 0
    }
    #[inline]
    fn is_exact_base(&self) -> bool {
        (self.exact_flags & 1) != 0
    }
    #[inline]
    fn has_case_mismatch(&self) -> bool {
        (self.exact_flags & 2) != 0
    }
    #[inline]
    fn has_accent_mismatch(&self) -> bool {
        (self.exact_flags & 4) != 0
    }
}

#[inline]
fn pack_node_flags(n: &NodeView) -> u8 {
    (u8::from(n.terminal)) | (u8::from(n.not_a_word) << 1) | (u8::from(n.offensive) << 2)
}

#[inline]
fn advance_mid_edge(st: &BeamState, ch: u32) -> BeamState {
    let mut next = *st;
    next.edge_pos = st.edge_pos + 1;
    let wl = next.word_len as usize;
    next.word[wl] = ch;
    next.word_len += 1;
    next
}

#[inline]
fn advance_child_node(st: &BeamState, child: &NodeView) -> BeamState {
    let mut next = *st;
    next.node_offset = child.node_offset;
    next.children_offset = child.children_offset;
    next.shortcuts_offset = child.shortcuts_offset;
    next.edge_pos = 0;
    next.char_count = child.char_count;
    next.freq = child.freq;
    next.flags = pack_node_flags(child);
    let wl = next.word_len as usize;
    next.word[wl] = child.chars[0];
    next.word_len += 1;
    next
}

fn visit_next_char<T: Lexicon, F: FnMut(u32, bool, Option<&NodeView>)>(
    trie: &T,
    st: &BeamState,
    mut f: F,
) {
    if (st.word_len as usize) >= MAX_WORD_LENGTH {
        return;
    }
    if !st.is_at_node_end() {
        let mut nv = NodeView::default();
        if !trie.read_node(st.node_offset, &mut nv) {
            return;
        }
        let next_pos = st.edge_pos + 1;
        if next_pos >= nv.char_count {
            return;
        }
        f(nv.chars[next_pos as usize], true, None);
        return;
    }
    if st.children_offset == NO_OFFSET {
        return;
    }
    trie.for_each_child(st.children_offset, |child| {
        if child.char_count > 0 {
            f(child.chars[0], false, Some(child));
        }
        true
    });
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn score_char_step(
    tap: &TapInfo,
    input_size: usize,
    max_edits: u8,
    allow_non_prox_sub: bool,
    cur: &BeamState,
    ch: u32,
) -> Option<(f32, bool, bool, u8)> {
    let ch_base = base_ascii_letter(ch);
    let ch_lower = to_lower_latin(ch);
    let tap_lower = to_lower_latin(tap.primary_code);

    let mut next_exact = cur.exact_flags;

    if (tap.primary_base != 0 && ch_base == tap.primary_base)
        || (tap.primary_base == 0 && ch == tap.primary_code)
    {
        let d2 = if ch_base.is_ascii_lowercase() {
            tap.dist[(ch_base - b'a') as usize]
        } else {
            0.0
        };
        let add_cost = TOUCH_WEIGHT * d2;
        if ch != tap.primary_code {
            if ch_lower == tap_lower {
                next_exact |= 2;
            } else {
                next_exact |= 4;
                if (to_lower_latin(ch) != ch)
                    != (to_lower_latin(tap.primary_code) != tap.primary_code)
                {
                    next_exact |= 2;
                }
            }
        }
        return Some((add_cost, false, false, next_exact));
    }

    next_exact &= !1u8;

    if ch_base.is_ascii_lowercase() {
        let bi = (ch_base - b'a') as usize;
        if (tap.prox_mask & (1u32 << bi)) != 0 {
            let add_cost = TOUCH_WEIGHT * tap.dist[bi] + SLIP_COST;
            return Some((add_cost, true, false, next_exact));
        }
    }

    if !allow_non_prox_sub || cur.edits >= max_edits || ch_base == 0 || input_size <= 1 {
        return None;
    }
    let add_cost = if input_size >= 5 && is_spelling_confusion(tap.primary_base, ch_base) {
        0.6 * SUB_COST
    } else {
        SUB_COST
    };
    Some((add_cost, false, true, next_exact))
}

#[inline]
fn beam_key(s: &BeamState) -> u64 {
    if s.word_count == 1 {
        return ((s.node_offset as u64) << 16) | ((s.edge_pos as u64) << 8) | 1;
    }
    let mut h = 1469598103934665603u64;
    for &c in &s.word[..s.word_len as usize] {
        h ^= c as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h | (1u64 << 63)
}

fn prune_layer(layer: &mut Vec<BeamState>, max_keep: usize) {
    if layer.is_empty() {
        return;
    }
    let mut keyed: Vec<(u64, u32)> = layer
        .iter()
        .enumerate()
        .map(|(i, st)| (beam_key(st), i as u32))
        .collect();

    keyed.sort_unstable_by(|a, b| {
        a.0.cmp(&b.0).then_with(|| {
            let sa = &layer[a.1 as usize];
            let sb = &layer[b.1 as usize];
            asc_f32(sa.spatial_cost, sb.spatial_cost)
                .then_with(|| sb.is_exact_base().cmp(&sa.is_exact_base()))
        })
    });

    let mut single_idx = Vec::with_capacity(keyed.len());
    let mut multi_idx = Vec::new();
    let mut prev_key = 0u64;
    for (i, &(k, idx)) in keyed.iter().enumerate() {
        if i > 0 && k == prev_key {
            continue;
        }
        prev_key = k;
        if layer[idx as usize].word_count == 1 {
            single_idx.push(idx);
        } else {
            multi_idx.push(idx);
        }
    }

    let cmp_idx = |&a: &u32, &b: &u32| {
        let sa = &layer[a as usize];
        let sb = &layer[b as usize];
        sb.is_exact_base()
            .cmp(&sa.is_exact_base())
            .then_with(|| {
                let ca = sa.spatial_cost + sa.prev_word_lang_cost * 0.5;
                let cb = sb.spatial_cost + sb.prev_word_lang_cost * 0.5;
                asc_f32(ca, cb)
            })
            .then_with(|| sa.edits.cmp(&sb.edits))
            .then_with(|| sa.word_len.cmp(&sb.word_len))
    };

    let multi_cap = multi_idx.len().min(MAX_MULTI_WORD_PER_LAYER);
    let single_cap = if max_keep > multi_cap {
        max_keep - multi_cap
    } else {
        max_keep
    };
    if single_idx.len() > single_cap {
        if single_cap > 0 {
            single_idx.select_nth_unstable_by(single_cap, cmp_idx);
        }
        single_idx.truncate(single_cap);
    }
    if multi_idx.len() > multi_cap {
        if multi_cap > 0 {
            multi_idx.select_nth_unstable_by(multi_cap, cmp_idx);
        }
        multi_idx.truncate(multi_cap);
    }

    let mut next = Vec::with_capacity(single_idx.len() + multi_idx.len());
    for i in single_idx {
        next.push(layer[i as usize]);
    }
    for i in multi_idx {
        next.push(layer[i as usize]);
    }
    *layer = next;
}

fn score_candidate(
    st: &BeamState,
    input_size: usize,
    eff_freq: u8,
    is_completion: bool,
    ctx_boost: f32,
) -> i32 {
    let boost = ctx_boost.clamp(0.0, 1.0);
    let prior_cost = (PRIOR_WEIGHT * word_rarity(eff_freq) - CONTEXT_BOOST_WEIGHT * boost).max(0.0);
    let nll = st.spatial_cost + st.prev_word_lang_cost + prior_cost;
    let norm = 1.0 + LENGTH_NORM_SLOPE * (input_size as f32);
    let r = nll / norm;
    let mut score = (-SCORE_BETA * r * r).exp();

    if !is_completion
        && st.word_count == 1
        && st.is_exact_base()
        && st.edits == 0
        && st.prox_count == 0
        && st.word_len as usize == input_size
    {
        if eff_freq == 0 {
            if !st.has_case_mismatch() && !st.has_accent_mismatch() {
                score += 1.0;
            }
        } else {
            score += 1.0;
            if st.has_case_mismatch() {
                score -= 0.5 * STYLE_MISMATCH_COST;
            }
            if st.has_accent_mismatch() {
                score -= STYLE_MISMATCH_COST;
            }
        }
    }
    (score * SCORE_SCALE as f32) as i32
}

fn push_result(out: &mut Vec<DecoderWord>, cand: DecoderWord, capacity: usize) {
    for e in out.iter_mut() {
        if e.word == cand.word {
            if cand.score > e.score || (cand.score == e.score && cand.kind > e.kind) {
                *e = cand;
            }
            return;
        }
    }
    out.push(cand);
    if out.len() > capacity * 2 {
        out.sort_unstable_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.word.len().cmp(&b.word.len()))
                .then_with(|| a.word.cmp(&b.word))
        });
        out.truncate(capacity);
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_exact_completions<T: Lexicon>(
    trie: &T,
    seed: &BeamState,
    input_size: usize,
    freq_cb: Option<FreqCallback<'_>>,
    context_boost: Option<ContextBoostCallback<'_>>,
    visit_budget: i32,
    results: &mut Vec<DecoderWord>,
    max_results: usize,
) {
    struct BfsItem {
        array_offset: u32,
        len: u8,
        extra: u8,
        buf: [u32; MAX_WORD_LENGTH],
    }

    let mut emit = |buf: &[u32], extra_chars: i32, raw_freq: u8| {
        let word_str = utf8_encode(buf);
        let eff_freq = freq_cb.map_or(raw_freq, |cb| cb(&word_str, raw_freq));
        let boost = context_boost.map_or(0.0, |cb| cb(&word_str));
        let mut tmp = *seed;
        tmp.spatial_cost = seed.spatial_cost + COMPLETE_COST + 0.01 * ((extra_chars - 1) as f32);
        tmp.exact_flags = 0;
        let score = score_candidate(&tmp, input_size, eff_freq, true, boost);
        push_result(
            results,
            DecoderWord {
                word: word_str,
                score,
                kind: CandidateKind::Word,
                appropriate_for_autocorrect: extra_chars == 1,
            },
            max_results,
        );
    };

    let mut q: VecDeque<BfsItem> = VecDeque::new();
    if !seed.is_at_node_end() {
        let mut nv = NodeView::default();
        if !trie.read_node(seed.node_offset, &mut nv) {
            return;
        }
        let mut buf = [0u32; MAX_WORD_LENGTH];
        let mut len = seed.word_len as usize;
        buf[..len].copy_from_slice(&seed.word[..len]);
        let mut extra = 0i32;
        let mut p = seed.edge_pos + 1;
        while p < nv.char_count && len < MAX_WORD_LENGTH {
            buf[len] = nv.chars[p as usize];
            len += 1;
            extra += 1;
            p += 1;
        }
        if extra > 0 && extra <= MAX_COMPLETION_DEPTH {
            if nv.terminal && !nv.not_a_word && !nv.offensive {
                emit(&buf[..len], extra, nv.freq);
            }
            if nv.children_offset != NO_OFFSET && extra < MAX_COMPLETION_DEPTH {
                q.push_back(BfsItem {
                    array_offset: nv.children_offset,
                    len: len as u8,
                    extra: extra as u8,
                    buf,
                });
            }
        }
    } else if seed.children_offset != NO_OFFSET {
        let mut buf = [0u32; MAX_WORD_LENGTH];
        let len = seed.word_len as usize;
        buf[..len].copy_from_slice(&seed.word[..len]);
        q.push_back(BfsItem {
            array_offset: seed.children_offset,
            len: seed.word_len,
            extra: 0,
            buf,
        });
    }

    let mut visits = 0i32;
    while visits < visit_budget {
        let Some(cur) = q.pop_front() else {
            break;
        };
        trie.for_each_child(cur.array_offset, |child| {
            if visits >= visit_budget {
                return false;
            }
            visits += 1;
            let cc = child.char_count as usize;
            let cur_len = cur.len as usize;
            if cc == 0 || cur_len + cc > MAX_WORD_LENGTH {
                return true;
            }
            let next_extra = cur.extra as i32 + cc as i32;
            if next_extra > MAX_COMPLETION_DEPTH {
                return true;
            }
            let mut buf = [0u32; MAX_WORD_LENGTH];
            buf[..cur_len].copy_from_slice(&cur.buf[..cur_len]);
            buf[cur_len..(cc + cur_len)].copy_from_slice(&child.chars[..cc]);
            let next_len = cur_len + cc;
            if child.terminal && !child.not_a_word && !child.offensive {
                emit(&buf[..next_len], next_extra, child.freq);
            }
            if child.children_offset != NO_OFFSET
                && next_extra < MAX_COMPLETION_DEPTH
                && (q.len() as i32) < visit_budget
            {
                q.push_back(BfsItem {
                    array_offset: child.children_offset,
                    len: next_len as u8,
                    extra: next_extra as u8,
                    buf,
                });
            }
            visits < visit_budget
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn run_suggest<T: Lexicon>(
    trie: &T,
    prox: &ProximityMap,
    typed: &[u32],
    xs: &[i32],
    ys: &[i32],
    freq_cb: Option<FreqCallback<'_>>,
    context_boost: Option<ContextBoostCallback<'_>>,
    max_results: usize,
) -> Vec<DecoderWord> {
    let n = typed.len();
    if n == 0
        || n >= MAX_WORD_LENGTH
        || trie.root_children_offset() == NO_OFFSET
        || max_results == 0
    {
        return Vec::new();
    }

    let taps = prox.build_taps(typed, xs, ys);
    let max_edits: u8 = if n <= 1 {
        0
    } else if n <= 4 {
        1
    } else {
        2
    };
    let max_penalty = 1.0 + 0.20 * (n as f32);

    let mut layers: Vec<Vec<BeamState>> = vec![Vec::new(); n + 1];
    layers[0].push(BeamState {
        node_offset: NO_OFFSET,
        children_offset: trie.root_children_offset(),
        ..BeamState::default()
    });

    let eval_freq =
        |word: &str, raw_freq: u8| -> u8 { freq_cb.map_or(raw_freq, |cb| cb(word, raw_freq)) };

    for i in 0..n {
        if layers[i].is_empty() {
            continue;
        }
        prune_layer(
            &mut layers[i],
            if i <= 1 { BEAM_WIDTH_FIRST } else { BEAM_WIDTH },
        );

        let can_split_word = |st: &BeamState| -> Option<f32> {
            if st.word_count != 1
                || i == 0
                || !st.is_terminal()
                || st.is_not_a_word()
                || st.is_offensive()
            {
                return None;
            }
            if (st.word_len as usize) + 2 >= MAX_WORD_LENGTH {
                return None;
            }
            if st.word_len == 1
                && st.word[0] != b'a' as u32
                && st.word[0] != b'A' as u32
                && st.word[0] != b'I' as u32
            {
                return None;
            }
            if st.spatial_cost > max_penalty * 0.55 {
                return None;
            }
            let eff = if freq_cb.is_some() {
                eval_freq(&utf8_encode(&st.word[..st.word_len as usize]), st.freq)
            } else {
                st.freq
            };
            if eff < MIN_SPLIT_FREQ {
                return None;
            }
            let short_capped = st.word_len < 4 && st.word[0] != to_lower_latin(st.word[0]);
            if short_capped && eff < MIN_SPLIT_FREQ * 2 {
                return None;
            }
            Some(PRIOR_WEIGHT * word_rarity(eff))
        };

        // Expand space omissions at layer i up front so splits don't flood the beam.
        let base_count = layers[i].len();
        for s_idx in 0..base_count {
            let st = layers[i][s_idx];
            if let Some(first_rarity) = can_split_word(&st) {
                let sc = st.spatial_cost + SPLIT_COST;
                if sc <= max_penalty {
                    let mut split = BeamState {
                        node_offset: NO_OFFSET,
                        children_offset: trie.root_children_offset(),
                        spatial_cost: sc,
                        prev_word_lang_cost: first_rarity,
                        edits: st.edits,
                        prox_count: st.prox_count,
                        word_count: 2,
                        exact_flags: 0,
                        word_len: st.word_len,
                        ..BeamState::default()
                    };
                    let wl = st.word_len as usize;
                    split.word[..wl].copy_from_slice(&st.word[..wl]);
                    split.word[wl] = b' ' as u32;
                    split.word_len += 1;
                    layers[i].push(split);
                }
            }
        }

        let cur_layer = std::mem::take(&mut layers[i]);
        let tap = &taps[i];
        let next_tap = if i + 1 < n { &taps[i + 1] } else { tap };
        layers[i + 1].reserve(cur_layer.len() * 3);

        for st in &cur_layer {
            if st.spatial_cost > max_penalty {
                continue;
            }
            let allow_edits = st.edits < max_edits && st.spatial_cost < max_penalty * 0.85;

            // 1. Space substitution: tap[i] landed near the spacebar.
            if tap.has_space_prox && i + 1 < n {
                if let Some(first_rarity) = can_split_word(st) {
                    let sc = st.spatial_cost + 0.6 * SPLIT_COST + 0.4 * SPLIT_COST * tap.dist_space;
                    if sc <= max_penalty {
                        let mut split = BeamState {
                            node_offset: NO_OFFSET,
                            children_offset: trie.root_children_offset(),
                            spatial_cost: sc,
                            prev_word_lang_cost: first_rarity,
                            edits: st.edits,
                            prox_count: st.prox_count,
                            word_count: 2,
                            exact_flags: 0,
                            word_len: st.word_len,
                            ..BeamState::default()
                        };
                        let wl = st.word_len as usize;
                        split.word[..wl].copy_from_slice(&st.word[..wl]);
                        split.word[wl] = b' ' as u32;
                        split.word_len += 1;
                        layers[i + 1].push(split);
                    }
                }
            }

            // 2. Insertion (extra typed character tap[i]).
            if allow_edits && n >= 2 && (i > 0 || st.word_count == 1) {
                let is_repeat_tap =
                    i > 0 && tap.primary_base != 0 && tap.primary_base == taps[i - 1].primary_base;
                let ins_cost = if is_repeat_tap {
                    0.75 * INSERT_COST
                } else {
                    INSERT_COST
                };
                if st.spatial_cost + ins_cost <= max_penalty {
                    let mut ins = *st;
                    ins.spatial_cost += ins_cost;
                    ins.edits += 1;
                    ins.exact_flags &= !1u8;
                    layers[i + 1].push(ins);
                }
            }

            // 3. Normal match / proximity / substitution + omissions + transpositions from trie children.
            let can_transpose = (i + 1 < n) && allow_edits && st.word_count == 1;

            visit_next_char(trie, st, |ch, from_edge, child_ptr| {
                let mut multi_upper_cost = 0.0f32;
                if st.word_count > 1
                    && st.word_len > 0
                    && st.word[(st.word_len - 1) as usize] == b' ' as u32
                    && ch != to_lower_latin(ch)
                {
                    multi_upper_cost = 0.3 * SPLIT_COST;
                }
                let make_ch_state = || -> BeamState {
                    if from_edge {
                        advance_mid_edge(st, ch)
                    } else {
                        advance_child_node(st, child_ptr.unwrap())
                    }
                };

                // 3a. Direct match / proximity / spelling confusion / substitution against tap[i].
                if let Some((add_cost, is_prox, is_edit, next_exact)) =
                    score_char_step(tap, n, max_edits, allow_edits && st.word_count == 1, st, ch)
                {
                    let total = st.spatial_cost + add_cost + multi_upper_cost;
                    if total <= max_penalty {
                        let mut ns = make_ch_state();
                        ns.spatial_cost = total;
                        ns.exact_flags = next_exact;
                        if is_prox {
                            ns.prox_count += 1;
                        }
                        if is_edit {
                            ns.edits += 1;
                        }
                        layers[i + 1].push(ns);
                    }
                }

                // 3b. Omission: trie char `ch` omitted before tap[i].
                let intentional = is_intentional_omission_char(ch) && i > 0;
                let ch_base = base_ascii_letter(ch);
                let regular_omit = allow_edits
                    && st.word_count == 1
                    && !intentional
                    && ch_base != 0
                    && ch_base != tap.primary_base
                    && (st.word_len as usize) < MAX_WORD_LENGTH - 1;
                if intentional || regular_omit {
                    let omit_cost = if intentional {
                        0.2 * OMIT_COST
                    } else if st.word_len > 0
                        && to_base_lower(st.word[(st.word_len - 1) as usize]) == to_base_lower(ch)
                    {
                        0.5 * OMIT_COST
                    } else {
                        OMIT_COST
                    };
                    if st.spatial_cost + omit_cost + multi_upper_cost <= max_penalty {
                        let ch_st = make_ch_state();
                        visit_next_char(trie, &ch_st, |gc, gc_edge, gc_ptr| {
                            let gc_base = base_ascii_letter(gc);
                            let gc_exact = (tap.primary_base != 0 && gc_base == tap.primary_base)
                                || (tap.primary_base == 0 && gc == tap.primary_code);
                            let gc_prox = !gc_exact
                                && gc_base.is_ascii_lowercase()
                                && (tap.prox_mask & (1u32 << (gc_base - b'a'))) != 0;
                            if !gc_exact && !gc_prox {
                                return;
                            }
                            let mut step_cost = if gc_base.is_ascii_lowercase() {
                                TOUCH_WEIGHT * tap.dist[(gc_base - b'a') as usize]
                            } else {
                                0.0
                            };
                            if gc_prox {
                                step_cost += SLIP_COST;
                            }
                            let total = st.spatial_cost + omit_cost + step_cost + multi_upper_cost;
                            if total <= max_penalty {
                                let mut ns = if gc_edge {
                                    advance_mid_edge(&ch_st, gc)
                                } else {
                                    advance_child_node(&ch_st, gc_ptr.unwrap())
                                };
                                ns.spatial_cost = total;
                                ns.exact_flags = 0;
                                if !intentional {
                                    ns.edits += 1;
                                }
                                if gc_prox {
                                    ns.prox_count += 1;
                                }
                                layers[i + 1].push(ns);
                            }
                        });
                    }
                }

                // 3c. Adjacent transposition: ch matches tap[i+1] and next trie char gc matches tap[i].
                if can_transpose && ch_base != 0 && ch_base != tap.primary_base {
                    let ch_matches_next = ch_base == next_tap.primary_base
                        || (ch_base.is_ascii_lowercase()
                            && (next_tap.prox_mask & (1u32 << (ch_base - b'a'))) != 0);
                    if ch_matches_next {
                        let d1 = if ch_base.is_ascii_lowercase() {
                            next_tap.dist[(ch_base - b'a') as usize]
                        } else {
                            0.0
                        };
                        if st.spatial_cost + TRANSPOSE_COST + TOUCH_WEIGHT * d1 <= max_penalty {
                            let ch_st = make_ch_state();
                            visit_next_char(trie, &ch_st, |gc, gc_edge, gc_ptr| {
                                let gc_base = base_ascii_letter(gc);
                                if gc_base == 0 {
                                    return;
                                }
                                let gc_matches_cur = gc_base == tap.primary_base
                                    || (gc_base.is_ascii_lowercase()
                                        && (tap.prox_mask & (1u32 << (gc_base - b'a'))) != 0);
                                if !gc_matches_cur {
                                    return;
                                }
                                let d2 = if gc_base.is_ascii_lowercase() {
                                    tap.dist[(gc_base - b'a') as usize]
                                } else {
                                    0.0
                                };
                                let total = st.spatial_cost
                                    + TRANSPOSE_COST
                                    + TOUCH_WEIGHT * (d1 + d2)
                                    + multi_upper_cost;
                                if total <= max_penalty {
                                    let mut ns = if gc_edge {
                                        advance_mid_edge(&ch_st, gc)
                                    } else {
                                        advance_child_node(&ch_st, gc_ptr.unwrap())
                                    };
                                    ns.spatial_cost = total;
                                    ns.edits += 1;
                                    ns.exact_flags = 0;
                                    layers[i + 2].push(ns);
                                }
                            });
                        }
                    }
                }
            });
        }
    }

    let mut final_layer = std::mem::take(&mut layers[n]);
    prune_layer(&mut final_layer, BEAM_WIDTH);

    let mut results = Vec::with_capacity(max_results * 2);
    let mut sc_buf: Vec<ShortcutTarget> = Vec::new();

    for st in &final_layer {
        if !st.is_terminal() || st.is_offensive() {
            continue;
        }
        let word_str = utf8_encode(&st.word[..st.word_len as usize]);
        let eff_freq = if st.word_count > 1 {
            let word2 = st.word[..st.word_len as usize]
                .iter()
                .rposition(|&c| c == b' ' as u32)
                .map(|sp| &st.word[sp + 1..st.word_len as usize])
                .unwrap_or(&[]);
            if word2.is_empty() {
                continue;
            }
            if word2.len() == 1 && word2[0] != b'a' as u32 && word2[0] != b'I' as u32 {
                continue;
            }
            let w2_freq = if freq_cb.is_some() {
                eval_freq(&utf8_encode(word2), st.freq)
            } else {
                st.freq
            };
            if w2_freq < MIN_SPLIT_FREQ {
                continue;
            }
            let w2_short_capped = word2.len() < 4 && word2[0] != to_lower_latin(word2[0]);
            if w2_short_capped && w2_freq < MIN_SPLIT_FREQ * 2 {
                continue;
            }
            w2_freq
        } else {
            eval_freq(&word_str, st.freq)
        };
        let boost = if st.word_count == 1 {
            context_boost.map_or(0.0, |cb| cb(&word_str))
        } else {
            0.0
        };

        if !st.is_not_a_word() {
            let score = score_candidate(st, n, eff_freq, false, boost);
            push_result(
                &mut results,
                DecoderWord {
                    word: word_str,
                    score,
                    kind: CandidateKind::Word,
                    appropriate_for_autocorrect: true,
                },
                max_results,
            );
        }

        if st.shortcuts_offset != NO_OFFSET && st.word_count == 1 {
            sc_buf.clear();
            trie.read_shortcuts(st.shortcuts_offset, &mut sc_buf);
            let exact_shortcut = st.is_exact_base() && st.edits == 0 && st.prox_count == 0;
            for sc in &sc_buf {
                if sc.word.is_empty() {
                    continue;
                }
                if sc.is_whitelist() {
                    if exact_shortcut {
                        push_result(
                            &mut results,
                            DecoderWord {
                                word: sc.word.clone(),
                                score: WHITELIST_SCORE,
                                kind: CandidateKind::Whitelist,
                                appropriate_for_autocorrect: true,
                            },
                            max_results,
                        );
                    } else if st.spatial_cost <= 0.75 {
                        let sc_score = score_candidate(st, n, eff_freq.max(180), false, 0.0);
                        push_result(
                            &mut results,
                            DecoderWord {
                                word: sc.word.clone(),
                                score: sc_score,
                                kind: CandidateKind::Word,
                                appropriate_for_autocorrect: true,
                            },
                            max_results,
                        );
                    }
                } else {
                    let base_score = score_candidate(st, n, eff_freq.max(200), false, 0.0);
                    let sc_score = if exact_shortcut {
                        base_score + 500_000
                    } else {
                        base_score + 150_000
                    };
                    push_result(
                        &mut results,
                        DecoderWord {
                            word: sc.word.clone(),
                            score: sc_score,
                            kind: CandidateKind::Shortcut,
                            appropriate_for_autocorrect: false,
                        },
                        max_results,
                    );
                }
            }
        }
    }

    // Phase A: dedicated exact-prefix completion BFS.
    let mut fuzzy_seeds: Vec<&BeamState> = Vec::new();
    for st in &final_layer {
        if st.word_count != 1 || (st.is_at_node_end() && st.children_offset == NO_OFFSET) {
            continue;
        }
        if st.is_exact_base() && st.edits == 0 && st.prox_count == 0 {
            let budget = if n <= 1 {
                MAX_EXACT_COMPLETION_VISITS_LEN1
            } else {
                MAX_EXACT_COMPLETION_VISITS
            };
            collect_exact_completions(
                trie,
                st,
                n,
                freq_cb,
                context_boost,
                budget,
                &mut results,
                max_results,
            );
        } else {
            fuzzy_seeds.push(st);
        }
    }

    // Phase B: bounded BFS for typo/proximity prefix completions.
    if !fuzzy_seeds.is_empty() {
        fuzzy_seeds.sort_unstable_by(|a, b| asc_f32(a.spatial_cost, b.spatial_cost));
        fuzzy_seeds.truncate(FUZZY_COMPLETION_SEEDS);

        let mut q: VecDeque<(BeamState, i32)> = VecDeque::new();
        for &s in &fuzzy_seeds {
            q.push_back((*s, 0));
        }

        let mut visits = 0i32;
        while visits < MAX_FUZZY_COMPLETION_VISITS {
            let Some((cur_st, extra_depth)) = q.pop_front() else {
                break;
            };
            if extra_depth >= 6 {
                continue;
            }
            visit_next_char(trie, &cur_st, |ch, from_edge, child_ptr| {
                if visits >= MAX_FUZZY_COMPLETION_VISITS {
                    return;
                }
                visits += 1;
                let mut next = if from_edge {
                    advance_mid_edge(&cur_st, ch)
                } else {
                    advance_child_node(&cur_st, child_ptr.unwrap())
                };
                next.spatial_cost += if extra_depth == 0 {
                    COMPLETE_COST
                } else {
                    0.01
                };
                next.exact_flags = 0;
                if next.spatial_cost > max_penalty + 0.55 {
                    return;
                }
                if next.is_terminal() && !next.is_not_a_word() && !next.is_offensive() {
                    let word_str = utf8_encode(&next.word[..next.word_len as usize]);
                    let eff_freq = eval_freq(&word_str, next.freq);
                    let boost = context_boost.map_or(0.0, |cb| cb(&word_str));
                    let score = score_candidate(&next, n, eff_freq, true, boost);
                    push_result(
                        &mut results,
                        DecoderWord {
                            word: word_str,
                            score,
                            kind: CandidateKind::Word,
                            appropriate_for_autocorrect: extra_depth == 0,
                        },
                        max_results,
                    );
                }
                if (!next.is_at_node_end() || next.children_offset != NO_OFFSET)
                    && (q.len() as i32) < MAX_FUZZY_COMPLETION_VISITS
                {
                    q.push_back((next, extra_depth + 1));
                }
            });
        }
    }

    results.sort_unstable_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.word.len().cmp(&b.word.len()))
            .then_with(|| a.word.cmp(&b.word))
    });
    results.truncate(max_results);
    results
}

// --- 9-Key (T9) Trie Search ---

#[derive(Clone, Copy)]
struct T9Node {
    node_offset: u32,
    children_offset: u32,
    shortcuts_offset: u32,
    edge_pos: u8,
    char_count: u8,
    freq: u8,
    flags: u8,
    word_len: u8,
    word: [u32; MAX_WORD_LENGTH],
}

impl Default for T9Node {
    fn default() -> Self {
        Self {
            node_offset: NO_OFFSET,
            children_offset: NO_OFFSET,
            shortcuts_offset: NO_OFFSET,
            edge_pos: 0,
            char_count: 0,
            freq: 0,
            flags: 0,
            word_len: 0,
            word: [0; MAX_WORD_LENGTH],
        }
    }
}

impl T9Node {
    #[inline]
    fn is_at_node_end(&self) -> bool {
        self.char_count == 0 || self.edge_pos + 1 >= self.char_count
    }
    #[inline]
    fn is_terminal(&self) -> bool {
        (self.flags & 1) != 0 && self.is_at_node_end()
    }
    #[inline]
    fn is_not_a_word(&self) -> bool {
        (self.flags & 2) != 0
    }
    #[inline]
    fn is_offensive(&self) -> bool {
        (self.flags & 4) != 0
    }
}

fn step_t9_one_char<T: Lexicon, F: FnMut(&T9Node, u32)>(trie: &T, st: &T9Node, mut f: F) {
    if (st.word_len as usize) >= MAX_WORD_LENGTH {
        return;
    }
    if !st.is_at_node_end() {
        let mut nv = NodeView::default();
        if !trie.read_node(st.node_offset, &mut nv) {
            return;
        }
        let next_pos = st.edge_pos + 1;
        if next_pos >= nv.char_count {
            return;
        }
        let mut next = *st;
        next.edge_pos = next_pos;
        let ch = nv.chars[next_pos as usize];
        let wl = next.word_len as usize;
        next.word[wl] = ch;
        next.word_len += 1;
        f(&next, ch);
        return;
    }
    if st.children_offset == NO_OFFSET {
        return;
    }
    trie.for_each_child(st.children_offset, |child| {
        if child.char_count == 0 {
            return true;
        }
        let mut next = *st;
        next.node_offset = child.node_offset;
        next.children_offset = child.children_offset;
        next.shortcuts_offset = child.shortcuts_offset;
        next.edge_pos = 0;
        next.char_count = child.char_count;
        next.freq = child.freq;
        next.flags = pack_node_flags(child);
        let ch = child.chars[0];
        let wl = next.word_len as usize;
        next.word[wl] = ch;
        next.word_len += 1;
        f(&next, ch);
        true
    });
}

fn run_t9_suggest<T: Lexicon>(
    trie: &T,
    steps: &[T9Step],
    is_user_lexicon: bool,
    freq_cb: Option<FreqCallback<'_>>,
    best_prefix_out: Option<&mut String>,
) -> Vec<T9Candidate> {
    if steps.is_empty() || trie.root_children_offset() == NO_OFFSET {
        return Vec::new();
    }
    const MAX_FRONTIER: usize = 512;
    const MAX_T9_COMPLETION_VISITS: i32 = 400;
    const MAX_EXTRA_DEPTH: i32 = 8;

    let eval_freq = |word: &str, raw_freq: u8| -> i32 {
        freq_cb.map_or(raw_freq as i32, |cb| cb(word, raw_freq) as i32)
    };

    let mut frontier = vec![T9Node {
        children_offset: trie.root_children_offset(),
        ..T9Node::default()
    }];

    let mut matched_depth = 0usize;
    for (idx, step) in steps.iter().enumerate() {
        let mut next = Vec::new();
        for node in &frontier {
            step_t9_one_char(trie, node, |ch_node, cp| {
                if t9_step_matches(step, cp) {
                    if next.len() < MAX_FRONTIER {
                        next.push(*ch_node);
                    }
                } else if idx > 0 && step.literal == 0 && cp == b'\'' as u32 {
                    step_t9_one_char(trie, ch_node, |gc_node, gc| {
                        if t9_step_matches(step, gc) && next.len() < MAX_FRONTIER {
                            next.push(*gc_node);
                        }
                    });
                }
            });
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
        matched_depth = idx + 1;
    }

    if matched_depth < steps.len() {
        if let Some(best_out) = best_prefix_out {
            if matched_depth > 0 && !frontier.is_empty() && matched_depth > t9_step_count(best_out)
            {
                let mut best_prob = -1i32;
                let first = &frontier[0];
                let mut best = utf8_encode(&first.word[..first.word_len as usize]);
                for node in &frontier {
                    if !node.is_terminal() || node.is_not_a_word() || node.is_offensive() {
                        continue;
                    }
                    let w = utf8_encode(&node.word[..node.word_len as usize]);
                    let prob = eval_freq(&w, node.freq);
                    if prob > best_prob {
                        best_prob = prob;
                        best = w;
                    }
                }
                *best_out = best;
            }
        }
        return Vec::new();
    }

    let mut exact: Vec<T9Candidate> = Vec::new();
    let mut completions: Vec<T9Candidate> = Vec::new();
    let mut sc_buf: Vec<ShortcutTarget> = Vec::new();

    for node in &frontier {
        if !node.is_terminal() || node.is_offensive() {
            continue;
        }
        let w = utf8_encode(&node.word[..node.word_len as usize]);
        let prob = eval_freq(&w, node.freq);
        if !node.is_not_a_word() {
            exact.push(T9Candidate {
                word: w,
                prob,
                exact: true,
                from_user: is_user_lexicon,
                from_main: !is_user_lexicon,
                shortcut: false,
            });
        }
        if node.shortcuts_offset != NO_OFFSET {
            sc_buf.clear();
            trie.read_shortcuts(node.shortcuts_offset, &mut sc_buf);
            for sc in &sc_buf {
                if sc.word.is_empty() {
                    continue;
                }
                let sc_prob = if !node.is_not_a_word() { prob } else { 160 };
                exact.push(T9Candidate {
                    word: sc.word.clone(),
                    prob: sc_prob,
                    exact: true,
                    from_user: is_user_lexicon,
                    from_main: !is_user_lexicon,
                    shortcut: is_user_lexicon,
                });
            }
        }
    }

    let mut q: VecDeque<(T9Node, i32)> = VecDeque::new();
    for &node in &frontier {
        if !node.is_at_node_end() || node.children_offset != NO_OFFSET {
            q.push_back((node, 0));
        }
    }
    let mut visits = 0i32;
    while visits < MAX_T9_COMPLETION_VISITS {
        let Some((cur, depth)) = q.pop_front() else {
            break;
        };
        if depth >= MAX_EXTRA_DEPTH {
            continue;
        }
        step_t9_one_char(trie, &cur, |ch_node, _| {
            if visits >= MAX_T9_COMPLETION_VISITS {
                return;
            }
            visits += 1;
            if ch_node.is_terminal() && !ch_node.is_not_a_word() && !ch_node.is_offensive() {
                let w = utf8_encode(&ch_node.word[..ch_node.word_len as usize]);
                let prob = eval_freq(&w, ch_node.freq);
                completions.push(T9Candidate {
                    word: w,
                    prob,
                    exact: false,
                    from_user: is_user_lexicon,
                    from_main: !is_user_lexicon,
                    shortcut: false,
                });
            }
            if (!ch_node.is_at_node_end() || ch_node.children_offset != NO_OFFSET)
                && (q.len() as i32) < MAX_T9_COMPLETION_VISITS
            {
                q.push_back((*ch_node, depth + 1));
            }
        });
    }

    completions.sort_by_key(|c| std::cmp::Reverse(c.prob));
    completions.truncate(MAX_RESULTS);
    exact.extend(completions);
    exact
}

// --- Edit Distance & Normalized Score ---

/// Damerau-Levenshtein edit distance over base-lowercase code points.
pub fn damerau_levenshtein(a: &[u32], b: &[u32]) -> i32 {
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return m as i32;
    }
    if m == 0 {
        return n as i32;
    }

    let mut la = [0u32; MAX_WORD_LENGTH];
    let mut lb = [0u32; MAX_WORD_LENGTH];
    let nn = n.min(MAX_WORD_LENGTH);
    let mm = m.min(MAX_WORD_LENGTH);
    for i in 0..nn {
        la[i] = to_base_lower(a[i]);
    }
    for j in 0..mm {
        lb[j] = to_base_lower(b[j]);
    }

    let mut dp = [0i32; (MAX_WORD_LENGTH + 1) * (MAX_WORD_LENGTH + 1)];
    let stride = mm + 1;
    for i in 0..=nn {
        dp[i * stride] = i as i32;
    }
    for (j, slot) in dp.iter_mut().enumerate().take(mm + 1) {
        *slot = j as i32;
    }

    for i in 1..=nn {
        for j in 1..=mm {
            let cost = i32::from(la[i - 1] != lb[j - 1]);
            let mut best = (dp[(i - 1) * stride + j] + 1)
                .min(dp[i * stride + (j - 1)] + 1)
                .min(dp[(i - 1) * stride + (j - 1)] + cost);
            if i > 1 && j > 1 && la[i - 1] == lb[j - 2] && la[i - 2] == lb[j - 1] {
                best = best.min(dp[(i - 2) * stride + (j - 2)] + cost);
            }
            dp[i * stride + j] = best;
        }
    }
    dp[nn * stride + mm]
}

/// Normalized decoder score (compatible with `sebtype_lm::decide()` and non-LM autocorrect threshold).
pub fn normalized_score(typed: &[u32], word: &str, score: i32) -> f32 {
    if typed.is_empty() || word.is_empty() || score <= 0 {
        return 0.0;
    }
    if score >= WHITELIST_SCORE / 2 {
        return score as f32 / SCORE_SCALE as f32;
    }
    let after = utf8_decode(word);
    if after.is_empty() {
        return 0.0;
    }
    let max_len = typed.len().max(after.len());
    let dist = damerau_levenshtein(typed, &after);
    if dist >= max_len as i32 {
        return 0.0;
    }
    let edit_decay = (-EDIT_DECAY * (dist as f32) / (max_len as f32)).exp();
    (score as f32 / SCORE_SCALE as f32) * edit_decay
}

// --- T9 Helpers ---

pub const fn t9_digit(c: u32) -> u8 {
    let b = base_ascii_letter(c);
    if b == 0 {
        return 0;
    }
    const MAP: [u8; 26] = *b"22233344455566677778889999";
    MAP[(b - b'a') as usize]
}

pub const fn t9_letters(digit: u8) -> &'static str {
    match digit {
        b'2' => "abc",
        b'3' => "def",
        b'4' => "ghi",
        b'5' => "jkl",
        b'6' => "mno",
        b'7' => "pqrs",
        b'8' => "tuv",
        b'9' => "wxyz",
        _ => "",
    }
}

pub const fn t9_step_matches(step: &T9Step, cp: u32) -> bool {
    if step.literal != 0 {
        if step.literal == b'\'' as u32 {
            return cp == b'\'' as u32 || cp == 0x2019;
        }
        return to_lower_latin(cp) == step.literal
            || (base_ascii_letter(cp) as u32) == step.literal;
    }
    step.digit != 0 && t9_digit(cp) == step.digit
}

pub fn t9_step_count(s: &str) -> usize {
    s.chars()
        .filter(|&ch| ch != '\'' && ch != '\u{2019}')
        .count()
}

// --- Public Entry Points ---

pub fn suggest_en_dict(
    dict: &EnDict,
    prox: &ProximityMap,
    typed: &[u32],
    xs: &[i32],
    ys: &[i32],
    max_results: usize,
    context_boost: Option<ContextBoostCallback<'_>>,
) -> Vec<DecoderWord> {
    run_suggest(dict, prox, typed, xs, ys, None, context_boost, max_results)
}

pub fn suggest_memory_trie(
    trie: &MemoryTrie,
    prox: &ProximityMap,
    typed: &[u32],
    xs: &[i32],
    ys: &[i32],
    freq_cb: Option<FreqCallback<'_>>,
    max_results: usize,
) -> Vec<DecoderWord> {
    run_suggest(trie, prox, typed, xs, ys, freq_cb, None, max_results)
}

pub fn t9_suggest_en_dict(
    dict: &EnDict,
    steps: &[T9Step],
    best_prefix_out: Option<&mut String>,
) -> Vec<T9Candidate> {
    run_t9_suggest(dict, steps, false, None, best_prefix_out)
}

pub fn t9_suggest_memory_trie(
    trie: &MemoryTrie,
    steps: &[T9Step],
    freq_cb: Option<FreqCallback<'_>>,
    best_prefix_out: Option<&mut String>,
) -> Vec<T9Candidate> {
    run_t9_suggest(trie, steps, true, freq_cb, best_prefix_out)
}
