//! Japanese kana-to-kanji lattice, POS Viterbi and A* N-best search, bunsetsu segmentation,
//! prefix prediction, and typo recovery. Zero external dependencies. Apache-2.0, SebType.

mod build;
mod predict;
mod segments;
mod viterbi;

use std::cmp::Ordering;
use std::sync::Arc;

use crate::dict::{char_to_kana_id, next_codepoint, JaDict, TRIE_LEAF_BIT};
use crate::store::POS_NOUN;

pub(super) const INF_COST: i32 = 1_000_000_000;
pub(super) const BEAM_PER_POS: usize = 32;
pub(super) const MAX_POSTINGS_PER_SPAN: usize = 20;
pub(super) const EXACT_KATA_MAX_WORD_COST: i32 = 5800;

/// Preceding committed word context seeded at lattice position 0 (defaults to BOS).
#[derive(Clone, Copy, Debug)]
pub struct PrevContext<'a> {
    pub rid: u16,
    pub entry_id: u32,
    pub surface: &'a str,
}

impl Default for PrevContext<'_> {
    fn default() -> Self {
        Self {
            rid: 0,
            entry_id: u32::MAX,
            surface: "",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JaCandidate {
    pub text: String,
    pub reading: String,
    pub description: String,
    pub cost: i32,
    pub entry_id: u32,
    pub lid: u16,
    pub rid: u16,
    pub cursor_offset: i8,
    pub learned: bool,
    pub my_word: bool,
    pub from_history: bool,
}

impl Default for JaCandidate {
    fn default() -> Self {
        Self {
            text: String::new(),
            reading: String::new(),
            description: String::new(),
            cost: 0,
            entry_id: u32::MAX,
            lid: 0,
            rid: 0,
            cursor_offset: 0,
            learned: false,
            my_word: false,
            from_history: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BunsetsuSegment {
    pub start_char: usize,
    pub end_char: usize,
    pub reading: String,
    pub raw: String,
    pub surface: String,
    pub entry_id: u32,
    pub lid: u16,
    pub rid: u16,
    pub cost: i32,
    pub selected_index: i32,
    pub candidates: Vec<JaCandidate>,
    pub candidates_built: bool,
}

impl Default for BunsetsuSegment {
    fn default() -> Self {
        Self {
            start_char: 0,
            end_char: 0,
            reading: String::new(),
            raw: String::new(),
            surface: String::new(),
            entry_id: u32::MAX,
            lid: 0,
            rid: 0,
            cost: 0,
            selected_index: 0,
            candidates: Vec::new(),
            candidates_built: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConversionResult {
    pub segments: Vec<BunsetsuSegment>,
    pub total_cost: i32,
    pub learned: bool,
    pub my_word: bool,
    pub has_fallback: bool,
}

#[derive(Clone)]
pub(super) struct LatticeNode {
    pub(super) start: u16,
    pub(super) end: u16,
    pub(super) entry_id: u32,
    pub(super) lid: u16,
    pub(super) rid: u16,
    pub(super) word_cost: i32,
    pub(super) surface: String,
    pub(super) learned: bool,
    pub(super) my_word: bool,
    pub(super) is_fallback: bool,
}

impl Default for LatticeNode {
    fn default() -> Self {
        Self {
            start: 0,
            end: 0,
            entry_id: u32::MAX,
            lid: 1,
            rid: 1,
            word_cost: 6000,
            surface: String::new(),
            learned: false,
            my_word: false,
            is_fallback: false,
        }
    }
}

pub(super) struct SpanSlice {
    pub(super) char_off: Vec<usize>,
    pub(super) kana_ids: Vec<u8>,
    pub(super) cps: Vec<u32>,
    pub(super) m: usize,
}

pub(super) struct ViterbiPath {
    pub(super) nodes: Vec<LatticeNode>,
    pub(super) total_cost: i32,
}

impl Default for ViterbiPath {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            total_cost: INF_COST,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct AStarItem {
    pub(super) f_cost: i32,
    pub(super) g_cost: i32,
    pub(super) pos: u16,
    pub(super) node_idx: u16,
    pub(super) parent_item: Option<usize>,
}

impl Ord for AStarItem {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse ordering so `BinaryHeap` acts as a min-heap ordered by `f_cost`.
        other.f_cost.cmp(&self.f_cost)
    }
}

impl PartialOrd for AStarItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub(super) fn ends_with_kanji(s: &str) -> bool {
    if s.len() < 3 {
        return false;
    }
    let Some(ch) = s.chars().next_back() else {
        return false;
    };
    let cp = ch as u32;
    (0x4E00..=0x9FFF).contains(&cp) || (0x3400..=0x4DBF).contains(&cp)
}

/// Japanese kana-to-kanji lattice builder and decoder.
pub struct JaLattice {
    dict: Option<Arc<JaDict>>,
    touch: bool,
    noun_pos: u16,
    num_pos: u16,
    alpha_pos: u16,
}

impl Default for JaLattice {
    fn default() -> Self {
        Self {
            dict: None,
            touch: false,
            noun_pos: 1,
            num_pos: 1,
            alpha_pos: 1,
        }
    }
}

impl JaLattice {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn init(&mut self, dict: Option<Arc<JaDict>>, touch: bool) {
        self.dict = dict;
        self.touch = touch;
        if let Some(ref d) = self.dict {
            if d.valid() {
                self.noun_pos = d.lookup_user_pos(POS_NOUN).lid;
                self.num_pos = d.lookup_user_pos(12).lid;
                self.alpha_pos = d.lookup_user_pos(13).lid;
                return;
            }
        }
        self.noun_pos = 1;
        self.num_pos = 1;
        self.alpha_pos = 1;
    }

    pub fn set_touch(&mut self, touch: bool) {
        self.touch = touch;
    }

    pub(super) fn valid_dict(&self) -> Option<&JaDict> {
        self.dict.as_deref().filter(|d| d.valid())
    }

    pub(super) fn exact_kata_cost_cap(&self) -> i32 {
        let noun_conn = self
            .valid_dict()
            .map_or(0, |d| d.conn_cost(0, self.noun_pos) + d.conn_cost(self.noun_pos, 0));
        noun_conn + EXACT_KATA_MAX_WORD_COST
    }

    pub(super) fn walk_trie(&self, sl: &SpanSlice) -> Option<u32> {
        let dict = self.valid_dict()?;
        if sl.m == 0 {
            return None;
        }
        let mut cur = 0u32;
        for &kid in &sl.kana_ids {
            if kid == 0 || (cur & TRIE_LEAF_BIT) != 0 {
                return None;
            }
            cur = dict.trie_step(cur, kid)?;
        }
        Some(cur)
    }

    pub(super) fn slice_reading(reading: &str) -> SpanSlice {
        let mut char_off = Vec::with_capacity(reading.len() / 2 + 2);
        let mut kana_ids = Vec::with_capacity(reading.len() / 2 + 1);
        let mut cps = Vec::with_capacity(reading.len() / 2 + 1);
        char_off.push(0);
        let mut pos = 0usize;
        while pos < reading.len() {
            let cp = next_codepoint(reading, &mut pos);
            cps.push(cp);
            kana_ids.push(char_to_kana_id(cp));
            char_off.push(pos);
        }
        let m = cps.len();
        SpanSlice {
            char_off,
            kana_ids,
            cps,
            m,
        }
    }
}
