// SebType core: Chinese Pinyin parser, fuzzy/typo matcher, word lattice, and Viterbi+A* decoder. Apache-2.0, SebType.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use sebtype_core::fuzzy;

use crate::dict::{
    initial_id_of, is_han, pack_abbr_key, posting_reading_penalty, posting_word_id,
    to_nine_key_digits, PinyinDict, TRIE_LEAF_BIT,
};
use crate::store::UserStore;

const FUZZY_COST: f32 = 2.75;
const PARTIAL_LAST_COST: f32 = 0.25;
const ABBR_PENALTY: f32 = 2.8;
const NINE_KEY_ABBR2_PENALTY: f32 = 2.5;
const NINE_KEY_ABBR3_PENALTY: f32 = 4.8;
const NINE_KEY_ABBR4_PENALTY: f32 = 6.5;
const WORD_PENALTY: f32 = 1.5;
const BACKOFF_PENALTY: f32 = 1.8;
const SINGLE_CHAR_BACKOFF_PENALTY: f32 = 2.0;
// Calibrated boundary weight for cross-word preceding-context bigrams at pos=start0 (#815).
const CONTEXT_BIGRAM_WEIGHT: f32 = 0.65;
const CONTEXT_BIGRAM_MAX_BONUS: f32 = 4.0;
const PASSTHROUGH_PENALTY: f32 = 25.0;
const CN_EN_HYBRID_COST: f32 = 13.0;
const CN_EN_ASCII_COST: f32 = 18.0;
const CURATED_LATN_MIN_SCORE: f32 = -2.5;
const LEARNED_BONUS: f32 = 9.0;
const MY_WORD_BONUS: f32 = 11.0;
const USER_WORD_BONUS: f32 = 2.5;
const SUB_SPAN_LEARNED_BASE: f32 = 0.8;
const SUB_SPAN_MY_WORD_BONUS: f32 = 2.0;
const SUB_SPAN_USER_WORD_BONUS: f32 = 0.5;
const MID_ABBR_SPLIT_EXTRA: f32 = 3.5;
const BEAM_WIDTH: usize = 12;
const MAX_WORD_SYLS: u8 = 8;
const MAX_SINGLE_POSTINGS: usize = 12;
const MAX_MULTI_POSTINGS: usize = 8;
const MAX_FULL_BEST: usize = 24;
const MAX_NINE_KEY_FULL_BEST: usize = 10;
const HEAD_FULL_MULTI_WORDS: usize = 6;
const COMMON_SINGLE_CHAR_FLOOR: f32 = -15.0;
const SYNTHETIC_VS_WORD_MARGIN: f32 = 2.8;
const WORD_OVER_SYNTHETIC_MARGIN: f32 = 1.0;
const ONE_TWO_TAIL_WINDOW: f32 = 4.0;
const NINE_KEY_SINGLE_POSTINGS: usize = 8;
const NINE_KEY_MULTI_POSTINGS: usize = 6;
const MAX_NINE_KEY_TRIE_EXPANSIONS: usize = 384;
const MAX_NINE_KEY_USER_EXPANSIONS: usize = 256;
const MAX_NINE_KEY_ABBR_EXPANSIONS: usize = 256;
const MAX_NINE_KEY_ABBR_LOOKUPS: usize = 512;
const MAX_NINE_KEY_ARCS_PER_POS: usize = 64;
const MAX_NINE_KEY_ARCS_PER_END: usize = 8;
const MAX_NINE_KEY_SIDEBAR: usize = 32;

const ARC_EXACT: u8 = 0;
const ARC_FUZZY: u8 = 1;
const ARC_PARTIAL_LAST: u8 = 2;
const ARC_INITIAL: u8 = 3;
const ARC_SLIP: u8 = 4;

const NON_VERB_START: &[char] = &[
    '不', '没', '很', '太', '最', '更', '都', '就', '也', '才', '再', '又', '还', '已', '大', '小',
    '这', '那',
];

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
    /// From `UserStore` learned or My words (#510 pin).
    pub learned: bool,
    /// Pieced together from >1 lattice arcs (#503).
    pub sentence: bool,
    /// Every syllable was exact full pinyin.
    pub exact_full: bool,
    /// Used Pass 2 typo/slip edit.
    pub has_slip: bool,
    /// Fell back to raw ASCII passthrough.
    pub has_passthrough: bool,
    /// Used a backed-off 1-char -> 1-char transition.
    pub has_single_char_backoff: bool,
    /// Final 1-char wordId if preceded by a backoff transition.
    pub backed_off_tail_char_id: u32,
    /// Final 2+-char wordId if preceded by a 1-char word.
    pub single_prev_tail_word_id: u32,
    /// UTF-8 byte length of leading lattice arc's text.
    pub first_word_bytes: u8,
    /// UTF-8 byte length of trailing lattice arc's text.
    pub last_word_bytes: u8,
    /// Syllable count of leading lattice arc.
    pub first_word_syls: u8,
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
        }
    }
}

/// A 9-key syllable or prefix locked via the syllable-prefix sidebar (#739).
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

/// One entry in the 9-key syllable-prefix disambiguation sidebar (#739).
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
struct FuzzyTarget {
    syl_id: u16,
    cost: f32,
}

#[derive(Clone, Copy, Debug)]
struct SlipTarget {
    syl_id: u16,
    cost: f32,
}

#[derive(Clone, Copy, Debug)]
struct SylArc {
    start: u16,
    end: u16,
    next_pos: u16,
    syl_id: u16,
    lo_syl: u16,
    hi_syl: u16,
    init_id: u8,
    cost: f32,
    kind: u8,
    edits: u8,
    locked: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
struct WordArc {
    start: u16,
    end: u16,
    next_pos: u16,
    word_id: u32,
    text: String,
    preedit: String,
    canonical_code: String,
    unigram: f32,
    extra_cost: f32,
    user_bonus: f32,
    syl_count: u8,
    edits: u8,
    _is_word: bool,
    learned: bool,
    exact_full: bool,
    has_passthrough: bool,
    ends_with_sep: bool,
    unlocked_syl_id: u16,
    _unlocked_end: u16,
    _unlocked_next_pos: u16,
    my_word: bool,
    user_commits: i32,
    user_last_time: i64,
    user_weight: i32,
    is_latin: bool,
}

#[derive(Clone, Debug)]
struct NineKeyPartialPrefix {
    text: String,
    _lo_syl: u16,
    _hi_syl: u16,
    best_uni: f32,
}

#[inline]
fn desc_f32(a: f32, b: f32) -> Ordering {
    if a > b {
        Ordering::Less
    } else if b > a {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

fn has_abbrev_token(code: &str) -> bool {
    for tok in code.split(' ') {
        if tok.is_empty() {
            continue;
        }
        let b = tok.as_bytes();
        if b.len() == 1 && !matches!(b[0], b'a' | b'e' | b'o' | b'm' | b'n') {
            return true;
        }
        if matches!(tok, "zh" | "ch" | "sh") {
            return true;
        }
    }
    false
}

#[inline]
fn utf8_cp_count(s: &str) -> usize {
    s.chars().count()
}

fn initial_text_of(iid: u8) -> &'static str {
    const INIT_TEXT: [&str; 27] = [
        "", "a", "b", "c", "ch", "d", "e", "f", "g", "h", "j", "k", "l", "m", "n", "o", "p", "q",
        "r", "s", "sh", "t", "w", "x", "y", "z", "zh",
    ];
    INIT_TEXT.get(iid as usize).copied().unwrap_or("")
}

fn nine_key_single_initials(digit: u8, out: &mut [u8; 4]) -> usize {
    match digit {
        b'2' => {
            out[0] = 1;
            out[1] = 2;
            out[2] = 3;
            3
        }
        b'3' => {
            out[0] = 5;
            out[1] = 6;
            out[2] = 7;
            3
        }
        b'4' => {
            out[0] = 8;
            out[1] = 9;
            2
        }
        b'5' => {
            out[0] = 10;
            out[1] = 11;
            out[2] = 12;
            3
        }
        b'6' => {
            out[0] = 13;
            out[1] = 14;
            out[2] = 15;
            3
        }
        b'7' => {
            out[0] = 16;
            out[1] = 17;
            out[2] = 18;
            out[3] = 19;
            4
        }
        b'8' => {
            out[0] = 21;
            1
        }
        b'9' => {
            out[0] = 22;
            out[1] = 23;
            out[2] = 24;
            out[3] = 25;
            4
        }
        _ => 0,
    }
}

fn nine_key_digraph_initial(d0: u8, d1: u8) -> u8 {
    if d1 != b'4' {
        return 0;
    }
    match d0 {
        b'2' => 4,  // ch
        b'7' => 20, // sh
        b'9' => 26, // zh
        _ => 0,
    }
}

fn expand_abbr_init(iid: u8) -> ([u8; 2], usize) {
    match iid {
        25 => ([25, 26], 2), // z -> z, zh
        3 => ([3, 4], 2),    // c -> c, ch
        19 => ([19, 20], 2), // s -> s, sh
        _ => ([iid, 0], 1),
    }
}

#[inline]
fn skip_quotes(s: &[u8], mut pos: usize) -> usize {
    while pos < s.len() && s[pos] == b'\'' {
        pos += 1;
    }
    pos
}

fn strip_quotes(s: &str) -> String {
    s.chars().filter(|&c| c != '\'').collect()
}

fn join_preedit(prev: &str, prev_sep: bool, next: &str) -> String {
    if prev.is_empty() {
        return next.to_owned();
    }
    let mut out = String::with_capacity(prev.len() + 1 + next.len());
    out.push_str(prev);
    out.push(if prev_sep { '\'' } else { ' ' });
    out.push_str(next);
    out
}

pub struct PinyinLattice {
    dict: Option<Arc<PinyinDict>>,
    touch: bool,
    fuzzy_mask: u16,

    sub_cost: [[f32; 26]; 26],
    near_keys: [Vec<u8>; 26],
    c_omit: f32,
    c_insert: f32,
    c_swap: f32,

    slip_map: HashMap<String, Vec<SlipTarget>>,
    fuzzy_string_map: HashMap<String, Vec<FuzzyTarget>>,
    fuzzy_built: bool,

    syl_best_unigram: Vec<f32>,
    syl_trie_exists: Vec<bool>,
    syl_digits: Vec<String>,
    init_best_unigram: [f32; 27],
    nine_key_exact_map: HashMap<String, Vec<u16>>,
    nine_key_prefix_map: HashMap<String, Vec<u16>>,
    nine_key_partial_prefix_map: HashMap<String, Vec<NineKeyPartialPrefix>>,
    nine_key_fuzzy_map: HashMap<String, Vec<FuzzyTarget>>,
}

impl Default for PinyinLattice {
    fn default() -> Self {
        Self {
            dict: None,
            touch: false,
            fuzzy_mask: 0,
            sub_cost: [[0.0; 26]; 26],
            near_keys: std::array::from_fn(|_| Vec::new()),
            c_omit: 4.4,
            c_insert: 5.5,
            c_swap: 6.0,
            slip_map: HashMap::new(),
            fuzzy_string_map: HashMap::new(),
            fuzzy_built: false,
            syl_best_unigram: Vec::new(),
            syl_trie_exists: Vec::new(),
            syl_digits: Vec::new(),
            init_best_unigram: [-15.0; 27],
            nine_key_exact_map: HashMap::new(),
            nine_key_prefix_map: HashMap::new(),
            nine_key_partial_prefix_map: HashMap::new(),
            nine_key_fuzzy_map: HashMap::new(),
        }
    }
}

impl PinyinLattice {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn init(&mut self, dict: Arc<PinyinDict>, touch: bool) {
        self.dict = Some(dict);
        self.touch = touch;
        self.build_keyboard_model();
        self.build_slip_map();
        self.build_nine_key_map();
        self.build_fuzzy_map();
    }

    pub fn set_touch(&mut self, touch: bool) {
        if self.touch == touch {
            return;
        }
        self.touch = touch;
        self.build_keyboard_model();
        self.build_slip_map();
    }

    pub fn set_fuzzy_mask(&mut self, mask: u16) {
        if self.fuzzy_mask == mask && self.fuzzy_built {
            return;
        }
        self.fuzzy_mask = mask;
        self.build_fuzzy_map();
    }

    #[inline]
    pub fn fuzzy_mask(&self) -> u16 {
        self.fuzzy_mask
    }

    fn dict(&self) -> Option<&PinyinDict> {
        self.dict.as_deref().filter(|d| d.valid())
    }

    fn build_keyboard_model(&mut self) {
        const ROWS: [&[u8]; 3] = [b"qwertyuiop", b"asdfghjkl", b"zxcvbnm"];
        let indent = [
            0.0f32,
            if self.touch { 0.5 } else { 0.25 },
            if self.touch { 1.5 } else { 0.75 },
        ];
        let row_pitch = if self.touch { 160.0f32 / 108.0 } else { 1.0 };
        let r_sub = if self.touch { 0.021f32 } else { 0.0165 };
        let r_omit = if self.touch { 0.0125f32 } else { 0.008 };
        let r_ins = if self.touch { 0.0042f32 } else { 0.0067 };
        let r_swap = if self.touch { 0.0024f32 } else { 0.002 };

        self.c_omit = -r_omit.ln();
        self.c_insert = -r_ins.ln();
        self.c_swap = -r_swap.ln();
        let c_sub = -r_sub.ln();

        let mut pos = [(0.0f32, 0.0f32); 26];
        for (r, row) in ROWS.iter().enumerate() {
            for (i, &ch) in row.iter().enumerate() {
                pos[(ch - b'a') as usize] = (indent[r] + i as f32, (r as f32) * row_pitch);
            }
        }

        for a in 0..26 {
            self.near_keys[a].clear();
            let mut w = [0.0f32; 26];
            let mut total = 0.0f32;
            let mut ranked: Vec<(f32, u8)> = Vec::new();
            for b in 0..26 {
                if a == b {
                    continue;
                }
                let dx = pos[a].0 - pos[b].0;
                let dy = pos[a].1 - pos[b].1;
                let d2 = dx * dx + dy * dy;
                if self.touch {
                    w[b] = (-d2 / (2.0 * 0.55 * 0.55)).exp() + 1e-4;
                    if d2 <= 1.85 * 1.85 {
                        ranked.push((d2, b as u8));
                    }
                } else {
                    w[b] = if d2 <= 1.25 * 1.25 { 1.0 } else { 1e-3 };
                    if d2 <= 1.25 * 1.25 {
                        ranked.push((d2, b as u8));
                    }
                }
                total += w[b];
            }
            for b in 0..26 {
                self.sub_cost[a][b] = if a == b {
                    0.0
                } else {
                    c_sub - (w[b] / total).ln()
                };
            }
            ranked.sort_by(|x, y| {
                x.0.partial_cmp(&y.0)
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| x.1.cmp(&y.1))
            });
            for (_, k) in ranked.into_iter().take(6) {
                self.near_keys[a].push(k);
            }
        }
    }

    fn build_slip_map(&mut self) {
        self.slip_map.clear();
        let Some(dict) = self.dict.clone() else {
            return;
        };
        if !dict.valid() {
            return;
        }
        let n_syl = dict.syllable_count();
        self.slip_map.reserve(4096);

        let mut add_slip = |typed: String, target_id: u16, cost: f32| {
            let vec = self.slip_map.entry(typed).or_default();
            for t in vec.iter_mut() {
                if t.syl_id == target_id {
                    t.cost = t.cost.min(cost);
                    return;
                }
            }
            vec.push(SlipTarget {
                syl_id: target_id,
                cost,
            });
        };

        for id in 1..=n_syl {
            let y = dict.syllable_text(id);
            let yb = y.as_bytes();
            let len = yb.len();
            // 1. Single-letter omission (never drop initial letter y[0]; len > 2 matches Rime's sebtype_corr).
            if len > 2 {
                for i in 1..len {
                    let mut s = String::with_capacity(len - 1);
                    s.push_str(&y[..i]);
                    s.push_str(&y[i + 1..]);
                    if s != y {
                        add_slip(s, id, self.c_omit);
                    }
                }
            }
            // 2. Single-letter doubling
            for i in 0..len {
                let mut s = String::with_capacity(len + 1);
                s.push_str(&y[..i + 1]);
                s.push(yb[i] as char);
                s.push_str(&y[i + 1..]);
                if s != y {
                    add_slip(s, id, self.c_insert);
                }
            }
            // 3. Adjacent transposition
            for i in 0..len.saturating_sub(1) {
                if yb[i] == yb[i + 1] {
                    continue;
                }
                let mut sb = yb.to_vec();
                sb.swap(i, i + 1);
                if let Ok(s) = String::from_utf8(sb) {
                    if s != y {
                        add_slip(s, id, self.c_swap);
                    }
                }
            }
        }
    }

    fn build_fuzzy_map(&mut self) {
        self.fuzzy_string_map.clear();
        self.fuzzy_built = true;
        let Some(dict) = self.dict.clone() else {
            self.build_nine_key_fuzzy_map();
            return;
        };
        if !dict.valid() || self.fuzzy_mask == 0 {
            self.build_nine_key_fuzzy_map();
            return;
        }
        let n_syl = dict.syllable_count();
        self.fuzzy_string_map.reserve(1024);

        for id in 1..=n_syl {
            let s = dict.syllable_text(id);
            let mut init_variants: Vec<String> = vec![s.to_owned()];
            let mut try_swap_prefix = |from: &str, to: &str| {
                if let Some(rest) = s.strip_prefix(from) {
                    if from.len() == 1
                        && matches!(from.as_bytes()[0], b'z' | b'c' | b's')
                        && s.as_bytes().get(1) == Some(&b'h')
                    {
                        return;
                    }
                    let mut v = String::with_capacity(to.len() + rest.len());
                    v.push_str(to);
                    v.push_str(rest);
                    init_variants.push(v);
                }
            };
            if (self.fuzzy_mask & fuzzy::Z_ZH) != 0 {
                try_swap_prefix("z", "zh");
                try_swap_prefix("zh", "z");
            }
            if (self.fuzzy_mask & fuzzy::C_CH) != 0 {
                try_swap_prefix("c", "ch");
                try_swap_prefix("ch", "c");
            }
            if (self.fuzzy_mask & fuzzy::S_SH) != 0 {
                try_swap_prefix("s", "sh");
                try_swap_prefix("sh", "s");
            }
            if (self.fuzzy_mask & fuzzy::L_N) != 0 {
                try_swap_prefix("l", "n");
                try_swap_prefix("n", "l");
            }
            if (self.fuzzy_mask & fuzzy::F_H) != 0 {
                try_swap_prefix("f", "h");
                try_swap_prefix("h", "f");
            }
            if (self.fuzzy_mask & fuzzy::R_L) != 0 {
                try_swap_prefix("r", "l");
                try_swap_prefix("l", "r");
            }
            if (self.fuzzy_mask & fuzzy::K_G) != 0 {
                try_swap_prefix("k", "g");
                try_swap_prefix("g", "k");
            }

            let mut all_variants = init_variants.clone();
            for v in &init_variants {
                let mut add_final = |from: &str, to: &str| {
                    if let Some(stem) = v.strip_suffix(from) {
                        let mut nv = String::with_capacity(stem.len() + to.len());
                        nv.push_str(stem);
                        nv.push_str(to);
                        all_variants.push(nv);
                    }
                };
                let is_ian = v.ends_with("ian") || v.ends_with("iang");
                let is_uan = v.ends_with("uan") || v.ends_with("uang");
                if (self.fuzzy_mask & fuzzy::AN_ANG) != 0 && !is_ian && !is_uan {
                    add_final("an", "ang");
                    add_final("ang", "an");
                }
                if (self.fuzzy_mask & fuzzy::EN_ENG) != 0 {
                    add_final("en", "eng");
                    add_final("eng", "en");
                }
                if (self.fuzzy_mask & fuzzy::IN_ING) != 0 {
                    add_final("in", "ing");
                    add_final("ing", "in");
                }
                if (self.fuzzy_mask & fuzzy::IAN_IANG) != 0 {
                    add_final("ian", "iang");
                    add_final("iang", "ian");
                }
                if (self.fuzzy_mask & fuzzy::UAN_UANG) != 0 {
                    add_final("uan", "uang");
                    add_final("uang", "uan");
                }
            }

            for typed in all_variants {
                if typed.is_empty() || typed == s {
                    continue;
                }
                let dst = self.fuzzy_string_map.entry(typed).or_default();
                if !dst.iter().any(|ft| ft.syl_id == id) {
                    dst.push(FuzzyTarget {
                        syl_id: id,
                        cost: FUZZY_COST,
                    });
                }
            }
        }
        self.build_nine_key_fuzzy_map();
    }

    fn build_nine_key_map(&mut self) {
        self.syl_best_unigram.clear();
        self.syl_trie_exists.clear();
        self.syl_digits.clear();
        self.init_best_unigram = [-15.0; 27];
        self.nine_key_exact_map.clear();
        self.nine_key_prefix_map.clear();
        self.nine_key_partial_prefix_map.clear();

        let Some(dict) = self.dict.clone() else {
            return;
        };
        if !dict.valid() {
            return;
        }

        let n_syl = dict.syllable_count();
        self.syl_best_unigram.resize(n_syl as usize + 1, -15.0);
        self.syl_trie_exists.resize(n_syl as usize + 1, false);
        self.syl_digits.resize(n_syl as usize + 1, String::new());

        for id in 1..=n_syl {
            let s = dict.syllable_text(id);
            let digits = to_nine_key_digits(s);
            if digits.is_empty() {
                continue;
            }
            self.syl_digits[id as usize] = digits.clone();

            if let Some(target) = dict.trie_step(0, id) {
                self.syl_trie_exists[id as usize] = true;
                let (pstart, pcount) = dict.postings_range(target);
                if pcount > 0 {
                    let packed = dict.posting_at(pstart);
                    let wid = posting_word_id(packed);
                    self.syl_best_unigram[id as usize] =
                        dict.word_unigram(wid) - posting_reading_penalty(packed);
                } else {
                    self.syl_best_unigram[id as usize] = -12.0;
                }
                let iid = dict.syllable(id).init_id as usize;
                if iid < self.init_best_unigram.len() {
                    self.init_best_unigram[iid] =
                        self.init_best_unigram[iid].max(self.syl_best_unigram[id as usize]);
                }
            }

            self.nine_key_exact_map
                .entry(digits.clone())
                .or_default()
                .push(id);
            if self.syl_trie_exists[id as usize] {
                for plen in 1..digits.len() {
                    self.nine_key_prefix_map
                        .entry(digits[..plen].to_owned())
                        .or_default()
                        .push(id);
                }
            }
        }

        let mut partial_best: HashMap<String, f32> = HashMap::new();
        for id in 1..=n_syl {
            if !self.syl_trie_exists[id as usize] {
                continue;
            }
            let s = dict.syllable_text(id);
            for plen in 1..s.len() {
                let pfx = &s[..plen];
                let ex_id = dict.find_syllable(pfx);
                if ex_id != 0
                    && (ex_id as usize) < self.syl_trie_exists.len()
                    && self.syl_trie_exists[ex_id as usize]
                    && !(plen == 1 && self.syl_best_unigram[ex_id as usize] <= -9.0)
                {
                    continue;
                }
                let best = self.syl_best_unigram[id as usize];
                partial_best
                    .entry(pfx.to_owned())
                    .and_modify(|v| *v = v.max(best))
                    .or_insert(best);
            }
        }
        for (pfx, best_uni) in partial_best {
            let dpfx = to_nine_key_digits(&pfx);
            if dpfx.is_empty() {
                continue;
            }
            let (lo, hi) = dict.syllable_prefix_range(&pfx);
            if lo <= hi {
                self.nine_key_partial_prefix_map
                    .entry(dpfx)
                    .or_default()
                    .push(NineKeyPartialPrefix {
                        text: pfx,
                        _lo_syl: lo,
                        _hi_syl: hi,
                        best_uni,
                    });
            }
        }
        for vec in self.nine_key_partial_prefix_map.values_mut() {
            vec.sort_by(|a, b| {
                if (a.best_uni - b.best_uni).abs() > 1e-4 {
                    desc_f32(a.best_uni, b.best_uni)
                } else {
                    a.text.cmp(&b.text)
                }
            });
        }

        let exists = &self.syl_trie_exists;
        let best_uni = &self.syl_best_unigram;
        let by_syl_quality = |a: &u16, b: &u16| {
            let ai = *a as usize;
            let bi = *b as usize;
            exists[bi]
                .cmp(&exists[ai])
                .then_with(|| desc_f32(best_uni[ai], best_uni[bi]))
                .then_with(|| a.cmp(b))
        };
        for vec in self.nine_key_exact_map.values_mut() {
            vec.sort_by(by_syl_quality);
        }
        for vec in self.nine_key_prefix_map.values_mut() {
            vec.sort_by(by_syl_quality);
        }
    }

    fn build_nine_key_fuzzy_map(&mut self) {
        self.nine_key_fuzzy_map.clear();
        if self.dict().is_none() || self.fuzzy_string_map.is_empty() {
            return;
        }
        for (typed, targets) in &self.fuzzy_string_map {
            let digits = to_nine_key_digits(typed);
            if digits.is_empty() {
                continue;
            }
            let exact = self.nine_key_exact_map.get(&digits);
            let dst = self.nine_key_fuzzy_map.entry(digits).or_default();
            for &ft in targets {
                if (ft.syl_id as usize) >= self.syl_trie_exists.len()
                    || !self.syl_trie_exists[ft.syl_id as usize]
                {
                    continue;
                }
                if exact.is_some_and(|v| v.contains(&ft.syl_id)) {
                    continue;
                }
                if let Some(ex) = dst.iter_mut().find(|x| x.syl_id == ft.syl_id) {
                    ex.cost = ex.cost.min(ft.cost);
                } else {
                    dst.push(ft);
                }
            }
        }
        let best_uni = &self.syl_best_unigram;
        for vec in self.nine_key_fuzzy_map.values_mut() {
            vec.sort_by(|a, b| {
                let sa = best_uni[a.syl_id as usize] - a.cost;
                let sb = best_uni[b.syl_id as usize] - b.cost;
                desc_f32(sa, sb).then_with(|| a.syl_id.cmp(&b.syl_id))
            });
        }
    }

    fn parse_syllables(&self, input: &str, allow_slips: bool) -> Vec<Vec<SylArc>> {
        let bytes = input.as_bytes();
        let n = bytes.len();
        let mut dag = vec![Vec::new(); n + 1];
        let Some(dict) = self.dict() else {
            return dag;
        };
        if n == 0 {
            return dag;
        }

        for pos in 0..n {
            if bytes[pos] == b'\'' {
                continue;
            }
            let mut max_len = 0usize;
            while pos + max_len < n && max_len < 7 && bytes[pos + max_len] != b'\'' {
                max_len += 1;
            }

            // 1. Exact & Fuzzy syllable arcs (len 1..=6)
            for len in 1..=max_len.min(6) {
                let sub = &input[pos..pos + len];
                let end = (pos + len) as u16;
                let next_p = skip_quotes(bytes, pos + len) as u16;
                let sid = dict.find_syllable(sub);
                if sid != 0 {
                    dag[pos].push(SylArc {
                        start: pos as u16,
                        end,
                        next_pos: next_p,
                        syl_id: sid,
                        lo_syl: 1,
                        hi_syl: 0,
                        init_id: dict.syllable(sid).init_id,
                        cost: 0.0,
                        kind: ARC_EXACT,
                        edits: 0,
                        locked: false,
                    });
                }
                if !self.fuzzy_string_map.is_empty() {
                    if let Some(targets) = self.fuzzy_string_map.get(sub) {
                        for &ft in targets {
                            if ft.syl_id == sid {
                                continue;
                            }
                            dag[pos].push(SylArc {
                                start: pos as u16,
                                end,
                                next_pos: next_p,
                                syl_id: ft.syl_id,
                                lo_syl: 1,
                                hi_syl: 0,
                                init_id: dict.syllable(ft.syl_id).init_id,
                                cost: ft.cost,
                                kind: ARC_FUZZY,
                                edits: 0,
                                locked: false,
                            });
                        }
                    }
                }
            }

            // 2. Partial-last-syllable arc
            if pos + max_len == n && (1..=5).contains(&max_len) {
                let sub = &input[pos..pos + max_len];
                let exact_id = dict.find_syllable(sub);
                let mut can_split_exact = false;
                if exact_id == 0 && max_len >= 2 {
                    for k in 1..max_len {
                        if dict.find_syllable(&sub[..k]) != 0 && dict.find_syllable(&sub[k..]) != 0
                        {
                            can_split_exact = true;
                            break;
                        }
                    }
                }
                if exact_id == 0 || max_len == 1 {
                    let (lo, hi) = dict.syllable_prefix_range(sub);
                    if lo <= hi && (exact_id == 0 || lo < hi) {
                        let mut cost = PARTIAL_LAST_COST;
                        if can_split_exact {
                            cost += 3.0;
                        } else if max_len == 1
                            && exact_id != 0
                            && !matches!(sub.as_bytes()[0], b'm' | b'n')
                        {
                            cost += 1.5;
                        }
                        dag[pos].push(SylArc {
                            start: pos as u16,
                            end: n as u16,
                            next_pos: n as u16,
                            syl_id: exact_id,
                            lo_syl: lo,
                            hi_syl: hi,
                            init_id: initial_id_of(sub),
                            cost,
                            kind: ARC_PARTIAL_LAST,
                            edits: 0,
                            locked: false,
                        });
                    }
                }
            }

            // 3. Initial arcs (greedy zh/ch/sh digraph or single consonant/vowel)
            {
                let is_digraph = max_len >= 2
                    && bytes[pos + 1] == b'h'
                    && matches!(bytes[pos], b'z' | b'c' | b's');
                let init_len = if is_digraph { 2 } else { 1 };
                let iid = initial_id_of(&input[pos..pos + init_len]);
                if iid != 0 {
                    let end = (pos + init_len) as u16;
                    let next_p = skip_quotes(bytes, pos + init_len) as u16;
                    dag[pos].push(SylArc {
                        start: pos as u16,
                        end,
                        next_pos: next_p,
                        syl_id: 0,
                        lo_syl: 1,
                        hi_syl: 0,
                        init_id: iid,
                        cost: 0.0,
                        kind: ARC_INITIAL,
                        edits: 0,
                        locked: false,
                    });
                }
            }

            // 4. Pass 2 Slip arcs
            if allow_slips {
                for len in 1..=max_len {
                    let sub = &input[pos..pos + len];
                    if len == 1 && dict.find_syllable(sub) != 0 {
                        continue;
                    }
                    let end = (pos + len) as u16;
                    let next_p = skip_quotes(bytes, pos + len) as u16;
                    let mut best_slip: HashMap<u16, f32> = HashMap::new();

                    if let Some(slips) = self.slip_map.get(sub) {
                        for &st in slips {
                            best_slip
                                .entry(st.syl_id)
                                .and_modify(|c| *c = c.min(st.cost))
                                .or_insert(st.cost);
                        }
                    }

                    if (2..=6).contains(&len) {
                        let mut cand = sub.as_bytes().to_vec();
                        for k in 0..len {
                            let orig = cand[k];
                            if !orig.is_ascii_lowercase() {
                                continue;
                            }
                            let typed_idx = (orig - b'a') as usize;
                            for &aimed_idx in &self.near_keys[typed_idx] {
                                cand[k] = b'a' + aimed_idx;
                                if let Ok(cand_str) = std::str::from_utf8(&cand) {
                                    let tid = dict.find_syllable(cand_str);
                                    if tid != 0 && dict.syllable_text(tid) != sub {
                                        let cost = self.sub_cost[aimed_idx as usize][typed_idx];
                                        best_slip
                                            .entry(tid)
                                            .and_modify(|c| *c = c.min(cost))
                                            .or_insert(cost);
                                    }
                                }
                            }
                            cand[k] = orig;
                        }
                    }

                    let mut sorted_slips: Vec<(u16, f32)> = best_slip.into_iter().collect();
                    sorted_slips.sort_by_key(|&(tid, _)| tid);
                    for (tid, cost) in sorted_slips {
                        dag[pos].push(SylArc {
                            start: pos as u16,
                            end,
                            next_pos: next_p,
                            syl_id: tid,
                            lo_syl: 1,
                            hi_syl: 0,
                            init_id: dict.syllable(tid).init_id,
                            cost,
                            kind: ARC_SLIP,
                            edits: 1,
                            locked: false,
                        });
                    }
                }
            }
        }
        dag
    }

    #[allow(clippy::too_many_arguments)]
    fn build_word_lattice(
        &self,
        input: &str,
        syl_dag: &[Vec<SylArc>],
        store: Option<&UserStore>,
        allow_slips: bool,
        max_word_edits: u8,
        corrections_only: bool,
        prev_word_id: u32,
    ) -> Vec<Vec<WordArc>> {
        let bytes = input.as_bytes();
        let n = bytes.len();
        let mut lattice = vec![Vec::new(); n + 1];
        let Some(dict) = self.dict() else {
            return lattice;
        };
        if n == 0 {
            return lattice;
        }

        let start0 = skip_quotes(bytes, 0);

        let mut reachable = vec![false; n + 1];
        reachable[start0] = true;
        for pos in start0..n {
            if !reachable[pos] {
                continue;
            }
            for sa in &syl_dag[pos] {
                if (sa.next_pos as usize) <= n {
                    reachable[sa.next_pos as usize] = true;
                }
            }
            if pos + 1 <= n && syl_dag[pos].is_empty() {
                reachable[skip_quotes(bytes, pos + 1)] = true;
            }
        }

        let mut inside_exact_syl = vec![false; n + 1];
        for pos in start0..n {
            for sa in &syl_dag[pos] {
                if sa.kind == ARC_EXACT && (sa.end as usize) > pos + 1 {
                    for flag in inside_exact_syl
                        .iter_mut()
                        .take((sa.end as usize).min(n + 1))
                        .skip(pos + 1)
                    {
                        *flag = true;
                    }
                }
            }
        }

        let compact = strip_quotes(input);
        let is_common_single_syl = self.is_common_exact_single_syllable(syl_dag, start0, n);

        let add_arc = |lattice: &mut [Vec<WordArc>], pos: usize, arc: WordArc| {
            let vec = &mut lattice[pos];
            for ex in vec.iter_mut() {
                if ex.end == arc.end && ex.text == arc.text {
                    let ex_val = ex.unigram - ex.extra_cost + ex.user_bonus;
                    let nw_val = arc.unigram - arc.extra_cost + arc.user_bonus;
                    if nw_val > ex_val || (arc.learned && !ex.learned) {
                        *ex = arc;
                    }
                    return;
                }
            }
            vec.push(arc);
        };

        struct WalkFrame {
            trie_target: u32,
            pos: usize,
            depth: u8,
            edits: u8,
            cost: f32,
            exact_full: bool,
            preedit: String,
            code: String,
        }
        let mut stack: Vec<WalkFrame> = Vec::with_capacity(64);

        for start_pos in start0..n {
            if !reachable[start_pos] || bytes[start_pos] == b'\'' {
                continue;
            }

            // 1a. Trie walk
            stack.clear();
            stack.push(WalkFrame {
                trie_target: 0,
                pos: start_pos,
                depth: 0,
                edits: 0,
                cost: 0.0,
                exact_full: true,
                preedit: String::new(),
                code: String::new(),
            });
            while let Some(f) = stack.pop() {
                if f.pos >= n || f.depth >= MAX_WORD_SYLS || (f.trie_target & TRIE_LEAF_BIT) != 0 {
                    continue;
                }
                for sa in &syl_dag[f.pos] {
                    if sa.kind == ARC_INITIAL {
                        continue;
                    }
                    if sa.kind == ARC_SLIP
                        && (!allow_slips || f.edits.saturating_add(sa.edits) > max_word_edits)
                    {
                        continue;
                    }
                    let next_edits = f.edits.saturating_add(sa.edits);
                    let next_depth = f.depth + 1;

                    if sa.kind == ARC_PARTIAL_LAST {
                        if corrections_only && f.edits > 0 {
                            continue;
                        }
                        if sa.syl_id != 0 && next_depth == 1 {
                            continue;
                        }
                        struct PartialHit {
                            uni: f32,
                            pen: f32,
                            word_id: u32,
                            syl_id: u16,
                        }
                        let mut hits: Vec<PartialHit> = Vec::new();
                        let cap = if next_depth == 1 { 4 } else { 3 };
                        dict.trie_range(f.trie_target, sa.lo_syl, sa.hi_syl, |sid, tgt| {
                            if sid == sa.syl_id {
                                return;
                            }
                            let (pstart, pcount) = dict.postings_range(tgt);
                            for i in 0..pcount.min(cap) {
                                let packed = dict.posting_at(pstart + i);
                                let wid = posting_word_id(packed);
                                hits.push(PartialHit {
                                    uni: dict.word_unigram(wid),
                                    pen: posting_reading_penalty(packed),
                                    word_id: wid,
                                    syl_id: sid,
                                });
                            }
                        });
                        if !hits.is_empty() {
                            hits.sort_by(|a, b| {
                                let sa_s = a.uni - a.pen;
                                let sb_s = b.uni - b.pen;
                                desc_f32(sa_s, sb_s)
                                    .then_with(|| a.word_id.cmp(&b.word_id))
                                    .then_with(|| a.syl_id.cmp(&b.syl_id))
                            });
                            let keep = if next_depth == 1 {
                                MAX_SINGLE_POSTINGS
                            } else {
                                MAX_MULTI_POSTINGS
                            };
                            let raw_span = &input[sa.start as usize..sa.end as usize];
                            let pre = if f.preedit.is_empty() {
                                raw_span.to_owned()
                            } else {
                                format!("{} {}", f.preedit, raw_span)
                            };
                            let partial_extra = if next_depth == 1
                                && start_pos > start0
                                && raw_span.len() == 1
                            {
                                5.0
                            } else if start_pos > start0
                                && raw_span.len() == 1
                                && inside_exact_syl[sa.start as usize]
                            {
                                4.5
                            } else {
                                0.0
                            };
                            for hit in hits.iter().take(keep) {
                                let syl_txt = dict.syllable_text(hit.syl_id);
                                let code = if f.code.is_empty() {
                                    syl_txt.to_owned()
                                } else {
                                    format!("{} {}", f.code, syl_txt)
                                };
                                let bg_wid = if next_depth == 1 && hit.pen > 0.5 {
                                    u32::MAX
                                } else {
                                    hit.word_id
                                };
                                add_arc(
                                    &mut lattice,
                                    start_pos,
                                    WordArc {
                                        start: start_pos as u16,
                                        end: sa.end,
                                        next_pos: sa.next_pos,
                                        word_id: bg_wid,
                                        text: dict.word_text(hit.word_id),
                                        preedit: pre.clone(),
                                        canonical_code: code,
                                        unigram: hit.uni,
                                        extra_cost: f.cost + sa.cost + hit.pen + partial_extra,
                                        user_bonus: 0.0,
                                        syl_count: next_depth,
                                        edits: next_edits,
                                        _is_word: next_depth > 1,
                                        learned: false,
                                        exact_full: false,
                                        has_passthrough: false,
                                        ends_with_sep: false,
                                        unlocked_syl_id: 0,
                                        _unlocked_end: 0,
                                        _unlocked_next_pos: 0,
                                        my_word: false,
                                        user_commits: 0,
                                        user_last_time: 0,
                                        user_weight: 0,
                                        is_latin: false,
                                    },
                                );
                            }
                        }
                        continue;
                    }

                    let Some(next_target) = dict.trie_step(f.trie_target, sa.syl_id) else {
                        continue;
                    };
                    let raw_span = &input[sa.start as usize..sa.end as usize];
                    let syl_txt = dict.syllable_text(sa.syl_id);
                    let next_pre = if f.preedit.is_empty() {
                        raw_span.to_owned()
                    } else {
                        format!("{} {}", f.preedit, raw_span)
                    };
                    let next_code = if f.code.is_empty() {
                        syl_txt.to_owned()
                    } else {
                        format!("{} {}", f.code, syl_txt)
                    };
                    let next_exact = f.exact_full && (sa.kind == ARC_EXACT);
                    let next_cost = f.cost + sa.cost;

                    let (pstart, pcount) = dict.postings_range(next_target);
                    let cap = if corrections_only {
                        if next_depth == 1 {
                            6
                        } else {
                            4
                        }
                    } else if next_depth == 1 {
                        MAX_SINGLE_POSTINGS
                    } else {
                        MAX_MULTI_POSTINGS
                    };
                    for i in 0..pcount.min(cap) {
                        let packed = dict.posting_at(pstart + i);
                        let wid = posting_word_id(packed);
                        let uni = dict.word_unigram(wid);
                        let rpen = posting_reading_penalty(packed);
                        let bg_wid = if next_depth == 1 && rpen > 0.5 {
                            u32::MAX
                        } else {
                            wid
                        };
                        add_arc(
                            &mut lattice,
                            start_pos,
                            WordArc {
                                start: start_pos as u16,
                                end: sa.end,
                                next_pos: sa.next_pos,
                                word_id: bg_wid,
                                text: dict.word_text(wid),
                                preedit: next_pre.clone(),
                                canonical_code: next_code.clone(),
                                unigram: uni,
                                extra_cost: next_cost + rpen,
                                user_bonus: 0.0,
                                syl_count: next_depth,
                                edits: next_edits,
                                _is_word: next_depth > 1,
                                learned: false,
                                exact_full: next_exact,
                                has_passthrough: false,
                                ends_with_sep: false,
                                unlocked_syl_id: 0,
                                _unlocked_end: 0,
                                _unlocked_next_pos: 0,
                                my_word: false,
                                user_commits: 0,
                                user_last_time: 0,
                                user_weight: 0,
                                is_latin: false,
                            },
                        );
                    }
                    if start_pos == start0
                        && prev_word_id != u32::MAX
                        && !corrections_only
                        && pcount > cap
                    {
                        let scan_end = pcount.min(cap + 32);
                        let mut added_bg = 0usize;
                        for i in cap..scan_end {
                            if added_bg >= 4 {
                                break;
                            }
                            let packed = dict.posting_at(pstart + i);
                            let wid = posting_word_id(packed);
                            let rpen = posting_reading_penalty(packed);
                            let bg_wid = if next_depth == 1 && rpen > 0.5 {
                                u32::MAX
                            } else {
                                wid
                            };
                            if bg_wid == u32::MAX {
                                continue;
                            }
                            let uni = dict.word_unigram(wid);
                            if self.context_bigram_bonus(prev_word_id, bg_wid, uni) <= 0.0 {
                                continue;
                            }
                            add_arc(
                                &mut lattice,
                                start_pos,
                                WordArc {
                                    start: start_pos as u16,
                                    end: sa.end,
                                    next_pos: sa.next_pos,
                                    word_id: bg_wid,
                                    text: dict.word_text(wid),
                                    preedit: next_pre.clone(),
                                    canonical_code: next_code.clone(),
                                    unigram: uni,
                                    extra_cost: next_cost + rpen,
                                    user_bonus: 0.0,
                                    syl_count: next_depth,
                                    edits: next_edits,
                                    _is_word: next_depth > 1,
                                    learned: false,
                                    exact_full: next_exact,
                                    has_passthrough: false,
                                    ends_with_sep: false,
                                    unlocked_syl_id: 0,
                                    _unlocked_end: 0,
                                    _unlocked_next_pos: 0,
                                    my_word: false,
                                    user_commits: 0,
                                    user_last_time: 0,
                                    user_weight: 0,
                                    is_latin: false,
                                },
                            );
                            added_bg += 1;
                        }
                    }

                    if (next_target & TRIE_LEAF_BIT) == 0
                        && next_depth < MAX_WORD_SYLS
                        && (sa.next_pos as usize) < n
                        && next_edits <= max_word_edits
                    {
                        stack.push(WalkFrame {
                            trie_target: next_target,
                            pos: sa.next_pos as usize,
                            depth: next_depth,
                            edits: next_edits,
                            cost: next_cost,
                            exact_full: next_exact,
                            preedit: next_pre,
                            code: next_code,
                        });
                    }
                }
            }

            // 1b. UserStore exact syllable matches
            if let Some(store) = store {
                struct UserFrame {
                    pos: usize,
                    trie_target: u32,
                    depth: u8,
                    edits: u8,
                    cost: f32,
                    min_syl_uni: f32,
                    exact_full: bool,
                    preedit: String,
                    code: String,
                }
                let mut ustack = vec![UserFrame {
                    pos: start_pos,
                    trie_target: 0,
                    depth: 0,
                    edits: 0,
                    cost: 0.0,
                    min_syl_uni: 0.0,
                    exact_full: true,
                    preedit: String::new(),
                    code: String::new(),
                }];
                while let Some(uf) = ustack.pop() {
                    if uf.pos >= n || uf.depth >= 32 {
                        continue;
                    }
                    for sa in &syl_dag[uf.pos] {
                        if sa.kind != ARC_EXACT
                            && sa.kind != ARC_FUZZY
                            && !(allow_slips
                                && sa.kind == ARC_SLIP
                                && uf.edits.saturating_add(sa.edits) <= max_word_edits)
                        {
                            continue;
                        }
                        let next_edits = uf.edits.saturating_add(sa.edits);
                        let syl_txt = dict.syllable_text(sa.syl_id);
                        let next_code = if uf.code.is_empty() {
                            syl_txt.to_owned()
                        } else {
                            format!("{} {}", uf.code, syl_txt)
                        };
                        if !store.has_code_prefix(&next_code) {
                            continue;
                        }
                        let next_trie = if uf.trie_target != u32::MAX
                            && (uf.trie_target & TRIE_LEAF_BIT) == 0
                        {
                            dict.trie_step(uf.trie_target, sa.syl_id)
                                .unwrap_or(u32::MAX)
                        } else {
                            u32::MAX
                        };
                        let syl_uni = self
                            .syl_best_unigram
                            .get(sa.syl_id as usize)
                            .copied()
                            .unwrap_or(-12.0);
                        let next_min_syl_uni = if uf.depth == 0 {
                            syl_uni
                        } else {
                            uf.min_syl_uni.min(syl_uni)
                        };
                        let next_depth = uf.depth + 1;
                        let raw_span = &input[sa.start as usize..sa.end as usize];
                        let next_pre = if uf.preedit.is_empty() {
                            raw_span.to_owned()
                        } else {
                            format!("{} {}", uf.preedit, raw_span)
                        };
                        let next_exact = uf.exact_full && (sa.kind == ARC_EXACT);
                        let is_full_span = start_pos == start0 && sa.next_pos as usize == n;
                        let matches = store.lookup_exact(&next_code);
                        for (mi, um) in matches.iter().enumerate() {
                            let rank_tie = -(mi as f32) * 0.01;
                            let mut dict_wid = u32::MAX;
                            let mut dict_uni = 0.0f32;
                            let mut in_dict = false;
                            if next_trie != u32::MAX {
                                let (pstart, pcount) = dict.postings_range(next_trie);
                                for i in 0..pcount {
                                    let packed = dict.posting_at(pstart + i);
                                    let wid = posting_word_id(packed);
                                    if dict.word_text(wid) == um.text {
                                        let rpen = posting_reading_penalty(packed);
                                        dict_uni = dict.word_unigram(wid) - rpen;
                                        dict_wid = if next_depth == 1 && rpen > 0.5 {
                                            u32::MAX
                                        } else {
                                            wid
                                        };
                                        in_dict = true;
                                        break;
                                    }
                                }
                            }
                            let (base_uni, bonus) = if is_full_span {
                                let b = if um.my_word {
                                    MY_WORD_BONUS
                                } else if um.learned {
                                    LEARNED_BONUS
                                } else {
                                    USER_WORD_BONUS
                                } + rank_tie;
                                (-2.0, b)
                            } else {
                                let oov_uni = (next_min_syl_uni - 2.5).clamp(-14.0, -6.0);
                                let bu = if in_dict { dict_uni } else { oov_uni };
                                let freq_boost = if um.learned && !um.my_word {
                                    (0.25 * (um.commits.max(0) as f32).ln_1p()).min(1.0)
                                } else {
                                    0.0
                                };
                                let b = if um.my_word {
                                    SUB_SPAN_MY_WORD_BONUS
                                } else if um.learned {
                                    SUB_SPAN_LEARNED_BASE + freq_boost
                                } else {
                                    SUB_SPAN_USER_WORD_BONUS
                                } + rank_tie;
                                (bu, b)
                            };
                            add_arc(
                                &mut lattice,
                                start_pos,
                                WordArc {
                                    start: start_pos as u16,
                                    end: sa.end,
                                    next_pos: sa.next_pos,
                                    word_id: dict_wid,
                                    text: um.text.clone(),
                                    preedit: next_pre.clone(),
                                    canonical_code: next_code.clone(),
                                    unigram: base_uni,
                                    extra_cost: uf.cost + sa.cost,
                                    user_bonus: bonus,
                                    syl_count: next_depth,
                                    edits: next_edits,
                                    _is_word: next_depth > 1,
                                    learned: um.learned,
                                    exact_full: next_exact,
                                    has_passthrough: false,
                                    ends_with_sep: false,
                                    unlocked_syl_id: 0,
                                    _unlocked_end: 0,
                                    _unlocked_next_pos: 0,
                                    my_word: false,
                                    user_commits: 0,
                                    user_last_time: 0,
                                    user_weight: 0,
                                    is_latin: false,
                                },
                            );
                        }
                        if next_depth < 32 && (sa.next_pos as usize) < n {
                            ustack.push(UserFrame {
                                pos: sa.next_pos as usize,
                                trie_target: next_trie,
                                depth: next_depth,
                                edits: next_edits,
                                cost: uf.cost + sa.cost,
                                min_syl_uni: next_min_syl_uni,
                                exact_full: next_exact,
                                preedit: next_pre,
                                code: next_code,
                            });
                        }
                    }
                }
            }

            // 2. Abbreviation Index (2..=4 consecutive Initial arcs)
            {
                struct AbbrFrame {
                    pos: usize,
                    len: u8,
                    inits: [u8; 4],
                    preedit: String,
                }
                let mut astack = vec![AbbrFrame {
                    pos: start_pos,
                    len: 0,
                    inits: [0; 4],
                    preedit: String::new(),
                }];
                while let Some(af) = astack.pop() {
                    if af.pos >= n || af.len >= 4 {
                        continue;
                    }
                    for sa in &syl_dag[af.pos] {
                        if sa.kind != ARC_INITIAL {
                            continue;
                        }
                        let mut nxt_inits = af.inits;
                        let nxt_len = af.len + 1;
                        nxt_inits[af.len as usize] = sa.init_id;
                        let raw_span = &input[sa.start as usize..sa.end as usize];
                        let nxt_pre = if af.preedit.is_empty() {
                            raw_span.to_owned()
                        } else {
                            format!("{} {}", af.preedit, raw_span)
                        };
                        let nxt_pos = sa.next_pos as usize;

                        if nxt_len >= 2 {
                            let mut opts = [[0u8; 2]; 4];
                            let mut cnt = [1usize; 4];
                            for i in 0..nxt_len as usize {
                                let (o, c) = expand_abbr_init(nxt_inits[i]);
                                opts[i] = o;
                                cnt[i] = c;
                            }
                            let total_combos = cnt[0] * cnt[1] * cnt[2] * cnt[3];
                            for combo in 0..total_combos {
                                let mut seq = [0u8; 4];
                                let mut rem = combo;
                                for i in 0..nxt_len as usize {
                                    seq[i] = opts[i][rem % cnt[i]];
                                    rem /= cnt[i];
                                }
                                let key = pack_abbr_key(&seq[..nxt_len as usize]);
                                let (astart, acount) = dict.abbr_lookup_range(key);
                                let cap = acount.min(6);
                                let split_extra =
                                    if start_pos > start0 && inside_exact_syl[start_pos] {
                                        MID_ABBR_SPLIT_EXTRA
                                    } else {
                                        0.0
                                    };
                                let abbr_cost =
                                    (if nxt_len >= 3 { 2.0 } else { ABBR_PENALTY }) + split_extra;
                                for i in 0..cap {
                                    let wid = dict.abbr_word_at(astart + i);
                                    add_arc(
                                        &mut lattice,
                                        start_pos,
                                        WordArc {
                                            start: start_pos as u16,
                                            end: sa.end,
                                            next_pos: sa.next_pos,
                                            word_id: wid,
                                            text: dict.word_text(wid),
                                            preedit: nxt_pre.clone(),
                                            canonical_code: nxt_pre.clone(),
                                            unigram: dict.word_unigram(wid),
                                            extra_cost: abbr_cost,
                                            user_bonus: 0.0,
                                            syl_count: nxt_len,
                                            edits: 0,
                                            _is_word: true,
                                            learned: false,
                                            exact_full: false,
                                            has_passthrough: false,
                                            ends_with_sep: false,
                                            unlocked_syl_id: 0,
                                            _unlocked_end: 0,
                                            _unlocked_next_pos: 0,
                                            my_word: false,
                                            user_commits: 0,
                                            user_last_time: 0,
                                            user_weight: 0,
                                            is_latin: false,
                                        },
                                    );
                                }
                                if let Some(store) = store {
                                    if start_pos == start0 && sa.next_pos as usize == n {
                                        for (mi, um) in store.lookup_abbr(key).iter().enumerate() {
                                            let rank_tie = -(mi as f32) * 0.01;
                                            if is_common_single_syl && !um.my_word {
                                                let bonus = if um.learned {
                                                    SUB_SPAN_LEARNED_BASE
                                                } else {
                                                    SUB_SPAN_USER_WORD_BONUS
                                                } + rank_tie;
                                                add_arc(
                                                    &mut lattice,
                                                    start_pos,
                                                    WordArc {
                                                        start: start_pos as u16,
                                                        end: sa.end,
                                                        next_pos: sa.next_pos,
                                                        word_id: u32::MAX,
                                                        text: um.text.clone(),
                                                        preedit: nxt_pre.clone(),
                                                        canonical_code: um.code.clone(),
                                                        unigram: -11.0,
                                                        extra_cost: abbr_cost,
                                                        user_bonus: bonus,
                                                        syl_count: nxt_len,
                                                        edits: 0,
                                                        _is_word: true,
                                                        learned: false,
                                                        exact_full: false,
                                                        has_passthrough: false,
                                                        ends_with_sep: false,
                                                        unlocked_syl_id: 0,
                                                        _unlocked_end: 0,
                                                        _unlocked_next_pos: 0,
                                                        my_word: false,
                                                        user_commits: 0,
                                                        user_last_time: 0,
                                                        user_weight: 0,
                                                        is_latin: false,
                                                    },
                                                );
                                            } else {
                                                let bonus = if um.my_word {
                                                    MY_WORD_BONUS
                                                } else if um.learned {
                                                    LEARNED_BONUS
                                                } else {
                                                    USER_WORD_BONUS
                                                } + rank_tie;
                                                add_arc(
                                                    &mut lattice,
                                                    start_pos,
                                                    WordArc {
                                                        start: start_pos as u16,
                                                        end: sa.end,
                                                        next_pos: sa.next_pos,
                                                        word_id: u32::MAX,
                                                        text: um.text.clone(),
                                                        preedit: nxt_pre.clone(),
                                                        canonical_code: um.code.clone(),
                                                        unigram: -2.0,
                                                        extra_cost: 0.2,
                                                        user_bonus: bonus,
                                                        syl_count: nxt_len,
                                                        edits: 0,
                                                        _is_word: true,
                                                        learned: um.learned,
                                                        exact_full: false,
                                                        has_passthrough: false,
                                                        ends_with_sep: false,
                                                        unlocked_syl_id: 0,
                                                        _unlocked_end: 0,
                                                        _unlocked_next_pos: 0,
                                                        my_word: false,
                                                        user_commits: 0,
                                                        user_last_time: 0,
                                                        user_weight: 0,
                                                        is_latin: false,
                                                    },
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if nxt_len < 4 && nxt_pos < n {
                            astack.push(AbbrFrame {
                                pos: nxt_pos,
                                len: nxt_len,
                                inits: nxt_inits,
                                preedit: nxt_pre,
                            });
                        }
                    }
                }
            }

            // 3. Fallback single-char initial arc
            if lattice[start_pos].is_empty() {
                for sa in &syl_dag[start_pos] {
                    if sa.kind != ARC_INITIAL {
                        continue;
                    }
                    let raw_span = &input[sa.start as usize..sa.end as usize];
                    let (lo, hi) = dict.syllable_prefix_range(raw_span);
                    if lo <= hi {
                        let mut best_eff = -1e9f32;
                        let mut best_wid = u32::MAX;
                        let mut best_sid = 0u16;
                        dict.trie_range(0, lo, hi, |sid, tgt| {
                            let (pstart, pcount) = dict.postings_range(tgt);
                            if pcount > 0 {
                                let packed = dict.posting_at(pstart);
                                let wid = posting_word_id(packed);
                                let eff = dict.word_unigram(wid) - posting_reading_penalty(packed);
                                if eff > best_eff {
                                    best_eff = eff;
                                    best_wid = wid;
                                    best_sid = sid;
                                }
                            }
                        });
                        if best_wid != u32::MAX {
                            add_arc(
                                &mut lattice,
                                start_pos,
                                WordArc {
                                    start: start_pos as u16,
                                    end: sa.end,
                                    next_pos: sa.next_pos,
                                    word_id: best_wid,
                                    text: dict.word_text(best_wid),
                                    preedit: raw_span.to_owned(),
                                    canonical_code: dict.syllable_text(best_sid).to_owned(),
                                    unigram: best_eff,
                                    extra_cost: 7.5,
                                    user_bonus: 0.0,
                                    syl_count: 1,
                                    edits: 0,
                                    _is_word: false,
                                    learned: false,
                                    exact_full: false,
                                    has_passthrough: false,
                                    ends_with_sep: false,
                                    unlocked_syl_id: 0,
                                    _unlocked_end: 0,
                                    _unlocked_next_pos: 0,
                                    my_word: false,
                                    user_commits: 0,
                                    user_last_time: 0,
                                    user_weight: 0,
                                    is_latin: false,
                                },
                            );
                        }
                    }
                }
            }

            // 4. Guaranteed full-span coverage (#563): raw ASCII passthrough
            if lattice[start_pos].is_empty() {
                let end = (start_pos + 1) as u16;
                let next_p = skip_quotes(bytes, start_pos + 1) as u16;
                let ch = (bytes[start_pos] as char).to_string();
                add_arc(
                    &mut lattice,
                    start_pos,
                    WordArc {
                        start: start_pos as u16,
                        end,
                        next_pos: next_p,
                        word_id: u32::MAX,
                        text: ch.clone(),
                        preedit: ch.clone(),
                        canonical_code: ch,
                        unigram: -15.0,
                        extra_cost: PASSTHROUGH_PENALTY,
                        user_bonus: 0.0,
                        syl_count: 1,
                        edits: 0,
                        _is_word: false,
                        learned: false,
                        exact_full: false,
                        has_passthrough: true,
                        ends_with_sep: false,
                        unlocked_syl_id: 0,
                        _unlocked_end: 0,
                        _unlocked_next_pos: 0,
                        my_word: false,
                        user_commits: 0,
                        user_last_time: 0,
                        user_weight: 0,
                        is_latin: false,
                    },
                );
            }
        }

        // 5. Full-span custom codes & Pinned Han shortcuts & curated CN-EN hybrids
        if !corrections_only && !compact.is_empty() {
            if let Some(store) = store {
                for (mi, um) in store.lookup_custom_code(&compact).iter().enumerate() {
                    let rank_tie = -(mi as f32) * 0.01;
                    let bonus = if um.my_word {
                        MY_WORD_BONUS
                    } else {
                        USER_WORD_BONUS
                    } + rank_tie;
                    add_arc(
                        &mut lattice,
                        start0,
                        WordArc {
                            start: start0 as u16,
                            end: n as u16,
                            next_pos: n as u16,
                            word_id: u32::MAX,
                            text: um.text.clone(),
                            preedit: compact.clone(),
                            canonical_code: um.code.clone(),
                            unigram: -2.0,
                            extra_cost: 0.0,
                            user_bonus: bonus,
                            syl_count: 1,
                            edits: 0,
                            _is_word: true,
                            learned: um.learned,
                            exact_full: true,
                            has_passthrough: false,
                            ends_with_sep: false,
                            unlocked_syl_id: 0,
                            _unlocked_end: 0,
                            _unlocked_next_pos: 0,
                            my_word: false,
                            user_commits: 0,
                            user_last_time: 0,
                            user_weight: 0,
                            is_latin: false,
                        },
                    );
                }
            }
            for lm in dict.lookup_latin(&compact) {
                if lm.kind == 2 {
                    add_arc(
                        &mut lattice,
                        start0,
                        WordArc {
                            start: start0 as u16,
                            end: n as u16,
                            next_pos: n as u16,
                            word_id: u32::MAX,
                            text: lm.text.to_owned(),
                            preedit: compact.clone(),
                            canonical_code: compact.clone(),
                            unigram: lm.score,
                            extra_cost: 0.0,
                            user_bonus: 6.0,
                            syl_count: 1,
                            edits: 0,
                            _is_word: true,
                            learned: false,
                            exact_full: true,
                            has_passthrough: false,
                            ends_with_sep: false,
                            unlocked_syl_id: 0,
                            _unlocked_end: 0,
                            _unlocked_next_pos: 0,
                            my_word: false,
                            user_commits: 0,
                            user_last_time: 0,
                            user_weight: 0,
                            is_latin: false,
                        },
                    );
                } else if lm.kind == 1 && lm.score >= CURATED_LATN_MIN_SCORE {
                    let has_han = lm.text.chars().any(is_han);
                    let latn_cost = if has_han {
                        CN_EN_HYBRID_COST
                    } else {
                        CN_EN_ASCII_COST
                    };
                    add_arc(
                        &mut lattice,
                        start0,
                        WordArc {
                            start: start0 as u16,
                            end: n as u16,
                            next_pos: n as u16,
                            word_id: u32::MAX,
                            text: lm.text.to_owned(),
                            preedit: compact.clone(),
                            canonical_code: String::new(),
                            unigram: lm.score,
                            extra_cost: latn_cost,
                            user_bonus: 0.0,
                            syl_count: 1,
                            edits: 0,
                            _is_word: true,
                            learned: false,
                            exact_full: false,
                            has_passthrough: false,
                            ends_with_sep: false,
                            unlocked_syl_id: 0,
                            _unlocked_end: 0,
                            _unlocked_next_pos: 0,
                            my_word: false,
                            user_commits: 0,
                            user_last_time: 0,
                            user_weight: 0,
                            is_latin: true,
                        },
                    );
                }
            }
        }

        // 6. Synthetic `个`-split verb-object arc (3..=4 full syllables with interior `ge`, #484)
        let ge_id = dict.find_syllable("ge");
        if !corrections_only && ge_id != 0 && (6..=24).contains(&n) {
            struct SylSeq {
                pos: usize,
                sids: Vec<u16>,
                preedit: String,
            }
            let mut seqs = vec![SylSeq {
                pos: start0,
                sids: Vec::new(),
                preedit: String::new(),
            }];
            let mut full34 = Vec::new();
            while let Some(cur) = seqs.pop() {
                if cur.pos == n {
                    if cur.sids.len() == 3 || cur.sids.len() == 4 {
                        full34.push(cur);
                    }
                    continue;
                }
                if cur.sids.len() >= 4 {
                    continue;
                }
                for sa in &syl_dag[cur.pos] {
                    if sa.kind != ARC_EXACT {
                        continue;
                    }
                    let mut nxt_sids = cur.sids.clone();
                    nxt_sids.push(sa.syl_id);
                    let raw_span = &input[sa.start as usize..sa.end as usize];
                    let nxt_pre = if cur.preedit.is_empty() {
                        raw_span.to_owned()
                    } else {
                        format!("{} {}", cur.preedit, raw_span)
                    };
                    seqs.push(SylSeq {
                        pos: sa.next_pos as usize,
                        sids: nxt_sids,
                        preedit: nxt_pre,
                    });
                }
            }
            for seq in &full34 {
                for i in 1..seq.sids.len().saturating_sub(1) {
                    if seq.sids[i] != ge_id {
                        continue;
                    }
                    let mut target = 0u32;
                    let mut ok = true;
                    for (j, &sid) in seq.sids.iter().enumerate() {
                        if j == i {
                            continue;
                        }
                        if (target & TRIE_LEAF_BIT) != 0 {
                            ok = false;
                            break;
                        }
                        match dict.trie_step(target, sid) {
                            Some(t) => target = t,
                            None => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if !ok {
                        continue;
                    }
                    let (pstart, pcount) = dict.postings_range(target);
                    for p in 0..pcount.min(10) {
                        let packed = dict.posting_at(pstart + p);
                        let wid = posting_word_id(packed);
                        if dict.word_char_len(wid) as usize != seq.sids.len() - 1 {
                            continue;
                        }
                        let base_text = dict.word_text(wid);
                        let cps: Vec<char> = base_text.chars().collect();
                        if cps.len() != seq.sids.len() - 1 {
                            continue;
                        }
                        if NON_VERB_START.contains(&cps[0]) {
                            continue;
                        }
                        let mut split_text = String::with_capacity(base_text.len() + 3);
                        for (k, &ch) in cps.iter().enumerate() {
                            if k == i {
                                split_text.push('个');
                            }
                            split_text.push(ch);
                        }
                        let mut code = String::new();
                        for &sid in &seq.sids {
                            if !code.is_empty() {
                                code.push(' ');
                            }
                            code.push_str(dict.syllable_text(sid));
                        }
                        let uni = dict.word_unigram(wid);
                        let pen = posting_reading_penalty(packed) + 0.35;
                        add_arc(
                            &mut lattice,
                            start0,
                            WordArc {
                                start: start0 as u16,
                                end: n as u16,
                                next_pos: n as u16,
                                word_id: u32::MAX,
                                text: split_text,
                                preedit: seq.preedit.clone(),
                                canonical_code: code,
                                unigram: uni,
                                extra_cost: pen,
                                user_bonus: 0.0,
                                syl_count: seq.sids.len() as u8,
                                edits: 0,
                                _is_word: true,
                                learned: false,
                                exact_full: true,
                                has_passthrough: false,
                                ends_with_sep: false,
                                unlocked_syl_id: 0,
                                _unlocked_end: 0,
                                _unlocked_next_pos: 0,
                                my_word: false,
                                user_commits: 0,
                                user_last_time: 0,
                                user_weight: 0,
                                is_latin: false,
                            },
                        );
                    }
                }
            }
        }

        lattice
    }

    fn context_bigram_bonus(&self, prev_word_id: u32, word_id: u32, unigram: f32) -> f32 {
        let Some(dict) = self.dict() else {
            return 0.0;
        };
        if prev_word_id == u32::MAX || word_id == u32::MAX {
            return 0.0;
        }
        if let Some(bg) = dict.bigram_log_prob(prev_word_id, word_id) {
            let gain = bg - unigram;
            if gain > 0.0 {
                return CONTEXT_BIGRAM_MAX_BONUS.min(CONTEXT_BIGRAM_WEIGHT * gain);
            }
        }
        0.0
    }

    fn run_viterbi_n_best(
        &self,
        input: &str,
        arcs: &[Vec<WordArc>],
        k_best: usize,
        max_edits: i32,
        require_edit: bool,
        prev_word_id: u32,
    ) -> Vec<DecodedCandidate> {
        let bytes = input.as_bytes();
        let n = bytes.len();
        let start0 = skip_quotes(bytes, 0);
        let Some(dict) = self.dict() else {
            return Vec::new();
        };

        #[derive(Clone, Copy)]
        struct State {
            score: f32,
            prev_word_id: u32,
            prev_pos: i32,
            prev_state_idx: i32,
            arc_idx: i32,
            edits: u8,
            prev_syl_count: u8,
        }

        let mut dp: Vec<Vec<State>> = vec![Vec::new(); n + 1];
        dp[start0].push(State {
            score: 0.0,
            prev_word_id,
            prev_pos: -1,
            prev_state_idx: -1,
            arc_idx: -1,
            edits: 0,
            prev_syl_count: 0,
        });

        let arc_transition_score = |st: &State, arc: &WordArc| -> f32 {
            let mut lm = arc.unigram;
            let mut backed_off = false;
            if st.prev_pos >= 0 {
                if st.prev_word_id != u32::MAX && arc.word_id != u32::MAX {
                    if let Some(bg) = dict.bigram_log_prob(st.prev_word_id, arc.word_id) {
                        lm = bg;
                    } else {
                        lm = arc.unigram - BACKOFF_PENALTY;
                        backed_off = true;
                    }
                } else {
                    lm = arc.unigram - BACKOFF_PENALTY;
                    backed_off = true;
                }
            } else if st.prev_word_id != u32::MAX && arc.word_id != u32::MAX {
                lm += self.context_bigram_bonus(st.prev_word_id, arc.word_id, arc.unigram);
            }
            if backed_off && st.prev_syl_count == 1 && arc.syl_count == 1 {
                lm -= SINGLE_CHAR_BACKOFF_PENALTY;
            }
            lm - WORD_PENALTY - arc.extra_cost + arc.user_bonus
        };

        let unlimited_edits = max_edits < 0;
        let beam_cap = if unlimited_edits { 8 } else { BEAM_WIDTH };
        for pos in start0..n {
            if dp[pos].is_empty() {
                continue;
            }
            if dp[pos].len() > beam_cap {
                dp[pos].sort_by(|a, b| desc_f32(a.score, b.score));
                let mut pruned: Vec<State> = Vec::with_capacity(beam_cap);
                for &s in &dp[pos] {
                    let dup = pruned.iter().any(|p| {
                        p.prev_word_id == s.prev_word_id
                            && (p.prev_word_id != u32::MAX
                                || (p.prev_syl_count == 1) == (s.prev_syl_count == 1))
                            && (unlimited_edits || p.edits == s.edits)
                    });
                    if !dup {
                        pruned.push(s);
                        if pruned.len() >= beam_cap {
                            break;
                        }
                    }
                }
                dp[pos] = pruned;
            }

            let cur_len = dp[pos].len();
            for si in 0..cur_len {
                let st = dp[pos][si];
                for (ai, arc) in arcs[pos].iter().enumerate() {
                    if !unlimited_edits && (st.edits as i32 + arc.edits as i32) > max_edits {
                        continue;
                    }
                    let next_score = st.score + arc_transition_score(&st, arc);
                    let next_e = (st.edits as i32 + arc.edits as i32).min(255) as u8;
                    dp[arc.next_pos as usize].push(State {
                        score: next_score,
                        prev_word_id: arc.word_id,
                        prev_pos: pos as i32,
                        prev_state_idx: si as i32,
                        arc_idx: ai as i32,
                        edits: next_e,
                        prev_syl_count: arc.syl_count,
                    });
                }
            }
        }

        if dp[n].is_empty() {
            return Vec::new();
        }
        dp[n].sort_by(|a, b| desc_f32(a.score, b.score));

        let build_candidate = |rev_arcs: &[(usize, usize)], score: f32| -> DecodedCandidate {
            let mut cand = DecodedCandidate {
                score,
                raw_end: n,
                sentence: rev_arcs.len() > 1,
                exact_full: !rev_arcs.is_empty(),
                learned: rev_arcs.len() == 1,
                ..Default::default()
            };
            let mut prev_sep = false;
            let mut p_wid = u32::MAX;
            let mut p_syl_count = 0u8;
            let total = rev_arcs.len();
            for (step, &(pos, ai)) in rev_arcs.iter().rev().enumerate() {
                let a = &arcs[pos][ai];
                let has_bg = p_wid != u32::MAX
                    && a.word_id != u32::MAX
                    && dict.bigram_log_prob(p_wid, a.word_id).is_some();
                if p_syl_count == 1 && a.syl_count == 1 && !has_bg {
                    cand.has_single_char_backoff = true;
                }
                if total >= 2 && step + 1 == total {
                    if a.syl_count == 1 && !has_bg {
                        cand.backed_off_tail_char_id = a.word_id;
                    }
                    if a.syl_count >= 2 && p_syl_count == 1 && a.word_id != u32::MAX {
                        cand.single_prev_tail_word_id = a.word_id;
                    }
                }
                p_wid = a.word_id;
                p_syl_count = a.syl_count;
                if step == 0 {
                    cand.first_word_bytes = a.text.len().min(255) as u8;
                    cand.first_word_syls = a.syl_count;
                }
                cand.last_word_bytes = a.text.len().min(255) as u8;
                cand.text.push_str(&a.text);
                if !cand.preedit.is_empty() {
                    cand.preedit.push(if prev_sep { '\'' } else { ' ' });
                }
                cand.preedit.push_str(&a.preedit);
                prev_sep = a.ends_with_sep;
                if !cand.canonical_code.is_empty() {
                    cand.canonical_code.push(' ');
                }
                cand.canonical_code.push_str(&a.canonical_code);
                if !a.exact_full {
                    cand.exact_full = false;
                }
                if !a.learned {
                    cand.learned = false;
                }
                if a.edits > 0 {
                    cand.has_slip = true;
                }
                if a.has_passthrough {
                    cand.has_passthrough = true;
                }
            }
            cand
        };

        let mut results: Vec<DecodedCandidate> = Vec::new();
        let mut seen_texts: HashSet<String> = HashSet::new();

        // 1. Direct forward Viterbi paths
        let forward_cap = k_best.min(16);
        let reconstruct_direct = |i: usize,
                                  results: &mut Vec<DecodedCandidate>,
                                  seen_texts: &mut HashSet<String>| {
            if require_edit && dp[n][i].edits == 0 {
                return;
            }
            let mut rev: Vec<(usize, usize)> = Vec::new();
            let mut pos = n as i32;
            let mut si = i as i32;
            while pos > start0 as i32 {
                let st = dp[pos as usize][si as usize];
                if st.prev_pos < 0 || st.arc_idx < 0 || st.prev_state_idx < 0 {
                    rev.clear();
                    break;
                }
                rev.push((st.prev_pos as usize, st.arc_idx as usize));
                pos = st.prev_pos;
                si = st.prev_state_idx;
            }
            if pos == start0 as i32 && !rev.is_empty() {
                let cand = build_candidate(&rev, dp[n][i].score);
                if seen_texts.insert(cand.text.clone()) {
                    results.push(cand);
                }
            }
        };
        for i in 0..dp[n].len() {
            if results.len() >= forward_cap {
                break;
            }
            reconstruct_direct(i, &mut results, &mut seen_texts);
        }

        // 2. Bounded backward A* N-Best search
        if results.len() < k_best {
            struct BackNode {
                f_score: f32,
                suffix_score: f32,
                pos: usize,
                state_idx: usize,
                suffix_edits: u8,
                order: u64,
                rev_arcs: Vec<(usize, usize)>,
            }
            impl PartialEq for BackNode {
                fn eq(&self, other: &Self) -> bool {
                    self.f_score == other.f_score && self.order == other.order
                }
            }
            impl Eq for BackNode {}
            impl PartialOrd for BackNode {
                fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                    Some(self.cmp(other))
                }
            }
            impl Ord for BackNode {
                fn cmp(&self, other: &Self) -> Ordering {
                    if self.f_score > other.f_score {
                        Ordering::Greater
                    } else if self.f_score < other.f_score {
                        Ordering::Less
                    } else {
                        other.order.cmp(&self.order)
                    }
                }
            }

            let mut pq: BinaryHeap<BackNode> = BinaryHeap::new();
            let mut next_order = 0u64;
            let mut seeded_term_arcs: HashSet<u64> = HashSet::new();
            let max_seeds = (k_best * 2).max(32);
            for (i, st) in dp[n].iter().enumerate() {
                if seeded_term_arcs.len() >= max_seeds {
                    break;
                }
                if st.prev_pos < 0 || st.arc_idx < 0 {
                    continue;
                }
                let key = ((st.prev_pos as u32 as u64) << 32) | (st.arc_idx as u32 as u64);
                if !seeded_term_arcs.insert(key) {
                    continue;
                }
                pq.push(BackNode {
                    f_score: st.score,
                    suffix_score: 0.0,
                    pos: n,
                    state_idx: i,
                    suffix_edits: 0,
                    order: next_order,
                    rev_arcs: Vec::new(),
                });
                next_order += 1;
            }

            let mut expansions = 0usize;
            let max_expansions = (n * 16).clamp(256, 1024);

            while let Some(cur) = pq.pop() {
                if results.len() >= k_best || expansions >= max_expansions {
                    break;
                }
                expansions += 1;

                if cur.pos == start0 {
                    if require_edit && cur.suffix_edits == 0 {
                        continue;
                    }
                    let cand = build_candidate(&cur.rev_arcs, cur.f_score);
                    if seen_texts.insert(cand.text.clone()) {
                        results.push(cand);
                    }
                    continue;
                }

                let st = dp[cur.pos][cur.state_idx];
                if st.prev_pos < 0 || st.arc_idx < 0 {
                    continue;
                }
                let ppos = st.prev_pos as usize;
                let a = &arcs[ppos][st.arc_idx as usize];
                let prev_states = &dp[ppos];
                for (psi, pst) in prev_states.iter().enumerate().take(beam_cap) {
                    if !unlimited_edits
                        && (pst.edits as i32 + a.edits as i32 + cur.suffix_edits as i32) > max_edits
                    {
                        continue;
                    }
                    let step_score = arc_transition_score(pst, a);
                    let new_suffix = cur.suffix_score + step_score;
                    let new_f = pst.score + new_suffix;
                    let mut rev = cur.rev_arcs.clone();
                    rev.push((ppos, st.arc_idx as usize));
                    pq.push(BackNode {
                        f_score: new_f,
                        suffix_score: new_suffix,
                        pos: ppos,
                        state_idx: psi,
                        suffix_edits: cur.suffix_edits.saturating_add(a.edits),
                        order: next_order,
                        rev_arcs: rev,
                    });
                    next_order += 1;
                }
            }
        }

        for i in 0..dp[n].len() {
            if results.len() >= k_best {
                break;
            }
            reconstruct_direct(i, &mut results, &mut seen_texts);
        }

        results.sort_by(|a, b| desc_f32(a.score, b.score));
        results
    }

    fn is_common_exact_single_syllable(
        &self,
        dag: &[Vec<SylArc>],
        start0: usize,
        n: usize,
    ) -> bool {
        if start0 >= dag.len() {
            return false;
        }
        dag[start0].iter().any(|sa| {
            sa.kind == ARC_EXACT
                && sa.next_pos as usize == n
                && (sa.syl_id as usize) < self.syl_best_unigram.len()
                && self.syl_best_unigram[sa.syl_id as usize] > -12.0
        })
    }

    fn is_suspect(top: &DecodedCandidate) -> bool {
        if top.has_passthrough {
            return true;
        }
        let mut lone = false;
        let mut full = false;
        let mut last = "";
        for tok in top.preedit.split(|c| c == ' ' || c == '\'') {
            if tok.is_empty() {
                continue;
            }
            if !last.is_empty() {
                if last.len() == 1 && !matches!(last.as_bytes()[0], b'a' | b'e' | b'o') {
                    lone = true;
                }
                if last.len() > 1 {
                    full = true;
                }
            }
            last = tok;
        }
        lone && (full || last.len() > 1)
    }

    /// Full synchronous decode for active raw input (after any locked partial picks).
    pub fn decode(
        &self,
        active_input: &str,
        store: Option<&UserStore>,
        max_candidates: i32,
        include_emoji: bool,
        prev_word_id: u32,
    ) -> Vec<DecodedCandidate> {
        let mut out: Vec<DecodedCandidate> = Vec::new();
        let Some(dict) = self.dict() else {
            return out;
        };
        if active_input.is_empty() || !active_input.is_ascii() || max_candidates <= 0 {
            return out;
        }
        let max_cands = max_candidates as usize;
        let bytes = active_input.as_bytes();
        let n = bytes.len();
        let start0 = skip_quotes(bytes, 0);
        if start0 >= n {
            return out;
        }

        // --- Pass 1 ---
        let dag1 = self.parse_syllables(active_input, false);
        let lattice1 =
            self.build_word_lattice(active_input, &dag1, store, false, 2, false, prev_word_id);
        let mut full =
            self.run_viterbi_n_best(active_input, &lattice1, MAX_FULL_BEST, 0, false, prev_word_id);

        // --- Pass 2 ---
        let mut dag2: Vec<Vec<SylArc>> = Vec::new();
        let mut lattice2: Vec<Vec<WordArc>> = Vec::new();
        if full.is_empty() || Self::is_suspect(&full[0]) {
            dag2 = self.parse_syllables(active_input, true);
            lattice2 =
                self.build_word_lattice(active_input, &dag2, store, true, 1, false, prev_word_id);
            let corr = self.run_viterbi_n_best(active_input, &lattice2, 4, 2, true, prev_word_id);
            if !corr.is_empty() {
                let p1_exact = !full.is_empty()
                    && full[0].exact_full
                    && !full[0].sentence
                    && !full[0].has_passthrough;
                let mut merged = Vec::with_capacity(full.len() + corr.len());
                if p1_exact {
                    merged.extend(full);
                    merged.extend(corr);
                } else {
                    let mut used = vec![false; corr.len()];
                    for (i, c) in corr.iter().enumerate() {
                        if full.is_empty() || c.score > full[0].score {
                            merged.push(c.clone());
                            used[i] = true;
                        }
                    }
                    merged.extend(full);
                    for (i, c) in corr.into_iter().enumerate() {
                        if !used[i] {
                            merged.push(c);
                        }
                    }
                }
                full = merged;
            }
        }
        full.retain(|c| !c.has_passthrough);
        let pass2_won = !lattice2.is_empty() && !full.is_empty() && full[0].has_slip;

        let mut seen: HashSet<String> = HashSet::new();
        let push_unique =
            |out: &mut Vec<DecodedCandidate>, seen: &mut HashSet<String>, c: DecodedCandidate| {
                if out.len() >= max_cands {
                    return;
                }
                if seen.insert(c.text.clone()) {
                    out.push(c);
                }
            };

        // Pin exact full-span learned / My words at rank 0 (#510)
        {
            let mut pinned: Vec<&WordArc> = lattice1[start0]
                .iter()
                .filter(|a| a.next_pos as usize == n && a.learned)
                .collect();
            pinned.sort_by(|a, b| {
                let sa = a.user_bonus - a.extra_cost;
                let sb = b.user_bonus - b.extra_cost;
                desc_f32(sa, sb).then_with(|| a.text.cmp(&b.text))
            });
            for a in pinned {
                push_unique(
                    &mut out,
                    &mut seen,
                    DecodedCandidate {
                        text: a.text.clone(),
                        preedit: a.preedit.clone(),
                        canonical_code: a.canonical_code.clone(),
                        raw_end: n,
                        score: a.unigram + a.user_bonus,
                        learned: true,
                        exact_full: a.exact_full,
                        ..Default::default()
                    },
                );
            }
        }

        let compact = strip_quotes(active_input);
        let is_common_single_syl = self.is_common_exact_single_syllable(&dag1, start0, n);

        let start_arc_eff = |a: &WordArc| -> f32 {
            a.unigram + self.context_bigram_bonus(prev_word_id, a.word_id, a.unigram)
                - a.extra_cost
                + a.user_bonus
        };

        let mut full_arcs: Vec<&WordArc> = Vec::new();
        let mut has_exact_single_word = false;
        let mut has_slip_single_word = false;
        let mut has_latin_single_word = false;
        let mut best_single_word_score = f32::NEG_INFINITY;
        let mut best_exact_single_word_score = f32::NEG_INFINITY;
        let mut best_latin_single_word_score = f32::NEG_INFINITY;
        let mut best_exact_single_word_arc: Option<&WordArc> = None;

        for a in &lattice1[start0] {
            if a.next_pos as usize == n && !a.has_passthrough {
                full_arcs.push(a);
                let arc_score = start_arc_eff(a) - WORD_PENALTY;
                best_single_word_score = best_single_word_score.max(arc_score);
                if a.is_latin {
                    has_latin_single_word = true;
                    best_latin_single_word_score = best_latin_single_word_score.max(arc_score);
                }
                if a.exact_full {
                    has_exact_single_word = true;
                    if best_exact_single_word_arc.is_none()
                        || arc_score > best_exact_single_word_score
                    {
                        best_exact_single_word_score = arc_score;
                        best_exact_single_word_arc = Some(a);
                    }
                }
            }
        }
        if pass2_won {
            for a in &lattice2[start0] {
                if a.next_pos as usize == n && !a.has_passthrough && a.edits > 0 {
                    full_arcs.push(a);
                    has_slip_single_word = true;
                    best_single_word_score =
                        best_single_word_score.max(start_arc_eff(a) - WORD_PENALTY);
                }
            }
        }
        full_arcs.sort_by(|a, b| desc_f32(start_arc_eff(a), start_arc_eff(b)));

        let collect_deep_full = || -> Vec<DecodedCandidate> {
            struct DeepFrame {
                trie_target: u32,
                pos: usize,
                depth: u8,
                edits: u8,
                cost: f32,
                exact_full: bool,
                preedit: String,
                code: String,
            }
            let mut deep_full = Vec::new();
            let mut walk_dag = |dag: &[Vec<SylArc>], max_edits: u8, require_slip: bool| {
                let mut dstack = vec![DeepFrame {
                    trie_target: 0,
                    pos: start0,
                    depth: 0,
                    edits: 0,
                    cost: 0.0,
                    exact_full: true,
                    preedit: String::new(),
                    code: String::new(),
                }];
                while let Some(f) = dstack.pop() {
                    if f.pos == n && f.depth > 0 {
                        if require_slip && f.edits == 0 {
                            continue;
                        }
                        let (pstart, pcount) = dict.postings_range(f.trie_target);
                        for i in 0..pcount {
                            let packed = dict.posting_at(pstart + i);
                            let wid = posting_word_id(packed);
                            let uni = dict.word_unigram(wid);
                            let rpen = posting_reading_penalty(packed);
                            let bg_wid = if f.depth == 1 && rpen > 0.5 {
                                u32::MAX
                            } else {
                                wid
                            };
                            let eff = uni + self.context_bigram_bonus(prev_word_id, bg_wid, uni)
                                - rpen
                                - f.cost;
                            deep_full.push(DecodedCandidate {
                                text: dict.word_text(wid),
                                preedit: f.preedit.clone(),
                                canonical_code: f.code.clone(),
                                raw_end: n,
                                score: eff,
                                exact_full: f.exact_full,
                                has_slip: f.edits > 0,
                                ..Default::default()
                            });
                        }
                        continue;
                    }
                    if f.pos >= n || f.depth >= MAX_WORD_SYLS || (f.trie_target & TRIE_LEAF_BIT) != 0
                    {
                        continue;
                    }
                    for sa in &dag[f.pos] {
                        if sa.kind != ARC_EXACT
                            && sa.kind != ARC_FUZZY
                            && !(max_edits > 0
                                && sa.kind == ARC_SLIP
                                && f.edits.saturating_add(sa.edits) <= max_edits)
                        {
                            continue;
                        }
                        let Some(next_tgt) = dict.trie_step(f.trie_target, sa.syl_id) else {
                            continue;
                        };
                        let raw_span = &active_input[sa.start as usize..sa.end as usize];
                        let syl_txt = dict.syllable_text(sa.syl_id);
                        let next_pre = if f.preedit.is_empty() {
                            raw_span.to_owned()
                        } else {
                            format!("{} {}", f.preedit, raw_span)
                        };
                        let next_code = if f.code.is_empty() {
                            syl_txt.to_owned()
                        } else {
                            format!("{} {}", f.code, syl_txt)
                        };
                        dstack.push(DeepFrame {
                            trie_target: next_tgt,
                            pos: sa.next_pos as usize,
                            depth: f.depth + 1,
                            edits: f.edits.saturating_add(sa.edits),
                            cost: f.cost + sa.cost,
                            exact_full: f.exact_full && (sa.kind == ARC_EXACT),
                            preedit: next_pre,
                            code: next_code,
                        });
                    }
                }
            };
            walk_dag(&dag1, 0, false);
            if pass2_won && !dag2.is_empty() {
                walk_dag(&dag2, 1, true);
            }
            deep_full.sort_by(|a, b| desc_f32(a.score, b.score));
            deep_full
        };

        let top_syls = if !full.is_empty() {
            full[0]
                .preedit
                .split(|c| c == ' ' || c == '\'')
                .filter(|t| !t.is_empty())
                .count()
        } else {
            0
        };

        let mut deep_full_cache: Option<Vec<DecodedCandidate>> = None;
        let mut deferred_one_two: Vec<DecodedCandidate> = Vec::new();
        let mut deferred_sent: Vec<DecodedCandidate> = Vec::new();

        if is_common_single_syl {
            let mut exact_emitted = 0usize;
            for a in &full_arcs {
                if !a.exact_full {
                    continue;
                }
                let eff = start_arc_eff(a);
                if exact_emitted >= 4 || eff < COMMON_SINGLE_CHAR_FLOOR {
                    break;
                }
                let before = out.len();
                push_unique(
                    &mut out,
                    &mut seen,
                    DecodedCandidate {
                        text: a.text.clone(),
                        preedit: a.preedit.clone(),
                        canonical_code: a.canonical_code.clone(),
                        raw_end: n,
                        score: eff,
                        learned: a.learned,
                        exact_full: a.exact_full,
                        has_slip: a.edits > 0,
                        ..Default::default()
                    },
                );
                if out.len() > before {
                    exact_emitted += 1;
                }
            }
            for a in &full_arcs {
                push_unique(
                    &mut out,
                    &mut seen,
                    DecodedCandidate {
                        text: a.text.clone(),
                        preedit: a.preedit.clone(),
                        canonical_code: a.canonical_code.clone(),
                        raw_end: n,
                        score: start_arc_eff(a),
                        learned: a.learned,
                        exact_full: a.exact_full,
                        has_slip: a.edits > 0,
                        ..Default::default()
                    },
                );
            }
            for c in &full {
                if !c.sentence {
                    push_unique(&mut out, &mut seen, c.clone());
                }
            }
        } else {
            let has_full_single_word = has_exact_single_word || has_slip_single_word;
            let pure_sentence = !full.is_empty() && full[0].sentence && !has_full_single_word;
            if pure_sentence {
                if top_syls == 3 {
                    const ONE_TWO_HEAD_FLOOR: f32 = 4.5;
                    let mut best_by_word2: HashMap<String, DecodedCandidate> = HashMap::new();
                    let mut best_by_word1: HashMap<String, DecodedCandidate> = HashMap::new();
                    for a1 in &lattice1[start0] {
                        if !a1.exact_full || a1.has_passthrough || a1.next_pos as usize >= n {
                            continue;
                        }
                        if a1.syl_count == 1 {
                            for a2 in &lattice1[a1.next_pos as usize] {
                                if a2.syl_count != 2
                                    || !a2.exact_full
                                    || a2.has_passthrough
                                    || a2.next_pos as usize != n
                                {
                                    continue;
                                }
                                let mut lm2 = a2.unigram - BACKOFF_PENALTY;
                                if a1.word_id != u32::MAX && a2.word_id != u32::MAX {
                                    if let Some(bg) = dict.bigram_log_prob(a1.word_id, a2.word_id) {
                                        lm2 = bg;
                                    }
                                }
                                let sc = (start_arc_eff(a1) - WORD_PENALTY)
                                    + (lm2 - WORD_PENALTY - a2.extra_cost + a2.user_bonus);
                                let replace = best_by_word2
                                    .get(&a2.text)
                                    .is_none_or(|cur| sc > cur.score);
                                if replace {
                                    best_by_word2.insert(
                                        a2.text.clone(),
                                        DecodedCandidate {
                                            text: format!("{}{}", a1.text, a2.text),
                                            preedit: format!("{} {}", a1.preedit, a2.preedit),
                                            canonical_code: format!(
                                                "{} {}",
                                                a1.canonical_code, a2.canonical_code
                                            ),
                                            raw_end: n,
                                            score: sc,
                                            sentence: true,
                                            exact_full: true,
                                            ..Default::default()
                                        },
                                    );
                                }
                            }
                        } else if a1.syl_count == 2 {
                            for a2 in &lattice1[a1.next_pos as usize] {
                                if a2.syl_count != 1
                                    || !a2.exact_full
                                    || a2.has_passthrough
                                    || a2.next_pos as usize != n
                                {
                                    continue;
                                }
                                let mut lm2 = a2.unigram - BACKOFF_PENALTY;
                                if a1.word_id != u32::MAX && a2.word_id != u32::MAX {
                                    if let Some(bg) = dict.bigram_log_prob(a1.word_id, a2.word_id) {
                                        lm2 = bg;
                                    }
                                }
                                let sc = (start_arc_eff(a1) - WORD_PENALTY)
                                    + (lm2 - WORD_PENALTY - a2.extra_cost + a2.user_bonus);
                                let replace = best_by_word1
                                    .get(&a1.text)
                                    .is_none_or(|cur| sc > cur.score);
                                if replace {
                                    best_by_word1.insert(
                                        a1.text.clone(),
                                        DecodedCandidate {
                                            text: format!("{}{}", a1.text, a2.text),
                                            preedit: format!("{} {}", a1.preedit, a2.preedit),
                                            canonical_code: format!(
                                                "{} {}",
                                                a1.canonical_code, a2.canonical_code
                                            ),
                                            raw_end: n,
                                            score: sc,
                                            sentence: true,
                                            exact_full: true,
                                            ..Default::default()
                                        },
                                    );
                                }
                            }
                        }
                    }
                    let best_struct_score =
                        |m: &HashMap<String, DecodedCandidate>, txt: &str| -> f32 {
                            let mut best = f32::NEG_INFINITY;
                            for c in m.values() {
                                if c.text == txt && c.score > best {
                                    best = c.score;
                                }
                            }
                            best
                        };
                    let sort_pool = |m: HashMap<String, DecodedCandidate>| -> Vec<DecodedCandidate> {
                        let mut v: Vec<DecodedCandidate> = m.into_values().collect();
                        v.sort_by(|a, b| {
                            desc_f32(a.score, b.score).then_with(|| a.text.cmp(&b.text))
                        });
                        v
                    };
                    let top_one_two_sc = best_struct_score(&best_by_word2, &full[0].text);
                    let top_two_one_sc = best_struct_score(&best_by_word1, &full[0].text);
                    let top_is_one_two = top_one_two_sc.is_finite()
                        && (!top_two_one_sc.is_finite() || top_one_two_sc >= top_two_one_sc);
                    let one_two = sort_pool(best_by_word2);
                    let two_one = sort_pool(best_by_word1);
                    let opposite = if top_is_one_two { &two_one } else { &one_two };

                    push_unique(&mut out, &mut seen, full[0].clone());
                    let mut emitted_opposite_head = false;
                    let mut opp_idx = 0usize;
                    let head_floor = full[0].score - ONE_TWO_HEAD_FLOOR;
                    while opp_idx < opposite.len() {
                        if opposite[opp_idx].text == full[0].text {
                            opp_idx += 1;
                            continue;
                        }
                        if opposite[opp_idx].score < head_floor {
                            break;
                        }
                        push_unique(&mut out, &mut seen, opposite[opp_idx].clone());
                        emitted_opposite_head = true;
                        opp_idx += 1;
                        break;
                    }
                    if !emitted_opposite_head && full.len() > 1 {
                        push_unique(&mut out, &mut seen, full[1].clone());
                    }
                    if top_is_one_two {
                        let same_floor = full[0].score - ONE_TWO_TAIL_WINDOW;
                        for c in &one_two {
                            if c.text == full[0].text {
                                continue;
                            }
                            if c.score < same_floor {
                                break;
                            }
                            deferred_one_two.push(c.clone());
                            break;
                        }
                        if emitted_opposite_head && !opposite.is_empty() {
                            let opp_floor = (opposite[0].score - ONE_TWO_TAIL_WINDOW)
                                .max(full[0].score - (ONE_TWO_HEAD_FLOOR + ONE_TWO_TAIL_WINDOW));
                            while opp_idx < opposite.len() && deferred_one_two.len() < 2 {
                                if opposite[opp_idx].score < opp_floor {
                                    break;
                                }
                                if opposite[opp_idx].text != full[0].text {
                                    deferred_one_two.push(opposite[opp_idx].clone());
                                }
                                opp_idx += 1;
                            }
                        }
                    } else if emitted_opposite_head && !opposite.is_empty() {
                        let tail_floor = (opposite[0].score - ONE_TWO_TAIL_WINDOW)
                            .max(full[0].score - (ONE_TWO_HEAD_FLOOR + ONE_TWO_TAIL_WINDOW));
                        while opp_idx < opposite.len() && deferred_one_two.len() < 2 {
                            if opposite[opp_idx].score < tail_floor {
                                break;
                            }
                            if opposite[opp_idx].text != full[0].text {
                                deferred_one_two.push(opposite[opp_idx].clone());
                            }
                            opp_idx += 1;
                        }
                    }
                } else {
                    const HEAD_SENTENCE_FLOOR: f32 = 3.5;
                    const HEAD_MAX_SCORE_GAP: f32 = 10.0;
                    let head_sent: usize = if top_syls >= 4 { 4 } else { 1 };
                    let mut sent_emitted = 0usize;
                    let mut emitted_backed_off_tail_char = false;
                    let mut seen_single_prev_tail_words: HashSet<u32> = HashSet::new();
                    let mut seen_prefix_no_last_char: HashMap<String, i32> = HashMap::new();
                    fn prefix_no_last_char(c: &DecodedCandidate) -> Option<&str> {
                        let lw = c.last_word_bytes as usize;
                        if lw == 0 || lw >= c.text.len() || lw > 4 {
                            return None;
                        }
                        let cut = c.text.len() - lw;
                        c.text.is_char_boundary(cut).then(|| &c.text[..cut])
                    }
                    let mut deferred_dup_tail: Vec<DecodedCandidate> = Vec::new();
                    let mut deferred_weak_backoff: Vec<DecodedCandidate> = Vec::new();
                    for item in &full {
                        if item.sentence {
                            if sent_emitted >= head_sent {
                                deferred_sent.push(item.clone());
                                continue;
                            }
                            if sent_emitted > 0 && item.score < full[0].score - HEAD_MAX_SCORE_GAP {
                                deferred_weak_backoff.push(item.clone());
                                continue;
                            }
                            if sent_emitted > 0
                                && !full[0].has_single_char_backoff
                                && item.has_single_char_backoff
                                && item.score < full[0].score - HEAD_SENTENCE_FLOOR
                            {
                                deferred_weak_backoff.push(item.clone());
                                continue;
                            }
                            if head_sent > 1 && item.backed_off_tail_char_id != u32::MAX {
                                if emitted_backed_off_tail_char {
                                    deferred_dup_tail.push(item.clone());
                                    continue;
                                }
                                emitted_backed_off_tail_char = true;
                            } else if head_sent > 1
                                && item.single_prev_tail_word_id != u32::MAX
                                && !seen_single_prev_tail_words
                                    .insert(item.single_prev_tail_word_id)
                            {
                                deferred_dup_tail.push(item.clone());
                                continue;
                            }
                            if head_sent > 1 {
                                if let Some(pfx) = prefix_no_last_char(item) {
                                    let cnt =
                                        seen_prefix_no_last_char.entry(pfx.to_owned()).or_insert(0);
                                    if *cnt >= 2 {
                                        deferred_dup_tail.push(item.clone());
                                        continue;
                                    }
                                    *cnt += 1;
                                }
                            }
                            sent_emitted += 1;
                        }
                        push_unique(&mut out, &mut seen, item.clone());
                    }
                    let mut dup_idx = 0usize;
                    while sent_emitted < head_sent && dup_idx < deferred_dup_tail.len() {
                        push_unique(&mut out, &mut seen, deferred_dup_tail[dup_idx].clone());
                        dup_idx += 1;
                        sent_emitted += 1;
                    }

                    if head_sent >= 4 && out.len() >= 4 {
                        fn pfx_no_last(c: &DecodedCandidate) -> Option<&str> {
                            let lw = c.last_word_bytes as usize;
                            if lw == 0 || lw >= c.text.len() {
                                return None;
                            }
                            let cut = c.text.len() - lw;
                            c.text.is_char_boundary(cut).then(|| &c.text[..cut])
                        }
                        fn lead_word(c: &DecodedCandidate) -> Option<&str> {
                            let fw = c.first_word_bytes as usize;
                            if c.first_word_syls < 2 || fw == 0 || fw >= c.text.len() {
                                return None;
                            }
                            c.text.is_char_boundary(fw).then(|| &c.text[..fw])
                        }
                        let p0 = pfx_no_last(&out[0]).map(str::to_owned);
                        let lw0 = if top_syls == 4 {
                            lead_word(&out[0]).map(str::to_owned)
                        } else {
                            None
                        };
                        let all_same_prefix = p0.as_deref().is_some_and(|p| {
                            pfx_no_last(&out[1]) == Some(p)
                                && pfx_no_last(&out[2]) == Some(p)
                                && pfx_no_last(&out[3]) == Some(p)
                        });
                        let all_same_lead = lw0.as_deref().is_some_and(|lw| {
                            out[1].text.starts_with(lw)
                                && out[2].text.starts_with(lw)
                                && out[3].text.starts_with(lw)
                        });
                        if all_same_prefix || all_same_lead {
                            const DISTINCT_PREFIX_GAP: f32 = 8.5;
                            for c in &full {
                                if !c.sentence || seen.contains(&c.text) {
                                    continue;
                                }
                                if c.score < full[0].score - DISTINCT_PREFIX_GAP {
                                    break;
                                }
                                let distinct = if all_same_lead {
                                    lw0.as_deref().is_some_and(|lw| !c.text.starts_with(lw))
                                } else {
                                    match (pfx_no_last(c), p0.as_deref()) {
                                        (Some(pc), Some(p)) => pc != p,
                                        _ => false,
                                    }
                                };
                                if distinct {
                                    let old = std::mem::replace(&mut out[3], c.clone());
                                    seen.remove(&old.text);
                                    deferred_sent.push(old);
                                    seen.insert(out[3].text.clone());
                                    break;
                                }
                            }
                        }
                    }

                    if self.fuzzy_mask != 0 && head_sent > 1 && !out.is_empty() {
                        let head_check = out.len().min(head_sent);
                        let mut exact_count = 0usize;
                        let mut exact_seen_prefix: HashSet<String> = HashSet::new();
                        for hi in out.iter().take(head_check) {
                            if hi.exact_full {
                                exact_count += 1;
                                if let Some(pfx) = prefix_no_last_char(hi) {
                                    exact_seen_prefix.insert(pfx.to_owned());
                                }
                            }
                        }
                        let target_exact = 2usize.min(head_sent - 1);
                        if exact_count < target_exact {
                            let need = target_exact - exact_count;
                            let mut exact_cands: Vec<DecodedCandidate> = Vec::new();
                            let mut ex_fallback: Vec<DecodedCandidate> = Vec::new();
                            let mut ex_single_tail: HashSet<u32> = HashSet::new();
                            let pick_exact_from = |src: &[DecodedCandidate],
                                                   exact_cands: &mut Vec<DecodedCandidate>,
                                                   ex_fallback: &mut Vec<DecodedCandidate>,
                                                   ex_single_tail: &mut HashSet<u32>,
                                                   exact_seen_prefix: &mut HashSet<String>| {
                                for c in src {
                                    if !c.exact_full || seen.contains(&c.text) {
                                        continue;
                                    }
                                    if exact_cands.iter().any(|e| e.text == c.text) {
                                        continue;
                                    }
                                    if c.backed_off_tail_char_id != u32::MAX {
                                        if ex_fallback.len() < need {
                                            ex_fallback.push(c.clone());
                                        }
                                        continue;
                                    }
                                    if c.single_prev_tail_word_id != u32::MAX
                                        && !ex_single_tail.insert(c.single_prev_tail_word_id)
                                    {
                                        continue;
                                    }
                                    if let Some(pfx) = prefix_no_last_char(c) {
                                        if !exact_seen_prefix.insert(pfx.to_owned()) {
                                            if ex_fallback.len() < need {
                                                ex_fallback.push(c.clone());
                                            }
                                            continue;
                                        }
                                    }
                                    exact_cands.push(c.clone());
                                    if exact_cands.len() >= need {
                                        break;
                                    }
                                }
                            };
                            pick_exact_from(
                                &full,
                                &mut exact_cands,
                                &mut ex_fallback,
                                &mut ex_single_tail,
                                &mut exact_seen_prefix,
                            );
                            if exact_cands.len() < need {
                                let exact_lat: Vec<Vec<WordArc>> = lattice1
                                    .iter()
                                    .map(|v| v.iter().filter(|a| a.exact_full).cloned().collect())
                                    .collect();
                                let exact_full = self.run_viterbi_n_best(
                                    active_input,
                                    &exact_lat,
                                    MAX_FULL_BEST,
                                    0,
                                    false,
                                    prev_word_id,
                                );
                                pick_exact_from(
                                    &exact_full,
                                    &mut exact_cands,
                                    &mut ex_fallback,
                                    &mut ex_single_tail,
                                    &mut exact_seen_prefix,
                                );
                            }
                            for fb in ex_fallback {
                                if exact_cands.len() >= need {
                                    break;
                                }
                                if !exact_cands.iter().any(|e| e.text == fb.text) {
                                    exact_cands.push(fb);
                                }
                            }
                            let mut ei = 0usize;
                            while ei < exact_cands.len() && out.len() < head_sent {
                                push_unique(&mut out, &mut seen, exact_cands[ei].clone());
                                ei += 1;
                            }
                            for slot in (2..=head_check).rev() {
                                if ei >= exact_cands.len() {
                                    break;
                                }
                                let idx = slot - 1;
                                if idx < out.len() && !out[idx].exact_full {
                                    let old = std::mem::replace(&mut out[idx], exact_cands[ei].clone());
                                    seen.remove(&old.text);
                                    deferred_sent.push(old);
                                    seen.insert(out[idx].text.clone());
                                    ei += 1;
                                }
                            }
                        }
                    }

                    for c in deferred_dup_tail.into_iter().skip(dup_idx) {
                        deferred_sent.push(c);
                    }
                    deferred_sent.extend(deferred_weak_backoff);
                }
                if !has_exact_single_word || self.fuzzy_mask != 0 {
                    for a in &full_arcs {
                        if out.len() >= HEAD_FULL_MULTI_WORDS {
                            break;
                        }
                        push_unique(
                            &mut out,
                            &mut seen,
                            DecodedCandidate {
                                text: a.text.clone(),
                                preedit: a.preedit.clone(),
                                canonical_code: a.canonical_code.clone(),
                                raw_end: n,
                                score: start_arc_eff(a),
                                learned: a.learned,
                                exact_full: a.exact_full,
                                has_slip: a.edits > 0,
                                ..Default::default()
                            },
                        );
                    }
                }
            } else {
                if let Some(a) = best_exact_single_word_arc {
                    if self.fuzzy_mask == 0
                        && !full.is_empty()
                        && full[0].sentence
                        && full[0].score < best_exact_single_word_score + WORD_OVER_SYNTHETIC_MARGIN
                    {
                        push_unique(
                            &mut out,
                            &mut seen,
                            DecodedCandidate {
                                text: a.text.clone(),
                                preedit: a.preedit.clone(),
                                canonical_code: a.canonical_code.clone(),
                                raw_end: n,
                                score: start_arc_eff(a),
                                learned: a.learned,
                                exact_full: a.exact_full,
                                has_slip: a.edits > 0,
                                ..Default::default()
                            },
                        );
                    }
                }
                let has_exact_multi_syl_word = has_exact_single_word
                    && best_exact_single_word_arc.is_some_and(|a| a.preedit.contains(' '));
                let mut emitted_synthetic = false;
                for c in &full {
                    if out.len() >= HEAD_FULL_MULTI_WORDS {
                        break;
                    }
                    if has_exact_multi_syl_word
                        && self.fuzzy_mask == 0
                        && !c.exact_full
                        && !c.has_slip
                        && !c.canonical_code.is_empty()
                    {
                        continue;
                    }
                    if c.sentence {
                        if emitted_synthetic {
                            continue;
                        }
                        if has_full_single_word {
                            let matches_mode = if has_exact_single_word {
                                c.exact_full
                            } else {
                                c.has_slip
                            };
                            if !matches_mode
                                || c.score < best_single_word_score - SYNTHETIC_VS_WORD_MARGIN
                            {
                                continue;
                            }
                        } else if has_latin_single_word
                            && c.score < best_latin_single_word_score - SYNTHETIC_VS_WORD_MARGIN
                        {
                            continue;
                        }
                        emitted_synthetic = true;
                    }
                    push_unique(&mut out, &mut seen, c.clone());
                }
                for a in &full_arcs {
                    if out.len() >= HEAD_FULL_MULTI_WORDS {
                        break;
                    }
                    if has_exact_single_word && !a.exact_full {
                        continue;
                    }
                    push_unique(
                        &mut out,
                        &mut seen,
                        DecodedCandidate {
                            text: a.text.clone(),
                            preedit: a.preedit.clone(),
                            canonical_code: a.canonical_code.clone(),
                            raw_end: n,
                            score: start_arc_eff(a),
                            learned: a.learned,
                            exact_full: a.exact_full,
                            has_slip: a.edits > 0,
                            ..Default::default()
                        },
                    );
                }
                if !has_exact_single_word || self.fuzzy_mask != 0 {
                    for a in &full_arcs {
                        if out.len() >= HEAD_FULL_MULTI_WORDS {
                            break;
                        }
                        push_unique(
                            &mut out,
                            &mut seen,
                            DecodedCandidate {
                                text: a.text.clone(),
                                preedit: a.preedit.clone(),
                                canonical_code: a.canonical_code.clone(),
                                raw_end: n,
                                score: start_arc_eff(a),
                                learned: a.learned,
                                exact_full: a.exact_full,
                                has_slip: a.edits > 0,
                                ..Default::default()
                            },
                        );
                    }
                }
                if has_exact_single_word && self.fuzzy_mask != 0 && !out.is_empty() {
                    let top_check = out.len().min(3);
                    let has_exact_top = out
                        .iter()
                        .take(top_check)
                        .any(|c| c.exact_full && !c.sentence);
                    if !has_exact_top {
                        for a in &full_arcs {
                            if !a.exact_full {
                                continue;
                            }
                            let exact_cand = DecodedCandidate {
                                text: a.text.clone(),
                                preedit: a.preedit.clone(),
                                canonical_code: a.canonical_code.clone(),
                                raw_end: n,
                                score: start_arc_eff(a),
                                learned: a.learned,
                                exact_full: true,
                                has_slip: a.edits > 0,
                                ..Default::default()
                            };
                            let insert_at = 2usize.min(out.len());
                            if let Some(pos) = out.iter().position(|c| c.text == exact_cand.text) {
                                if pos >= 3 {
                                    let moved = out.remove(pos);
                                    out.insert(insert_at.min(out.len()), moved);
                                }
                            } else {
                                seen.insert(exact_cand.text.clone());
                                out.insert(insert_at, exact_cand);
                                if out.len() > max_cands {
                                    out.truncate(max_cands);
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }

        // Compute split-aligned prefix candidates for Tier 4
        let mut aligned: Vec<&WordArc> = Vec::new();
        let mut unaligned: Vec<&WordArc> = Vec::new();
        let mut top_first_canon = String::new();
        let mut has_canon_slip_prefix = false;
        {
            let mut top_ends: HashSet<usize> = HashSet::new();
            let mut end_to_syl_count: HashMap<usize, u8> = HashMap::new();
            let mut pre_end_pairs: Vec<(usize, usize)> = Vec::new();
            if !out.is_empty() {
                let mut cur_pos = start0;
                let mut syl_idx = 0u8;
                for tok in out[0].preedit.split(|c| c == ' ' || c == '\'') {
                    if tok.is_empty() {
                        continue;
                    }
                    syl_idx = syl_idx.saturating_add(1);
                    cur_pos += tok.len();
                    let raw_end = cur_pos;
                    if raw_end < n {
                        top_ends.insert(raw_end);
                        end_to_syl_count.insert(raw_end, syl_idx);
                    }
                    cur_pos = skip_quotes(bytes, cur_pos);
                    if cur_pos < n {
                        top_ends.insert(cur_pos);
                        end_to_syl_count.insert(cur_pos, syl_idx);
                    }
                    pre_end_pairs.push((raw_end, cur_pos));
                }
            }
            let mut end_to_canon_prefix: HashMap<usize, String> = HashMap::new();
            if !out.is_empty()
                && pass2_won
                && out[0].has_slip
                && !out[0].canonical_code.is_empty()
            {
                let code_toks: Vec<&str> = out[0]
                    .canonical_code
                    .split(' ')
                    .filter(|t| !t.is_empty())
                    .collect();
                if let Some(&first) = code_toks.first() {
                    top_first_canon = first.to_owned();
                }
                if code_toks.len() == pre_end_pairs.len() {
                    let mut accum = String::new();
                    for k in 0..code_toks.len().saturating_sub(1) {
                        if !accum.is_empty() {
                            accum.push(' ');
                        }
                        accum.push_str(code_toks[k]);
                        if pre_end_pairs[k].0 < n {
                            end_to_canon_prefix.insert(pre_end_pairs[k].0, accum.clone());
                        }
                        if pre_end_pairs[k].1 < n {
                            end_to_canon_prefix.insert(pre_end_pairs[k].1, accum.clone());
                        }
                    }
                }
                has_canon_slip_prefix = !end_to_canon_prefix.is_empty();
            }
            let expected_canon_for = |a: &WordArc| -> Option<&String> {
                end_to_canon_prefix
                    .get(&(a.end as usize))
                    .or_else(|| end_to_canon_prefix.get(&(a.next_pos as usize)))
            };
            let expected_syl_count_for = |a: &WordArc| -> u8 {
                end_to_syl_count
                    .get(&(a.end as usize))
                    .or_else(|| end_to_syl_count.get(&(a.next_pos as usize)))
                    .copied()
                    .unwrap_or(0)
            };
            let mut pass1_aligned_ends: HashSet<u16> = HashSet::new();
            let align_all_prefixes = out.is_empty();
            let has_exact_multi_syl_parse = !out.is_empty()
                && out[0].exact_full
                && out[0].raw_end == n
                && out[0].preedit.contains(' ');
            for a in &lattice1[start0] {
                if a.next_pos as usize >= n || a.has_passthrough {
                    continue;
                }
                if has_exact_multi_syl_parse && !a.exact_full && has_abbrev_token(&a.canonical_code)
                {
                    continue;
                }
                if has_exact_multi_syl_parse
                    && a.syl_count == 1
                    && !a.learned
                    && (a.unigram - a.extra_cost + a.user_bonus) < COMMON_SINGLE_CHAR_FLOOR
                {
                    continue;
                }
                if align_all_prefixes
                    || top_ends.contains(&(a.end as usize))
                    || top_ends.contains(&(a.next_pos as usize))
                {
                    if let Some(expected) = expected_canon_for(a) {
                        if a.canonical_code != *expected {
                            unaligned.push(a);
                            continue;
                        }
                    }
                    if !align_all_prefixes && has_exact_multi_syl_parse && a.syl_count > 1 {
                        let exp_syls = expected_syl_count_for(a);
                        if exp_syls > 0 && a.syl_count != exp_syls {
                            unaligned.push(a);
                            continue;
                        }
                    }
                    aligned.push(a);
                    pass1_aligned_ends.insert(a.end);
                } else {
                    unaligned.push(a);
                }
            }
            if !out.is_empty()
                && pass2_won
                && !lattice2.is_empty()
                && out[0].has_slip
                && !end_to_canon_prefix.is_empty()
            {
                for a in &lattice2[start0] {
                    if a.next_pos as usize >= n || a.has_passthrough || a.edits == 0 {
                        continue;
                    }
                    if !top_ends.contains(&(a.end as usize))
                        && !top_ends.contains(&(a.next_pos as usize))
                    {
                        continue;
                    }
                    if pass1_aligned_ends.contains(&a.end) {
                        continue;
                    }
                    let Some(expected) = expected_canon_for(a) else {
                        continue;
                    };
                    if a.canonical_code != *expected {
                        continue;
                    }
                    aligned.push(a);
                }
            }
            let by_len_score = |a: &&WordArc, b: &&WordArc| {
                let ca = utf8_cp_count(&a.text);
                let cb = utf8_cp_count(&b.text);
                cb.cmp(&ca).then_with(|| b.end.cmp(&a.end)).then_with(|| {
                    desc_f32(
                        a.unigram - a.extra_cost + a.user_bonus,
                        b.unigram - b.extra_cost + b.user_bonus,
                    )
                })
            };
            aligned.sort_by(by_len_score);
            unaligned.sort_by(by_len_score);
        }

        // Tier 3: Remaining full-span candidates BEFORE any shorter prefixes (#843, #848)
        let has_exact_multi_syl_parse_t3 = !out.is_empty()
            && out[0].exact_full
            && out[0].raw_end == n
            && out[0].preedit.contains(' ');
        let pure_sentence_t3 = !out.is_empty() && out[0].sentence && !is_common_single_syl;
        if out.len() < max_cands {
            if pure_sentence_t3 {
                for c in deferred_one_two {
                    if out.len() >= max_cands {
                        break;
                    }
                    push_unique(&mut out, &mut seen, c);
                }
                if top_syls == 3 && !full.is_empty() {
                    const HEAD_PURE_SENT3_GAP: f32 = 10.0;
                    for c in &full {
                        if out.len() >= 4 || out.len() >= max_cands {
                            break;
                        }
                        if c.score < full[0].score - HEAD_PURE_SENT3_GAP {
                            break;
                        }
                        if has_exact_multi_syl_parse_t3
                            && !c.exact_full
                            && has_abbrev_token(&c.canonical_code)
                        {
                            continue;
                        }
                        if has_exact_multi_syl_parse_t3
                            && self.fuzzy_mask == 0
                            && !c.exact_full
                            && !c.has_slip
                            && !c.canonical_code.is_empty()
                        {
                            continue;
                        }
                        push_unique(&mut out, &mut seen, c.clone());
                    }
                }
                const MAX_DEFERRED_SENT: usize = 2;
                let mut deferred_sent_emitted = 0usize;
                for c in deferred_sent {
                    if deferred_sent_emitted >= MAX_DEFERRED_SENT || out.len() >= max_cands {
                        break;
                    }
                    let before = out.len();
                    push_unique(&mut out, &mut seen, c);
                    if out.len() > before {
                        deferred_sent_emitted += 1;
                    }
                }
            }
            for a in &full_arcs {
                if out.len() >= max_cands {
                    break;
                }
                if has_exact_multi_syl_parse_t3
                    && !a.exact_full
                    && has_abbrev_token(&a.canonical_code)
                {
                    continue;
                }
                if has_exact_multi_syl_parse_t3
                    && self.fuzzy_mask == 0
                    && !a.exact_full
                    && a.edits == 0
                    && !a.is_latin
                {
                    continue;
                }
                push_unique(
                    &mut out,
                    &mut seen,
                    DecodedCandidate {
                        text: a.text.clone(),
                        preedit: a.preedit.clone(),
                        canonical_code: a.canonical_code.clone(),
                        raw_end: n,
                        score: a.unigram - a.extra_cost + a.user_bonus,
                        learned: a.learned,
                        exact_full: a.exact_full,
                        has_slip: a.edits > 0,
                        ..Default::default()
                    },
                );
            }
            let deep_full = deep_full_cache.get_or_insert_with(&collect_deep_full);
            for c in deep_full.iter() {
                if out.len() >= max_cands {
                    break;
                }
                if has_exact_multi_syl_parse_t3
                    && self.fuzzy_mask == 0
                    && !c.exact_full
                    && !c.has_slip
                    && !c.canonical_code.is_empty()
                {
                    continue;
                }
                push_unique(&mut out, &mut seen, c.clone());
            }

            if !has_exact_multi_syl_parse_t3 && out.len() < max_cands {
                struct AbbrWalk {
                    pos: usize,
                    len: u8,
                    inits: [u8; 4],
                    preedit: String,
                }
                let mut astack = vec![AbbrWalk {
                    pos: start0,
                    len: 0,
                    inits: [0; 4],
                    preedit: String::new(),
                }];
                let mut deep_abbr: Vec<DecodedCandidate> = Vec::new();
                while let Some(aw) = astack.pop() {
                    if aw.pos == n && aw.len >= 2 {
                        let mut opts = [[0u8; 2]; 4];
                        let mut cnt = [1usize; 4];
                        for i in 0..aw.len as usize {
                            let (o, c) = expand_abbr_init(aw.inits[i]);
                            opts[i] = o;
                            cnt[i] = c;
                        }
                        let combos = cnt[0] * cnt[1] * cnt[2] * cnt[3];
                        for c in 0..combos {
                            let mut seq = [0u8; 4];
                            let mut rem = c;
                            for i in 0..aw.len as usize {
                                seq[i] = opts[i][rem % cnt[i]];
                                rem /= cnt[i];
                            }
                            let key = pack_abbr_key(&seq[..aw.len as usize]);
                            let abbr_cost = if aw.len >= 3 { 2.0 } else { ABBR_PENALTY };
                            let (astart, acount) = dict.abbr_lookup_range(key);
                            for i in 0..acount {
                                let wid = dict.abbr_word_at(astart + i);
                                deep_abbr.push(DecodedCandidate {
                                    text: dict.word_text(wid),
                                    preedit: aw.preedit.clone(),
                                    canonical_code: aw.preedit.clone(),
                                    raw_end: n,
                                    score: dict.word_unigram(wid) - abbr_cost,
                                    ..Default::default()
                                });
                            }
                        }
                        continue;
                    }
                    if aw.pos >= n || aw.len >= 4 {
                        continue;
                    }
                    for sa in &dag1[aw.pos] {
                        if sa.kind != ARC_INITIAL {
                            continue;
                        }
                        let mut nxt_inits = aw.inits;
                        let nxt_len = aw.len + 1;
                        nxt_inits[aw.len as usize] = sa.init_id;
                        let raw_span = &active_input[sa.start as usize..sa.end as usize];
                        let nxt_pre = if aw.preedit.is_empty() {
                            raw_span.to_owned()
                        } else {
                            format!("{} {}", aw.preedit, raw_span)
                        };
                        astack.push(AbbrWalk {
                            pos: sa.next_pos as usize,
                            len: nxt_len,
                            inits: nxt_inits,
                            preedit: nxt_pre,
                        });
                    }
                }
                deep_abbr.sort_by(|a, b| desc_f32(a.score, b.score));
                for c in deep_abbr {
                    if out.len() >= max_cands {
                        break;
                    }
                    push_unique(&mut out, &mut seen, c);
                }
            }
        }

        // Tier 4: Prefix candidates in strictly descending character length (#760, #848, #877)
        if out.len() < max_cands {
            let skip_unaligned_multi =
                has_exact_multi_syl_parse_t3 || (pass2_won && has_canon_slip_prefix);
            let max_allowed_prefix_len = if !out.is_empty() && !is_common_single_syl {
                utf8_cp_count(&out[0].text)
            } else {
                usize::MAX
            };

            let mut deep_first_syl: Vec<DecodedCandidate> = Vec::new();
            let mut deep_first_floor = COMMON_SINGLE_CHAR_FLOOR;
            if !out.is_empty() && !is_common_single_syl && out.len() < max_cands {
                if let Some(first_tok) = out[0]
                    .preedit
                    .split(|c| c == ' ' || c == '\'')
                    .find(|t| !t.is_empty())
                {
                    let first_len = first_tok.len();
                    if first_len > 0 && start0 + first_len < n {
                        let first_end = start0 + first_len;
                        for sa in &dag1[start0] {
                            if (sa.kind != ARC_EXACT && sa.kind != ARC_FUZZY)
                                || sa.end as usize != first_end
                                || sa.next_pos as usize >= n
                            {
                                continue;
                            }
                            let Some(tgt) = dict.trie_step(0, sa.syl_id) else {
                                continue;
                            };
                            let raw_span = &active_input[sa.start as usize..sa.end as usize];
                            let syl_txt = dict.syllable_text(sa.syl_id);
                            let (pstart, pcount) = dict.postings_range(tgt);
                            for i in 0..pcount {
                                let packed = dict.posting_at(pstart + i);
                                let wid = posting_word_id(packed);
                                let eff = dict.word_unigram(wid)
                                    - posting_reading_penalty(packed)
                                    - sa.cost;
                                deep_first_syl.push(DecodedCandidate {
                                    text: dict.word_text(wid),
                                    preedit: raw_span.to_owned(),
                                    canonical_code: syl_txt.to_owned(),
                                    raw_end: sa.next_pos as usize,
                                    score: eff,
                                    exact_full: sa.kind == ARC_EXACT,
                                    ..Default::default()
                                });
                            }
                        }
                        if deep_first_syl.is_empty()
                            && pass2_won
                            && !dag2.is_empty()
                            && out[0].has_slip
                            && !top_first_canon.is_empty()
                        {
                            let mut min_slip_cost = f32::INFINITY;
                            for sa in &dag2[start0] {
                                if sa.kind != ARC_SLIP
                                    || sa.end as usize != first_end
                                    || sa.next_pos as usize >= n
                                {
                                    continue;
                                }
                                let syl_txt = dict.syllable_text(sa.syl_id);
                                if syl_txt != top_first_canon {
                                    continue;
                                }
                                let Some(tgt) = dict.trie_step(0, sa.syl_id) else {
                                    continue;
                                };
                                min_slip_cost = min_slip_cost.min(sa.cost);
                                let raw_span = &active_input[sa.start as usize..sa.end as usize];
                                let (pstart, pcount) = dict.postings_range(tgt);
                                for i in 0..pcount {
                                    let packed = dict.posting_at(pstart + i);
                                    let wid = posting_word_id(packed);
                                    let eff = dict.word_unigram(wid)
                                        - posting_reading_penalty(packed)
                                        - sa.cost;
                                    deep_first_syl.push(DecodedCandidate {
                                        text: dict.word_text(wid),
                                        preedit: raw_span.to_owned(),
                                        canonical_code: syl_txt.to_owned(),
                                        raw_end: sa.next_pos as usize,
                                        score: eff,
                                        has_slip: true,
                                        ..Default::default()
                                    });
                                }
                            }
                            if min_slip_cost.is_finite() {
                                deep_first_floor = COMMON_SINGLE_CHAR_FLOOR - min_slip_cost;
                            }
                        }
                        deep_first_syl.sort_by(|a, b| desc_f32(a.score, b.score));
                    }
                }
            }

            let mut max_prefix_len = 1usize;
            for a in &aligned {
                max_prefix_len = max_prefix_len.max(utf8_cp_count(&a.text));
            }
            if !skip_unaligned_multi {
                for a in &unaligned {
                    max_prefix_len = max_prefix_len.max(utf8_cp_count(&a.text));
                }
            }
            max_prefix_len = max_prefix_len.min(max_allowed_prefix_len);

            for len in (2..=max_prefix_len).rev() {
                if out.len() >= max_cands {
                    break;
                }
                for a in &aligned {
                    if out.len() >= max_cands {
                        break;
                    }
                    if utf8_cp_count(&a.text) != len {
                        continue;
                    }
                    push_unique(
                        &mut out,
                        &mut seen,
                        DecodedCandidate {
                            text: a.text.clone(),
                            preedit: a.preedit.clone(),
                            canonical_code: a.canonical_code.clone(),
                            raw_end: a.next_pos as usize,
                            score: a.unigram - a.extra_cost + a.user_bonus,
                            learned: a.learned,
                            exact_full: a.exact_full,
                            has_slip: a.edits > 0,
                            ..Default::default()
                        },
                    );
                }
                if !skip_unaligned_multi {
                    for a in &unaligned {
                        if out.len() >= max_cands {
                            break;
                        }
                        if utf8_cp_count(&a.text) != len {
                            continue;
                        }
                        push_unique(
                            &mut out,
                            &mut seen,
                            DecodedCandidate {
                                text: a.text.clone(),
                                preedit: a.preedit.clone(),
                                canonical_code: a.canonical_code.clone(),
                                raw_end: a.next_pos as usize,
                                score: a.unigram - a.extra_cost + a.user_bonus,
                                learned: a.learned,
                                exact_full: a.exact_full,
                                ..Default::default()
                            },
                        );
                    }
                }
            }

            // 1-char prefixes: aligned, common first-syllable deep chars, unaligned, then remaining common deep chars (#877)
            for a in &aligned {
                if out.len() >= max_cands {
                    break;
                }
                if utf8_cp_count(&a.text) != 1 {
                    continue;
                }
                push_unique(
                    &mut out,
                    &mut seen,
                    DecodedCandidate {
                        text: a.text.clone(),
                        preedit: a.preedit.clone(),
                        canonical_code: a.canonical_code.clone(),
                        raw_end: a.next_pos as usize,
                        score: a.unigram - a.extra_cost + a.user_bonus,
                        learned: a.learned,
                        exact_full: a.exact_full,
                        has_slip: a.edits > 0,
                        ..Default::default()
                    },
                );
            }
            let mut deep_first_idx = 0usize;
            let mut deep_first_added = 0usize;
            while deep_first_idx < deep_first_syl.len()
                && deep_first_added < 16
                && deep_first_syl[deep_first_idx].score >= deep_first_floor
            {
                if out.len() >= max_cands {
                    break;
                }
                let before = out.len();
                push_unique(&mut out, &mut seen, deep_first_syl[deep_first_idx].clone());
                if out.len() > before {
                    deep_first_added += 1;
                }
                deep_first_idx += 1;
            }
            for a in &unaligned {
                if out.len() >= max_cands {
                    break;
                }
                if utf8_cp_count(&a.text) != 1 {
                    continue;
                }
                push_unique(
                    &mut out,
                    &mut seen,
                    DecodedCandidate {
                        text: a.text.clone(),
                        preedit: a.preedit.clone(),
                        canonical_code: a.canonical_code.clone(),
                        raw_end: a.next_pos as usize,
                        score: a.unigram - a.extra_cost + a.user_bonus,
                        learned: a.learned,
                        exact_full: a.exact_full,
                        ..Default::default()
                    },
                );
            }
            while deep_first_idx < deep_first_syl.len() {
                if out.len() >= max_cands {
                    break;
                }
                if has_exact_multi_syl_parse_t3
                    && deep_first_syl[deep_first_idx].score < deep_first_floor
                {
                    break;
                }
                push_unique(&mut out, &mut seen, deep_first_syl[deep_first_idx].clone());
                deep_first_idx += 1;
            }
            if is_common_single_syl {
                for c in full {
                    if out.len() >= max_cands {
                        break;
                    }
                    push_unique(&mut out, &mut seen, c);
                }
            }
        }

        // --- English & CN-EN auxiliary candidates ---
        if !compact.is_empty() && out.len() < max_cands {
            for lm in dict.lookup_latin(&compact) {
                if lm.kind == 2 {
                    continue;
                }
                push_unique(
                    &mut out,
                    &mut seen,
                    DecodedCandidate {
                        text: lm.text.to_owned(),
                        preedit: compact.clone(),
                        raw_end: n,
                        score: lm.score,
                        ..Default::default()
                    },
                );
            }
        }

        // Guaranteed non-empty fallback (#563)
        if out.is_empty() && !compact.is_empty() {
            push_unique(
                &mut out,
                &mut seen,
                DecodedCandidate {
                    text: compact.clone(),
                    preedit: compact,
                    raw_end: n,
                    score: -100.0,
                    sentence: true,
                    has_passthrough: true,
                    ..Default::default()
                },
            );
        }

        // --- Emoji candidates ---
        if include_emoji && !out.is_empty() {
            let emojis = dict.lookup_emoji(&out[0].text);
            if !emojis.is_empty() {
                let top_pre = out[0].preedit.clone();
                let top_raw_end = out[0].raw_end;
                let top_score = out[0].score;
                let mut inserted = 0usize;
                for emo in emojis {
                    if !seen.insert(emo.clone()) {
                        continue;
                    }
                    let insert_at = if inserted == 0 {
                        1usize.min(out.len())
                    } else {
                        (4 + inserted - 1).min(out.len())
                    };
                    out.insert(
                        insert_at,
                        DecodedCandidate {
                            text: emo,
                            preedit: top_pre.clone(),
                            raw_end: top_raw_end,
                            score: top_score - 0.1,
                            ..Default::default()
                        },
                    );
                    inserted += 1;
                }
                if out.len() > max_cands {
                    out.truncate(max_cands);
                }
            }
        }

        out
    }

    /// Typo/slip corrections (Pass 2 forced, requiring >= 1 edit) for `Engine::corrections()` (#478).
    pub fn decode_corrections(
        &self,
        active_input: &str,
        max_candidates: i32,
    ) -> Vec<DecodedCandidate> {
        let Some(dict) = self.dict() else {
            return Vec::new();
        };
        if active_input.is_empty() || !active_input.is_ascii() || max_candidates <= 0 {
            return Vec::new();
        }
        let compact = strip_quotes(active_input);
        if compact.is_empty() {
            return Vec::new();
        }
        let (p_lo, p_hi) = dict.syllable_prefix_range(&compact);
        if p_lo > p_hi {
            let dag1 = self.parse_syllables(active_input, false);
            let bytes = active_input.as_bytes();
            let n = bytes.len();
            let start0 = skip_quotes(bytes, 0);
            struct AbbrWalk {
                pos: usize,
                len: u8,
                inits: [u8; 2],
            }
            let mut astack = vec![AbbrWalk {
                pos: start0,
                len: 0,
                inits: [0; 2],
            }];
            while let Some(aw) = astack.pop() {
                if aw.pos == n && aw.len == 2 {
                    let (o0, c0) = expand_abbr_init(aw.inits[0]);
                    let (o1, c1) = expand_abbr_init(aw.inits[1]);
                    for &i0 in &o0[..c0] {
                        for &i1 in &o1[..c1] {
                            let (_, acount) = dict.abbr_lookup_range(pack_abbr_key(&[i0, i1]));
                            if acount > 0 {
                                return Vec::new();
                            }
                        }
                    }
                    continue;
                }
                if aw.pos >= n || aw.len >= 2 {
                    continue;
                }
                for sa in &dag1[aw.pos] {
                    if sa.kind != ARC_INITIAL {
                        continue;
                    }
                    let mut nxt_inits = aw.inits;
                    nxt_inits[aw.len as usize] = sa.init_id;
                    astack.push(AbbrWalk {
                        pos: sa.next_pos as usize,
                        len: aw.len + 1,
                        inits: nxt_inits,
                    });
                }
            }
        }
        let dag2 = self.parse_syllables(active_input, true);
        let lattice2 = self.build_word_lattice(active_input, &dag2, None, true, 2, true, u32::MAX);
        let mut best = self.run_viterbi_n_best(
            active_input,
            &lattice2,
            max_candidates as usize,
            -1,
            false,
            u32::MAX,
        );
        if best.is_empty() || !best[0].has_slip || best[0].has_passthrough {
            return Vec::new();
        }
        best.retain(|c| c.has_slip && !c.has_passthrough);
        best
    }

    // ============================================================================
    // 9-key (T9 / 九宫格) Pinyin Lattice Decoder & Syllable-Prefix Sidebar (#739)
    // ============================================================================

    fn parse_nine_key_syllables(
        &self,
        input: &str,
        locked_syls: &[LockedSyllable],
    ) -> Vec<Vec<SylArc>> {
        let bytes = input.as_bytes();
        let n = bytes.len();
        let mut dag = vec![Vec::new(); n + 1];
        let Some(dict) = self.dict() else {
            return dag;
        };
        if n == 0 {
            return dag;
        }

        let mut locked_at: Vec<Option<&LockedSyllable>> = vec![None; n];
        let mut inside_locked = vec![false; n];
        let mut next_lock_start = vec![n; n + 1];
        for ls in locked_syls {
            if ls.raw_start >= n || ls.raw_end > n || ls.raw_start >= ls.raw_end {
                continue;
            }
            locked_at[ls.raw_start] = Some(ls);
            let block_from = if ls.is_prefix {
                ls.raw_start + 1
            } else {
                ls.raw_start
            };
            for flag in inside_locked.iter_mut().take(ls.raw_end).skip(block_from) {
                *flag = true;
            }
        }
        {
            let mut next_l = n;
            for p in (0..n).rev() {
                next_lock_start[p] = next_l;
                if locked_at[p].is_some() {
                    next_l = p;
                }
            }
        }

        let has_exact_trie_match = |sub: &str| -> bool {
            self.nine_key_exact_map
                .get(sub)
                .and_then(|v| v.first())
                .is_some_and(|&sid| self.syl_trie_exists[sid as usize])
        };

        for pos in 0..n {
            if bytes[pos] == b'\'' {
                continue;
            }
            if let Some(ls) = locked_at[pos] {
                let start = ls.raw_start as u16;
                let end = ls.raw_end as u16;
                let next_p = ls.next_pos.min(n) as u16;
                if !ls.is_prefix && ls.syl_id != 0 {
                    dag[pos].push(SylArc {
                        start,
                        end,
                        next_pos: next_p,
                        syl_id: ls.syl_id,
                        lo_syl: 1,
                        hi_syl: 0,
                        init_id: ls.init_id,
                        cost: 0.0,
                        kind: ARC_EXACT,
                        edits: 0,
                        locked: true,
                    });
                    continue;
                }
                let (p_lo, p_hi) = dict.syllable_prefix_range(&ls.text);
                let min_len = ls.raw_end - ls.raw_start;
                let explicit_sep_after = ls.next_pos > ls.raw_end;
                let limit = if explicit_sep_after {
                    ls.raw_end
                } else {
                    n.min(next_lock_start[pos])
                };
                let mut max_len = 0usize;
                while pos + max_len < limit && max_len < 6 && bytes[pos + max_len] != b'\'' {
                    max_len += 1;
                }

                let mut any_exact_match = false;
                if p_lo <= p_hi {
                    for len in min_len..=max_len {
                        let sub = &input[pos..pos + len];
                        let e_pos = (pos + len) as u16;
                        let n_pos = skip_quotes(bytes, pos + len) as u16;
                        if let Some(sids) = self.nine_key_exact_map.get(sub) {
                            for &sid in sids {
                                if sid < p_lo || sid > p_hi {
                                    continue;
                                }
                                if self.syl_trie_exists[sid as usize] {
                                    any_exact_match = true;
                                }
                                dag[pos].push(SylArc {
                                    start,
                                    end: e_pos,
                                    next_pos: n_pos,
                                    syl_id: sid,
                                    lo_syl: 1,
                                    hi_syl: 0,
                                    init_id: dict.syllable(sid).init_id,
                                    cost: 0.0,
                                    kind: ARC_EXACT,
                                    edits: 0,
                                    locked: explicit_sep_after,
                                });
                            }
                        }
                        if !self.nine_key_fuzzy_map.is_empty() {
                            if let Some(fts) = self.nine_key_fuzzy_map.get(sub) {
                                let mut added = 0usize;
                                for &ft in fts {
                                    if ft.syl_id < p_lo || ft.syl_id > p_hi {
                                        continue;
                                    }
                                    dag[pos].push(SylArc {
                                        start,
                                        end: e_pos,
                                        next_pos: n_pos,
                                        syl_id: ft.syl_id,
                                        lo_syl: 1,
                                        hi_syl: 0,
                                        init_id: dict.syllable(ft.syl_id).init_id,
                                        cost: ft.cost,
                                        kind: ARC_FUZZY,
                                        edits: 0,
                                        locked: explicit_sep_after,
                                    });
                                    added += 1;
                                    if added >= 4 {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    if pos + max_len == n && max_len >= min_len && max_len <= 5 {
                        let p_cost = if any_exact_match {
                            PARTIAL_LAST_COST + 0.5
                        } else {
                            PARTIAL_LAST_COST
                        };
                        dag[pos].push(SylArc {
                            start,
                            end: n as u16,
                            next_pos: n as u16,
                            syl_id: 0,
                            lo_syl: p_lo,
                            hi_syl: p_hi,
                            init_id: ls.init_id,
                            cost: p_cost,
                            kind: ARC_PARTIAL_LAST,
                            edits: 0,
                            locked: false,
                        });
                    }
                }
                if ls.init_id != 0
                    && ls.text == initial_text_of(ls.init_id)
                    && (n <= 8 || explicit_sep_after || !any_exact_match)
                {
                    dag[pos].push(SylArc {
                        start,
                        end,
                        next_pos: next_p,
                        syl_id: 0,
                        lo_syl: 1,
                        hi_syl: 0,
                        init_id: ls.init_id,
                        cost: 0.0,
                        kind: ARC_INITIAL,
                        edits: 0,
                        locked: explicit_sep_after,
                    });
                }
                continue;
            }
            if inside_locked[pos] {
                continue;
            }

            let limit = n.min(next_lock_start[pos]);
            let mut max_len = 0usize;
            while pos + max_len < limit && max_len < 6 && bytes[pos + max_len] != b'\'' {
                max_len += 1;
            }
            if max_len == 0 {
                continue;
            }

            let mut any_exact_at_pos = false;
            for len in 1..=max_len {
                let sub = &input[pos..pos + len];
                let end = (pos + len) as u16;
                let next_p = skip_quotes(bytes, pos + len) as u16;
                if let Some(sids) = self.nine_key_exact_map.get(sub) {
                    for &sid in sids {
                        if self.syl_trie_exists[sid as usize] {
                            any_exact_at_pos = true;
                        }
                        dag[pos].push(SylArc {
                            start: pos as u16,
                            end,
                            next_pos: next_p,
                            syl_id: sid,
                            lo_syl: 1,
                            hi_syl: 0,
                            init_id: dict.syllable(sid).init_id,
                            cost: 0.0,
                            kind: ARC_EXACT,
                            edits: 0,
                            locked: false,
                        });
                    }
                }
                if !self.nine_key_fuzzy_map.is_empty() {
                    if let Some(fts) = self.nine_key_fuzzy_map.get(sub) {
                        for &ft in fts.iter().take(4) {
                            dag[pos].push(SylArc {
                                start: pos as u16,
                                end,
                                next_pos: next_p,
                                syl_id: ft.syl_id,
                                lo_syl: 1,
                                hi_syl: 0,
                                init_id: dict.syllable(ft.syl_id).init_id,
                                cost: ft.cost,
                                kind: ARC_FUZZY,
                                edits: 0,
                                locked: false,
                            });
                        }
                    }
                }
            }

            if pos + max_len == n && (1..=5).contains(&max_len) {
                let sub = &input[pos..pos + max_len];
                let exact_vec = self.nine_key_exact_map.get(sub);
                let has_exact = exact_vec
                    .and_then(|v| v.first())
                    .is_some_and(|&sid| self.syl_trie_exists[sid as usize]);
                let best_exact_uni = if has_exact {
                    self.syl_best_unigram[exact_vec.unwrap()[0] as usize]
                } else {
                    -15.0
                };
                let mut can_split_exact = false;
                if !has_exact && max_len >= 2 {
                    for k in 1..max_len {
                        if has_exact_trie_match(&sub[..k]) && has_exact_trie_match(&sub[k..]) {
                            can_split_exact = true;
                            break;
                        }
                    }
                }
                if self
                    .nine_key_prefix_map
                    .get(sub)
                    .is_some_and(|v| !v.is_empty())
                {
                    let mut cost = PARTIAL_LAST_COST;
                    if can_split_exact {
                        cost += 3.0;
                    } else if max_len == 1 && has_exact {
                        cost += if sub.as_bytes()[0] == b'6' { 0.5 } else { 1.5 };
                    } else if has_exact && best_exact_uni > -9.0 {
                        cost += 1.0;
                    }
                    let skip_standalone_flag = if max_len == 1 && has_exact { 1 } else { 0 };
                    dag[pos].push(SylArc {
                        start: pos as u16,
                        end: n as u16,
                        next_pos: n as u16,
                        syl_id: skip_standalone_flag,
                        lo_syl: 1,
                        hi_syl: dict.syllable_count(),
                        init_id: 0,
                        cost,
                        kind: ARC_PARTIAL_LAST,
                        edits: 0,
                        locked: false,
                    });
                }
            }

            if n <= 8 || !any_exact_at_pos {
                let mut inits = [0u8; 4];
                let cnt = nine_key_single_initials(bytes[pos], &mut inits);
                let end1 = (pos + 1) as u16;
                let next1 = skip_quotes(bytes, pos + 1) as u16;
                for &iid in &inits[..cnt] {
                    dag[pos].push(SylArc {
                        start: pos as u16,
                        end: end1,
                        next_pos: next1,
                        syl_id: 0,
                        lo_syl: 1,
                        hi_syl: 0,
                        init_id: iid,
                        cost: 0.0,
                        kind: ARC_INITIAL,
                        edits: 0,
                        locked: false,
                    });
                }
                if n <= 8 && max_len >= 2 {
                    let dig = nine_key_digraph_initial(bytes[pos], bytes[pos + 1]);
                    if dig != 0 {
                        let end2 = (pos + 2) as u16;
                        let next2 = skip_quotes(bytes, pos + 2) as u16;
                        dag[pos].push(SylArc {
                            start: pos as u16,
                            end: end2,
                            next_pos: next2,
                            syl_id: 0,
                            lo_syl: 1,
                            hi_syl: 0,
                            init_id: dig,
                            cost: 0.0,
                            kind: ARC_INITIAL,
                            edits: 0,
                            locked: false,
                        });
                    }
                }
            }
        }
        dag
    }

    fn build_nine_key_word_lattice(
        &self,
        input: &str,
        syl_dag: &[Vec<SylArc>],
        locked_syls: &[LockedSyllable],
        store: Option<&UserStore>,
        unlocked_start: usize,
    ) -> Vec<Vec<WordArc>> {
        let bytes = input.as_bytes();
        let n = bytes.len();
        let mut lattice = vec![Vec::new(); n + 1];
        let Some(dict) = self.dict() else {
            return lattice;
        };
        if n == 0 {
            return lattice;
        }

        let start0 = skip_quotes(bytes, 0);
        let mut reachable = vec![false; n + 1];
        reachable[start0] = true;
        for pos in start0..n {
            if !reachable[pos] {
                continue;
            }
            for sa in &syl_dag[pos] {
                if (sa.next_pos as usize) <= n {
                    reachable[sa.next_pos as usize] = true;
                }
            }
            if pos + 1 <= n && syl_dag[pos].is_empty() {
                reachable[skip_quotes(bytes, pos + 1)] = true;
            }
        }

        let learned_outranks = |a: &WordArc, b: &WordArc| -> bool {
            if a.my_word != b.my_word {
                return a.my_word && !b.my_word;
            }
            if a.my_word {
                if a.user_weight != b.user_weight {
                    return a.user_weight > b.user_weight;
                }
                return a.extra_cost < b.extra_cost;
            }
            if a.user_commits != b.user_commits {
                return a.user_commits > b.user_commits;
            }
            if a.user_last_time != b.user_last_time {
                return a.user_last_time > b.user_last_time;
            }
            (a.user_bonus - a.extra_cost) > (b.user_bonus - b.extra_cost)
        };

        let mut pos_dedup: HashMap<(u16, String), usize> = HashMap::with_capacity(128);
        let add_arc = |lattice: &mut [Vec<WordArc>],
                       pos_dedup: &mut HashMap<(u16, String), usize>,
                       pos: usize,
                       arc: WordArc| {
            let key = (arc.end, arc.text.clone());
            let vec = &mut lattice[pos];
            if let Some(&idx) = pos_dedup.get(&key) {
                let ex = &mut vec[idx];
                let ex_val = ex.unigram - ex.extra_cost + ex.user_bonus;
                let nw_val = arc.unigram - arc.extra_cost + arc.user_bonus;
                if (arc.learned && !ex.learned)
                    || (arc.learned && ex.learned && learned_outranks(&arc, ex))
                    || (!ex.learned && nw_val > ex_val)
                {
                    *ex = arc;
                }
                return;
            }
            pos_dedup.insert(key, vec.len());
            vec.push(arc);
        };

        struct WalkFrame {
            trie_target: u32,
            pos: usize,
            depth: u8,
            cost: f32,
            exact_full: bool,
            prev_sep: bool,
            u_syl_id: u16,
            u_end: u16,
            u_next: u16,
            preedit: String,
            code: String,
        }
        let mut queue: VecDeque<WalkFrame> = VecDeque::new();

        for start_pos in start0..n {
            if !reachable[start_pos] || bytes[start_pos] == b'\'' {
                continue;
            }
            pos_dedup.clear();

            // 1a. Bounded Static Trie BFS walk
            queue.clear();
            queue.push_back(WalkFrame {
                trie_target: 0,
                pos: start_pos,
                depth: 0,
                cost: 0.0,
                exact_full: true,
                prev_sep: false,
                u_syl_id: 0,
                u_end: 0,
                u_next: 0,
                preedit: String::new(),
                code: String::new(),
            });
            let mut expansions = 0usize;
            while let Some(f) = queue.pop_front() {
                if expansions >= MAX_NINE_KEY_TRIE_EXPANSIONS {
                    break;
                }
                expansions += 1;
                if f.pos >= n || f.depth >= MAX_WORD_SYLS || (f.trie_target & TRIE_LEAF_BIT) != 0 {
                    continue;
                }
                for sa in &syl_dag[f.pos] {
                    if sa.kind == ARC_INITIAL || sa.kind == ARC_SLIP {
                        continue;
                    }
                    let next_depth = f.depth + 1;
                    let cur_sep = sa.locked || (sa.next_pos > sa.end);

                    if sa.kind == ARC_PARTIAL_LAST {
                        if sa.syl_id != 0 && next_depth == 1 {
                            continue;
                        }
                        let sub = &input[sa.start as usize..sa.end as usize];
                        struct PartialHit {
                            uni: f32,
                            pen: f32,
                            word_id: u32,
                            syl_id: u16,
                        }
                        let mut hits: Vec<PartialHit> = Vec::new();
                        let n_syl = dict.syllable_count();
                        let lo_syl = if sa.lo_syl <= sa.hi_syl { sa.lo_syl } else { 1 };
                        let hi_syl = if sa.lo_syl <= sa.hi_syl {
                            sa.hi_syl
                        } else {
                            n_syl
                        };
                        let constrained_prefix = lo_syl > 1 || hi_syl < n_syl;
                        if f.trie_target == 0 {
                            if constrained_prefix {
                                dict.trie_range(0, lo_syl, hi_syl, |sid, tgt| {
                                    let Some(sd) = self.syl_digits.get(sid as usize) else {
                                        return;
                                    };
                                    if sd.len() < sub.len() || !sd.starts_with(sub) {
                                        return;
                                    }
                                    let (pstart, pcount) = dict.postings_range(tgt);
                                    for i in 0..pcount.min(4) {
                                        let packed = dict.posting_at(pstart + i);
                                        let wid = posting_word_id(packed);
                                        hits.push(PartialHit {
                                            uni: dict.word_unigram(wid),
                                            pen: posting_reading_penalty(packed),
                                            word_id: wid,
                                            syl_id: sid,
                                        });
                                    }
                                });
                            } else if let Some(pit) = self.nine_key_prefix_map.get(sub) {
                                for &sid in pit.iter().take(24) {
                                    let Some(tgt) = dict.trie_step(0, sid) else {
                                        continue;
                                    };
                                    let (pstart, pcount) = dict.postings_range(tgt);
                                    for i in 0..pcount.min(3) {
                                        let packed = dict.posting_at(pstart + i);
                                        let wid = posting_word_id(packed);
                                        hits.push(PartialHit {
                                            uni: dict.word_unigram(wid),
                                            pen: posting_reading_penalty(packed),
                                            word_id: wid,
                                            syl_id: sid,
                                        });
                                    }
                                }
                            }
                        } else {
                            dict.trie_range(f.trie_target, lo_syl, hi_syl, |sid, tgt| {
                                let Some(sd) = self.syl_digits.get(sid as usize) else {
                                    return;
                                };
                                if sd.len() <= sub.len() || !sd.starts_with(sub) {
                                    return;
                                }
                                let (pstart, pcount) = dict.postings_range(tgt);
                                for i in 0..pcount.min(3) {
                                    let packed = dict.posting_at(pstart + i);
                                    let wid = posting_word_id(packed);
                                    hits.push(PartialHit {
                                        uni: dict.word_unigram(wid),
                                        pen: posting_reading_penalty(packed),
                                        word_id: wid,
                                        syl_id: sid,
                                    });
                                }
                            });
                        }
                        if !hits.is_empty() {
                            hits.sort_by(|a, b| {
                                desc_f32(a.uni - a.pen, b.uni - b.pen)
                                    .then_with(|| a.word_id.cmp(&b.word_id))
                                    .then_with(|| a.syl_id.cmp(&b.syl_id))
                            });
                            let keep = if next_depth == 1 && constrained_prefix {
                                MAX_SINGLE_POSTINGS
                            } else if next_depth == 1 {
                                NINE_KEY_SINGLE_POSTINGS
                            } else {
                                NINE_KEY_MULTI_POSTINGS
                            };
                            let partial_extra =
                                if next_depth == 1 && start_pos > start0 && sub.len() == 1 {
                                    5.0
                                } else {
                                    0.0
                                };
                            for hit in hits.iter().take(keep) {
                                let syl_txt = dict.syllable_text(hit.syl_id);
                                let shown_part = &syl_txt[..syl_txt.len().min(sub.len())];
                                let pre = join_preedit(&f.preedit, f.prev_sep, shown_part);
                                let code = if f.code.is_empty() {
                                    syl_txt.to_owned()
                                } else {
                                    format!("{} {}", f.code, syl_txt)
                                };
                                let bg_wid = if next_depth == 1 && hit.pen > 0.5 {
                                    u32::MAX
                                } else {
                                    hit.word_id
                                };
                                add_arc(
                                    &mut lattice,
                                    &mut pos_dedup,
                                    start_pos,
                                    WordArc {
                                        start: start_pos as u16,
                                        end: sa.end,
                                        next_pos: sa.next_pos,
                                        word_id: bg_wid,
                                        text: dict.word_text(hit.word_id),
                                        preedit: pre,
                                        canonical_code: code,
                                        unigram: hit.uni,
                                        extra_cost: f.cost + sa.cost + hit.pen + partial_extra,
                                        user_bonus: 0.0,
                                        syl_count: next_depth,
                                        edits: 0,
                                        _is_word: next_depth > 1,
                                        learned: false,
                                        exact_full: false,
                                        has_passthrough: false,
                                        ends_with_sep: cur_sep,
                                        unlocked_syl_id: f.u_syl_id,
                                        _unlocked_end: f.u_end,
                                        _unlocked_next_pos: f.u_next,
                                        my_word: false,
                                        user_commits: 0,
                                        user_last_time: 0,
                                        user_weight: 0,
                                        is_latin: false,
                                    },
                                );
                            }
                        }
                        continue;
                    }

                    let Some(next_target) = dict.trie_step(f.trie_target, sa.syl_id) else {
                        continue;
                    };
                    let syl_txt = dict.syllable_text(sa.syl_id);
                    let next_pre = join_preedit(&f.preedit, f.prev_sep, syl_txt);
                    let next_code = if f.code.is_empty() {
                        syl_txt.to_owned()
                    } else {
                        format!("{} {}", f.code, syl_txt)
                    };
                    let next_exact = f.exact_full && (sa.kind == ARC_EXACT);
                    let next_cost = f.cost + sa.cost;
                    let (u_syl_id, u_end, u_next) =
                        if sa.start as usize == unlocked_start && sa.kind == ARC_EXACT {
                            (sa.syl_id, sa.end, sa.next_pos)
                        } else {
                            (f.u_syl_id, f.u_end, f.u_next)
                        };

                    let (pstart, pcount) = dict.postings_range(next_target);
                    let cap = if start_pos == start0 && sa.next_pos as usize == n && next_depth == 1
                    {
                        MAX_SINGLE_POSTINGS
                    } else if next_depth == 1 {
                        NINE_KEY_SINGLE_POSTINGS
                    } else {
                        NINE_KEY_MULTI_POSTINGS
                    };
                    for i in 0..pcount.min(cap) {
                        let packed = dict.posting_at(pstart + i);
                        let wid = posting_word_id(packed);
                        let uni = dict.word_unigram(wid);
                        let rpen = posting_reading_penalty(packed);
                        let bg_wid = if next_depth == 1 && rpen > 0.5 {
                            u32::MAX
                        } else {
                            wid
                        };
                        add_arc(
                            &mut lattice,
                            &mut pos_dedup,
                            start_pos,
                            WordArc {
                                start: start_pos as u16,
                                end: sa.end,
                                next_pos: sa.next_pos,
                                word_id: bg_wid,
                                text: dict.word_text(wid),
                                preedit: next_pre.clone(),
                                canonical_code: next_code.clone(),
                                unigram: uni,
                                extra_cost: next_cost + rpen,
                                user_bonus: 0.0,
                                syl_count: next_depth,
                                edits: 0,
                                _is_word: next_depth > 1,
                                learned: false,
                                exact_full: next_exact,
                                has_passthrough: false,
                                ends_with_sep: cur_sep,
                                unlocked_syl_id: u_syl_id,
                                _unlocked_end: u_end,
                                _unlocked_next_pos: u_next,
                                my_word: false,
                                user_commits: 0,
                                user_last_time: 0,
                                user_weight: 0,
                                is_latin: false,
                            },
                        );
                    }

                    if (next_target & TRIE_LEAF_BIT) == 0
                        && next_depth < MAX_WORD_SYLS
                        && (sa.next_pos as usize) < n
                    {
                        queue.push_back(WalkFrame {
                            trie_target: next_target,
                            pos: sa.next_pos as usize,
                            depth: next_depth,
                            cost: next_cost,
                            exact_full: next_exact,
                            prev_sep: cur_sep,
                            u_syl_id,
                            u_end,
                            u_next,
                            preedit: next_pre,
                            code: next_code,
                        });
                    }
                }
            }

            // 1b. UserStore exact syllable matches
            if let Some(store) = store {
                struct UserFrame {
                    pos: usize,
                    trie_target: u32,
                    depth: u8,
                    cost: f32,
                    min_syl_uni: f32,
                    exact_full: bool,
                    prev_sep: bool,
                    u_syl_id: u16,
                    u_end: u16,
                    u_next: u16,
                    preedit: String,
                    code: String,
                }
                let mut ustack = vec![UserFrame {
                    pos: start_pos,
                    trie_target: 0,
                    depth: 0,
                    cost: 0.0,
                    min_syl_uni: 0.0,
                    exact_full: true,
                    prev_sep: false,
                    u_syl_id: 0,
                    u_end: 0,
                    u_next: 0,
                    preedit: String::new(),
                    code: String::new(),
                }];
                let mut u_exp = 0usize;
                while let Some(uf) = ustack.pop() {
                    if u_exp >= MAX_NINE_KEY_USER_EXPANSIONS {
                        break;
                    }
                    u_exp += 1;
                    if uf.pos >= n || uf.depth >= 32 {
                        continue;
                    }
                    for sa in &syl_dag[uf.pos] {
                        if sa.kind != ARC_EXACT && sa.kind != ARC_FUZZY {
                            continue;
                        }
                        let syl_txt = dict.syllable_text(sa.syl_id);
                        let next_code = if uf.code.is_empty() {
                            syl_txt.to_owned()
                        } else {
                            format!("{} {}", uf.code, syl_txt)
                        };
                        if !store.has_code_prefix(&next_code) {
                            continue;
                        }
                        let next_trie = if uf.trie_target != u32::MAX
                            && (uf.trie_target & TRIE_LEAF_BIT) == 0
                        {
                            dict.trie_step(uf.trie_target, sa.syl_id)
                                .unwrap_or(u32::MAX)
                        } else {
                            u32::MAX
                        };
                        let syl_uni = self
                            .syl_best_unigram
                            .get(sa.syl_id as usize)
                            .copied()
                            .unwrap_or(-12.0);
                        let next_min_syl_uni = if uf.depth == 0 {
                            syl_uni
                        } else {
                            uf.min_syl_uni.min(syl_uni)
                        };
                        let next_depth = uf.depth + 1;
                        let cur_sep = sa.locked || (sa.next_pos > sa.end);
                        let next_pre = join_preedit(&uf.preedit, uf.prev_sep, syl_txt);
                        let next_exact = uf.exact_full && (sa.kind == ARC_EXACT);
                        let is_full_span = start_pos == start0 && sa.next_pos as usize == n;
                        let (u_syl_id, u_end, u_next) =
                            if sa.start as usize == unlocked_start && sa.kind == ARC_EXACT {
                                (sa.syl_id, sa.end, sa.next_pos)
                            } else {
                                (uf.u_syl_id, uf.u_end, uf.u_next)
                            };
                        for (mi, um) in store.lookup_exact(&next_code).iter().enumerate() {
                            let rank_tie = -(mi as f32) * 0.01;
                            let mut dict_wid = u32::MAX;
                            let mut dict_uni = 0.0f32;
                            let mut in_dict = false;
                            if next_trie != u32::MAX {
                                let (pstart, pcount) = dict.postings_range(next_trie);
                                for i in 0..pcount {
                                    let packed = dict.posting_at(pstart + i);
                                    let wid = posting_word_id(packed);
                                    if dict.word_text(wid) == um.text {
                                        let rpen = posting_reading_penalty(packed);
                                        dict_uni = dict.word_unigram(wid) - rpen;
                                        dict_wid = if next_depth == 1 && rpen > 0.5 {
                                            u32::MAX
                                        } else {
                                            wid
                                        };
                                        in_dict = true;
                                        break;
                                    }
                                }
                            }
                            let (base_uni, bonus) = if is_full_span {
                                let freq_boost = if um.learned && !um.my_word {
                                    (0.25 * (um.commits.max(0) as f32).ln_1p()).min(2.0)
                                } else {
                                    0.0
                                };
                                let b = if um.my_word {
                                    MY_WORD_BONUS
                                } else if um.learned {
                                    LEARNED_BONUS
                                } else {
                                    USER_WORD_BONUS
                                } + freq_boost
                                    + rank_tie;
                                (-2.0, b)
                            } else {
                                let oov_uni = (next_min_syl_uni - 2.5).clamp(-14.0, -6.0);
                                let bu = if in_dict { dict_uni } else { oov_uni };
                                let freq_boost = if um.learned && !um.my_word {
                                    (0.25 * (um.commits.max(0) as f32).ln_1p()).min(1.0)
                                } else {
                                    0.0
                                };
                                let b = if um.my_word {
                                    SUB_SPAN_MY_WORD_BONUS
                                } else if um.learned {
                                    SUB_SPAN_LEARNED_BASE + freq_boost
                                } else {
                                    SUB_SPAN_USER_WORD_BONUS
                                } + rank_tie;
                                (bu, b)
                            };
                            add_arc(
                                &mut lattice,
                                &mut pos_dedup,
                                start_pos,
                                WordArc {
                                    start: start_pos as u16,
                                    end: sa.end,
                                    next_pos: sa.next_pos,
                                    word_id: dict_wid,
                                    text: um.text.clone(),
                                    preedit: next_pre.clone(),
                                    canonical_code: next_code.clone(),
                                    unigram: base_uni,
                                    extra_cost: uf.cost + sa.cost,
                                    user_bonus: bonus,
                                    syl_count: next_depth,
                                    edits: 0,
                                    _is_word: next_depth > 1,
                                    learned: um.learned,
                                    exact_full: next_exact,
                                    has_passthrough: false,
                                    ends_with_sep: cur_sep,
                                    unlocked_syl_id: u_syl_id,
                                    _unlocked_end: u_end,
                                    _unlocked_next_pos: u_next,
                                    my_word: um.my_word,
                                    user_commits: um.commits,
                                    user_last_time: um.last_time,
                                    user_weight: um.weight,
                                    is_latin: false,
                                },
                            );
                        }
                        if next_depth < 32 && (sa.next_pos as usize) < n {
                            ustack.push(UserFrame {
                                pos: sa.next_pos as usize,
                                trie_target: next_trie,
                                depth: next_depth,
                                cost: uf.cost + sa.cost,
                                min_syl_uni: next_min_syl_uni,
                                exact_full: next_exact,
                                prev_sep: cur_sep,
                                u_syl_id,
                                u_end,
                                u_next,
                                preedit: next_pre,
                                code: next_code,
                            });
                        }
                    }
                }
            }

            // 2. Abbreviation Index (short 9-key inputs n <= 8)
            if n <= 8 {
                let max_abbr_len: u8 = if start_pos == start0 {
                    4
                } else if n <= 6 {
                    3
                } else {
                    2
                };
                struct AbbrFrame {
                    pos: usize,
                    len: u8,
                    prev_sep: bool,
                    inits: [u8; 4],
                    preedit: String,
                }
                let mut astack = vec![AbbrFrame {
                    pos: start_pos,
                    len: 0,
                    prev_sep: false,
                    inits: [0; 4],
                    preedit: String::new(),
                }];
                let mut a_exp = 0usize;
                let mut a_lookups = 0usize;
                while let Some(af) = astack.pop() {
                    if a_exp >= MAX_NINE_KEY_ABBR_EXPANSIONS || a_lookups >= MAX_NINE_KEY_ABBR_LOOKUPS
                    {
                        break;
                    }
                    a_exp += 1;
                    if af.pos >= n || af.len >= max_abbr_len {
                        continue;
                    }
                    for sa in &syl_dag[af.pos] {
                        if sa.kind != ARC_INITIAL {
                            continue;
                        }
                        let mut nxt_inits = af.inits;
                        let nxt_len = af.len + 1;
                        nxt_inits[af.len as usize] = sa.init_id;
                        let nxt_pre =
                            join_preedit(&af.preedit, af.prev_sep, initial_text_of(sa.init_id));
                        let cur_sep = sa.locked || (sa.next_pos > sa.end);
                        let nxt_pos = sa.next_pos as usize;

                        if nxt_len >= 2 {
                            let mut opts = [[0u8; 2]; 4];
                            let mut cnt = [1usize; 4];
                            for i in 0..nxt_len as usize {
                                let (o, c) = expand_abbr_init(nxt_inits[i]);
                                opts[i] = o;
                                cnt[i] = c;
                            }
                            let total_combos = cnt[0] * cnt[1] * cnt[2] * cnt[3];
                            for combo in 0..total_combos {
                                if a_lookups >= MAX_NINE_KEY_ABBR_LOOKUPS {
                                    break;
                                }
                                a_lookups += 1;
                                let mut seq = [0u8; 4];
                                let mut rem = combo;
                                for i in 0..nxt_len as usize {
                                    seq[i] = opts[i][rem % cnt[i]];
                                    rem /= cnt[i];
                                }
                                let key = pack_abbr_key(&seq[..nxt_len as usize]);
                                let (astart, acount) = dict.abbr_lookup_range(key);
                                let abbr_cost = if nxt_len >= 4 {
                                    NINE_KEY_ABBR4_PENALTY
                                } else if nxt_len == 3 {
                                    NINE_KEY_ABBR3_PENALTY
                                } else {
                                    NINE_KEY_ABBR2_PENALTY
                                };
                                for i in 0..acount.min(6) {
                                    let wid = dict.abbr_word_at(astart + i);
                                    add_arc(
                                        &mut lattice,
                                        &mut pos_dedup,
                                        start_pos,
                                        WordArc {
                                            start: start_pos as u16,
                                            end: sa.end,
                                            next_pos: sa.next_pos,
                                            word_id: wid,
                                            text: dict.word_text(wid),
                                            preedit: nxt_pre.clone(),
                                            canonical_code: nxt_pre.clone(),
                                            unigram: dict.word_unigram(wid),
                                            extra_cost: abbr_cost,
                                            user_bonus: 0.0,
                                            syl_count: nxt_len,
                                            edits: 0,
                                            _is_word: true,
                                            learned: false,
                                            exact_full: false,
                                            has_passthrough: false,
                                            ends_with_sep: cur_sep,
                                            unlocked_syl_id: 0,
                                            _unlocked_end: 0,
                                            _unlocked_next_pos: 0,
                                            my_word: false,
                                            user_commits: 0,
                                            user_last_time: 0,
                                            user_weight: 0,
                                            is_latin: false,
                                        },
                                    );
                                }
                                if let Some(store) = store {
                                    if start_pos == start0 && sa.next_pos as usize == n {
                                        for (mi, um) in store.lookup_abbr(key).iter().enumerate() {
                                            let rank_tie = -(mi as f32) * 0.01;
                                            let bonus = if um.my_word {
                                                MY_WORD_BONUS
                                            } else {
                                                1.5
                                            } + rank_tie;
                                            add_arc(
                                                &mut lattice,
                                                &mut pos_dedup,
                                                start_pos,
                                                WordArc {
                                                    start: start_pos as u16,
                                                    end: sa.end,
                                                    next_pos: sa.next_pos,
                                                    word_id: u32::MAX,
                                                    text: um.text.clone(),
                                                    preedit: nxt_pre.clone(),
                                                    canonical_code: um.code.clone(),
                                                    unigram: -2.0,
                                                    extra_cost: abbr_cost,
                                                    user_bonus: bonus,
                                                    syl_count: nxt_len,
                                                    edits: 0,
                                                    _is_word: true,
                                                    learned: um.my_word,
                                                    exact_full: false,
                                                    has_passthrough: false,
                                                    ends_with_sep: cur_sep,
                                                    unlocked_syl_id: 0,
                                                    _unlocked_end: 0,
                                                    _unlocked_next_pos: 0,
                                                    my_word: um.my_word,
                                                    user_commits: um.commits,
                                                    user_last_time: um.last_time,
                                                    user_weight: um.weight,
                                                    is_latin: false,
                                                },
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        if nxt_len < max_abbr_len && nxt_pos < n {
                            astack.push(AbbrFrame {
                                pos: nxt_pos,
                                len: nxt_len,
                                prev_sep: cur_sep,
                                inits: nxt_inits,
                                preedit: nxt_pre,
                            });
                        }
                    }
                }
            }

            // 3. Fallback single-char initial arc
            if lattice[start_pos].is_empty() {
                for sa in &syl_dag[start_pos] {
                    if sa.kind != ARC_INITIAL {
                        continue;
                    }
                    let init_txt = initial_text_of(sa.init_id);
                    let (lo, hi) = dict.syllable_prefix_range(init_txt);
                    if lo <= hi {
                        let mut best_eff = -1e9f32;
                        let mut best_wid = u32::MAX;
                        let mut best_sid = 0u16;
                        dict.trie_range(0, lo, hi, |sid, tgt| {
                            let (pstart, pcount) = dict.postings_range(tgt);
                            if pcount > 0 {
                                let packed = dict.posting_at(pstart);
                                let wid = posting_word_id(packed);
                                let eff = dict.word_unigram(wid) - posting_reading_penalty(packed);
                                if eff > best_eff {
                                    best_eff = eff;
                                    best_wid = wid;
                                    best_sid = sid;
                                }
                            }
                        });
                        if best_wid != u32::MAX {
                            let cur_sep = sa.locked || (sa.next_pos > sa.end);
                            add_arc(
                                &mut lattice,
                                &mut pos_dedup,
                                start_pos,
                                WordArc {
                                    start: start_pos as u16,
                                    end: sa.end,
                                    next_pos: sa.next_pos,
                                    word_id: best_wid,
                                    text: dict.word_text(best_wid),
                                    preedit: init_txt.to_owned(),
                                    canonical_code: dict.syllable_text(best_sid).to_owned(),
                                    unigram: best_eff,
                                    extra_cost: 7.5,
                                    user_bonus: 0.0,
                                    syl_count: 1,
                                    edits: 0,
                                    _is_word: false,
                                    learned: false,
                                    exact_full: false,
                                    has_passthrough: false,
                                    ends_with_sep: cur_sep,
                                    unlocked_syl_id: 0,
                                    _unlocked_end: 0,
                                    _unlocked_next_pos: 0,
                                    my_word: false,
                                    user_commits: 0,
                                    user_last_time: 0,
                                    user_weight: 0,
                                    is_latin: false,
                                },
                            );
                        }
                    }
                }
            }

            // 4. Guaranteed full-span coverage: raw digit passthrough
            if lattice[start_pos].is_empty() {
                let end = (start_pos + 1) as u16;
                let next_p = skip_quotes(bytes, start_pos + 1) as u16;
                let ch = (bytes[start_pos] as char).to_string();
                add_arc(
                    &mut lattice,
                    &mut pos_dedup,
                    start_pos,
                    WordArc {
                        start: start_pos as u16,
                        end,
                        next_pos: next_p,
                        word_id: u32::MAX,
                        text: ch.clone(),
                        preedit: ch.clone(),
                        canonical_code: ch,
                        unigram: -15.0,
                        extra_cost: PASSTHROUGH_PENALTY,
                        user_bonus: 0.0,
                        syl_count: 1,
                        edits: 0,
                        _is_word: false,
                        learned: false,
                        exact_full: false,
                        has_passthrough: true,
                        ends_with_sep: next_p > end,
                        unlocked_syl_id: 0,
                        _unlocked_end: 0,
                        _unlocked_next_pos: 0,
                        my_word: false,
                        user_commits: 0,
                        user_last_time: 0,
                        user_weight: 0,
                        is_latin: false,
                    },
                );
            }

            // 5. Beam-prune lattice[start_pos]
            if lattice[start_pos].len() > MAX_NINE_KEY_ARCS_PER_POS {
                let vec = &mut lattice[start_pos];
                vec.sort_by(|a, b| {
                    b.learned.cmp(&a.learned).then_with(|| {
                        desc_f32(
                            a.unigram - a.extra_cost + a.user_bonus,
                            b.unigram - b.extra_cost + b.user_bonus,
                        )
                    })
                });
                let mut pruned: Vec<WordArc> = Vec::with_capacity(MAX_NINE_KEY_ARCS_PER_POS);
                let mut per_end: HashMap<u16, usize> = HashMap::new();
                for a in vec.drain(..) {
                    let cnt = per_end.entry(a.end).or_insert(0);
                    if a.learned || *cnt < MAX_NINE_KEY_ARCS_PER_END {
                        *cnt += 1;
                        pruned.push(a);
                        if pruned.len() >= MAX_NINE_KEY_ARCS_PER_POS {
                            break;
                        }
                    }
                }
                *vec = pruned;
            }
        }

        // 6. Full-span custom My words / user words
        if locked_syls.is_empty() {
            if let Some(store) = store {
                let mut trim_end = n;
                while trim_end > start0 && bytes[trim_end - 1] == b'\'' {
                    trim_end -= 1;
                }
                let trimmed = &input[start0..trim_end];
                if !trimmed.is_empty() && !trimmed.contains('\'') {
                    let custom_matches = store.lookup_nine_key_custom_code(trimmed);
                    if !custom_matches.is_empty() {
                        pos_dedup.clear();
                        for (i, a) in lattice[start0].iter().enumerate() {
                            pos_dedup.insert((a.end, a.text.clone()), i);
                        }
                        for (mi, um) in custom_matches.iter().enumerate() {
                            let rank_tie = -(mi as f32) * 0.01;
                            let bonus = if um.my_word {
                                MY_WORD_BONUS
                            } else {
                                USER_WORD_BONUS
                            } + rank_tie;
                            add_arc(
                                &mut lattice,
                                &mut pos_dedup,
                                start0,
                                WordArc {
                                    start: start0 as u16,
                                    end: n as u16,
                                    next_pos: n as u16,
                                    word_id: u32::MAX,
                                    text: um.text.clone(),
                                    preedit: if um.code.is_empty() {
                                        trimmed.to_owned()
                                    } else {
                                        um.code.clone()
                                    },
                                    canonical_code: um.code.clone(),
                                    unigram: -2.0,
                                    extra_cost: 0.0,
                                    user_bonus: bonus,
                                    syl_count: 1,
                                    edits: 0,
                                    _is_word: true,
                                    learned: um.learned,
                                    exact_full: true,
                                    has_passthrough: false,
                                    ends_with_sep: false,
                                    unlocked_syl_id: 0,
                                    _unlocked_end: 0,
                                    _unlocked_next_pos: 0,
                                    my_word: um.my_word,
                                    user_commits: um.commits,
                                    user_last_time: um.last_time,
                                    user_weight: um.weight,
                                    is_latin: false,
                                },
                            );
                        }
                    }
                }
            }
        }

        // 7. Bounded synthetic `个`-split verb-object arc
        let ge_id = dict.find_syllable("ge");
        if ge_id != 0 && (6..=20).contains(&n) {
            struct SylSeq {
                pos: usize,
                prev_sep: bool,
                sids: Vec<u16>,
                preedit: String,
            }
            let mut seqs = vec![SylSeq {
                pos: start0,
                prev_sep: false,
                sids: Vec::new(),
                preedit: String::new(),
            }];
            let mut full34 = Vec::new();
            let mut seq_exp = 0usize;
            while let Some(cur) = seqs.pop() {
                if seq_exp >= 128 {
                    break;
                }
                seq_exp += 1;
                if cur.pos == n {
                    if cur.sids.len() == 3 || cur.sids.len() == 4 {
                        full34.push(cur);
                    }
                    continue;
                }
                if cur.sids.len() >= 4 {
                    continue;
                }
                for sa in &syl_dag[cur.pos] {
                    if sa.kind != ARC_EXACT || !self.syl_trie_exists[sa.syl_id as usize] {
                        continue;
                    }
                    let mut nxt_sids = cur.sids.clone();
                    nxt_sids.push(sa.syl_id);
                    let nxt_pre =
                        join_preedit(&cur.preedit, cur.prev_sep, dict.syllable_text(sa.syl_id));
                    seqs.push(SylSeq {
                        pos: sa.next_pos as usize,
                        prev_sep: sa.locked || (sa.next_pos > sa.end),
                        sids: nxt_sids,
                        preedit: nxt_pre,
                    });
                }
            }
            if !full34.is_empty() {
                pos_dedup.clear();
                for (i, a) in lattice[start0].iter().enumerate() {
                    pos_dedup.insert((a.end, a.text.clone()), i);
                }
                for seq in &full34 {
                    for i in 1..seq.sids.len().saturating_sub(1) {
                        if seq.sids[i] != ge_id {
                            continue;
                        }
                        let mut target = 0u32;
                        let mut ok = true;
                        for (j, &sid) in seq.sids.iter().enumerate() {
                            if j == i {
                                continue;
                            }
                            if (target & TRIE_LEAF_BIT) != 0 {
                                ok = false;
                                break;
                            }
                            match dict.trie_step(target, sid) {
                                Some(t) => target = t,
                                None => {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                        if !ok {
                            continue;
                        }
                        let (pstart, pcount) = dict.postings_range(target);
                        for p in 0..pcount.min(6) {
                            let packed = dict.posting_at(pstart + p);
                            let wid = posting_word_id(packed);
                            if dict.word_char_len(wid) as usize != seq.sids.len() - 1 {
                                continue;
                            }
                            let base_text = dict.word_text(wid);
                            let cps: Vec<char> = base_text.chars().collect();
                            if cps.len() != seq.sids.len() - 1 || NON_VERB_START.contains(&cps[0]) {
                                continue;
                            }
                            let mut split_text = String::with_capacity(base_text.len() + 3);
                            for (k, &ch) in cps.iter().enumerate() {
                                if k == i {
                                    split_text.push('个');
                                }
                                split_text.push(ch);
                            }
                            let mut code = String::new();
                            for &sid in &seq.sids {
                                if !code.is_empty() {
                                    code.push(' ');
                                }
                                code.push_str(dict.syllable_text(sid));
                            }
                            let uni = dict.word_unigram(wid);
                            let pen = posting_reading_penalty(packed) + 0.35;
                            add_arc(
                                &mut lattice,
                                &mut pos_dedup,
                                start0,
                                WordArc {
                                    start: start0 as u16,
                                    end: n as u16,
                                    next_pos: n as u16,
                                    word_id: u32::MAX,
                                    text: split_text,
                                    preedit: seq.preedit.clone(),
                                    canonical_code: code,
                                    unigram: uni,
                                    extra_cost: pen,
                                    user_bonus: 0.0,
                                    syl_count: seq.sids.len() as u8,
                                    edits: 0,
                                    _is_word: true,
                                    learned: false,
                                    exact_full: true,
                                    has_passthrough: false,
                                    ends_with_sep: false,
                                    unlocked_syl_id: 0,
                                    _unlocked_end: 0,
                                    _unlocked_next_pos: 0,
                                    my_word: false,
                                    user_commits: 0,
                                    user_last_time: 0,
                                    user_weight: 0,
                                    is_latin: false,
                                },
                            );
                        }
                    }
                }
            }
        }

        lattice
    }

    fn compute_nine_key_sidebar(
        &self,
        input: &str,
        syl_dag: &[Vec<SylArc>],
        lattice: &[Vec<WordArc>],
        locked_syls: &[LockedSyllable],
        unlocked_start: usize,
        top_leading_token: &str,
    ) -> Vec<NineKeySidebarEntry> {
        let bytes = input.as_bytes();
        let n = bytes.len();
        let Some(dict) = self.dict() else {
            return Vec::new();
        };
        if unlocked_start >= n {
            return Vec::new();
        }

        let start0 = skip_quotes(bytes, 0);
        const NEG_INF: f32 = -1e30;

        let active_prefix: &str = locked_syls
            .last()
            .filter(|last| {
                last.is_prefix && last.next_pos == last.raw_end && last.raw_start == unlocked_start
            })
            .map(|last| last.text.as_str())
            .unwrap_or("");

        let mut fwd_best = vec![NEG_INF; unlocked_start + 1];
        if start0 <= unlocked_start {
            fwd_best[start0] = 0.0;
        }
        for pos in start0..unlocked_start {
            if fwd_best[pos] <= NEG_INF * 0.5 {
                continue;
            }
            for a in &lattice[pos] {
                if (a.next_pos as usize) <= unlocked_start {
                    let step = a.unigram - WORD_PENALTY - a.extra_cost + a.user_bonus
                        - if pos > start0 { BACKOFF_PENALTY } else { 0.0 };
                    fwd_best[a.next_pos as usize] =
                        fwd_best[a.next_pos as usize].max(fwd_best[pos] + step);
                }
            }
        }

        let mut back_best = vec![NEG_INF; n + 1];
        let mut back_clean = vec![false; n + 1];
        back_best[n] = 0.0;
        back_clean[n] = true;
        for pos in (unlocked_start..n).rev() {
            for a in &lattice[pos] {
                let np = a.next_pos as usize;
                if np > n || back_best[np] <= NEG_INF * 0.5 {
                    continue;
                }
                let clean = !a.has_passthrough && back_clean[np];
                let val = a.unigram - WORD_PENALTY - a.extra_cost + a.user_bonus - BACKOFF_PENALTY
                    + back_best[np];
                if (clean && !back_clean[pos]) || (clean == back_clean[pos] && val > back_best[pos])
                {
                    back_clean[pos] = clean;
                    back_best[pos] = val;
                }
            }
        }

        struct ScoredEntry {
            entry: NineKeySidebarEntry,
            is_exact: bool,
            clean: bool,
            score: f32,
        }
        let mut by_syl: HashMap<u16, ScoredEntry> = HashMap::new();
        let mut seen_texts: HashSet<String> = HashSet::new();

        let prefix_base = if fwd_best[unlocked_start] > NEG_INF * 0.5 {
            fwd_best[unlocked_start]
        } else {
            0.0
        };
        for sa in &syl_dag[unlocked_start] {
            if sa.kind != ARC_EXACT
                || sa.syl_id == 0
                || (sa.syl_id as usize) >= self.syl_trie_exists.len()
                || !self.syl_trie_exists[sa.syl_id as usize]
            {
                continue;
            }
            let txt = dict.syllable_text(sa.syl_id);
            if txt.len() == 1 && self.syl_best_unigram[sa.syl_id as usize] <= -9.0 {
                continue;
            }
            if !active_prefix.is_empty() && !txt.starts_with(active_prefix) {
                continue;
            }
            let np = sa.next_pos as usize;
            let clean = np <= n && back_clean[np];
            let sc = if clean {
                prefix_base + self.syl_best_unigram[sa.syl_id as usize]
                    - WORD_PENALTY
                    - BACKOFF_PENALTY
                    + back_best[np]
            } else {
                prefix_base + self.syl_best_unigram[sa.syl_id as usize] - 30.0
            };
            let entry = NineKeySidebarEntry {
                text: txt.to_owned(),
                raw_start: sa.start as usize,
                raw_end: sa.end as usize,
                next_pos: np,
                syl_id: sa.syl_id,
                init_id: sa.init_id,
                is_prefix: false,
            };
            match by_syl.get_mut(&sa.syl_id) {
                None => {
                    by_syl.insert(
                        sa.syl_id,
                        ScoredEntry {
                            entry,
                            is_exact: true,
                            clean,
                            score: sc,
                        },
                    );
                }
                Some(cur) => {
                    if (clean && !cur.clean) || (clean == cur.clean && sc > cur.score) {
                        cur.clean = clean;
                        cur.score = sc;
                    }
                }
            }
        }

        for pos in start0..=unlocked_start {
            if fwd_best[pos] <= NEG_INF * 0.5 {
                continue;
            }
            for a in &lattice[pos] {
                let np = a.next_pos as usize;
                if a.unlocked_syl_id == 0 || np > n || back_best[np] <= NEG_INF * 0.5 {
                    continue;
                }
                if let Some(cur) = by_syl.get_mut(&a.unlocked_syl_id) {
                    let clean = !a.has_passthrough && back_clean[np];
                    let val = fwd_best[pos] + a.unigram - WORD_PENALTY - a.extra_cost
                        + a.user_bonus
                        - if pos > start0 { BACKOFF_PENALTY } else { 0.0 }
                        + back_best[np];
                    if (clean && !cur.clean) || (clean == cur.clean && val > cur.score) {
                        cur.clean = clean;
                        cur.score = val;
                    }
                }
            }
        }

        let mut items: Vec<ScoredEntry> = Vec::with_capacity(by_syl.len() + 12);
        for (_, se) in by_syl {
            seen_texts.insert(se.entry.text.clone());
            items.push(se);
        }

        let mut span_max = 0usize;
        while unlocked_start + span_max < n
            && span_max < 5
            && bytes[unlocked_start + span_max] != b'\''
        {
            span_max += 1;
        }
        for len in 1..=span_max {
            if !active_prefix.is_empty() && len <= active_prefix.len() {
                continue;
            }
            let sub = &input[unlocked_start..unlocked_start + len];
            let Some(pit) = self.nine_key_partial_prefix_map.get(sub) else {
                continue;
            };
            let end_pos = unlocked_start + len;
            let next_p = skip_quotes(bytes, end_pos);
            let reaches_end = end_pos == n;
            let clean = reaches_end || (next_p <= n && back_clean[next_p]);
            for pp in pit {
                if !active_prefix.is_empty() && !pp.text.starts_with(active_prefix) {
                    continue;
                }
                if !seen_texts.insert(pp.text.clone()) {
                    continue;
                }
                let iid = if matches!(pp.text.as_str(), "ch" | "sh" | "zh") || pp.text.len() == 1 {
                    initial_id_of(&pp.text)
                } else {
                    0
                };
                let sc = pp.best_uni
                    + if reaches_end {
                        0.0
                    } else if clean {
                        back_best[next_p] - BACKOFF_PENALTY
                    } else {
                        -25.0
                    };
                items.push(ScoredEntry {
                    entry: NineKeySidebarEntry {
                        text: pp.text.clone(),
                        raw_start: unlocked_start,
                        raw_end: end_pos,
                        next_pos: next_p,
                        syl_id: 0,
                        init_id: iid,
                        is_prefix: true,
                    },
                    is_exact: false,
                    clean,
                    score: sc,
                });
            }
        }

        items.sort_by(|a, b| {
            let a_top = !top_leading_token.is_empty() && a.entry.text == top_leading_token;
            let b_top = !top_leading_token.is_empty() && b.entry.text == top_leading_token;
            b_top
                .cmp(&a_top)
                .then_with(|| b.is_exact.cmp(&a.is_exact))
                .then_with(|| b.clean.cmp(&a.clean))
                .then_with(|| {
                    if !a.is_exact {
                        b.entry.raw_end.cmp(&a.entry.raw_end)
                    } else {
                        Ordering::Equal
                    }
                })
                .then_with(|| {
                    if (a.score - b.score).abs() > 1e-4 {
                        desc_f32(a.score, b.score)
                    } else {
                        Ordering::Equal
                    }
                })
                .then_with(|| b.entry.raw_end.cmp(&a.entry.raw_end))
                .then_with(|| a.entry.text.cmp(&b.entry.text))
        });

        items
            .into_iter()
            .take(MAX_NINE_KEY_SIDEBAR)
            .map(|se| se.entry)
            .collect()
    }

    /// 9-key (T9 / 九宫格) lattice decode + ranked syllable-prefix sidebar (#739).
    pub fn decode_nine_key(
        &self,
        active_input: &str,
        locked_syls: &[LockedSyllable],
        store: Option<&UserStore>,
        max_candidates: i32,
        include_emoji: bool,
        prev_word_id: u32,
    ) -> NineKeyDecodeResult {
        let mut res = NineKeyDecodeResult::default();
        let Some(dict) = self.dict() else {
            return res;
        };
        if active_input.is_empty() || !active_input.is_ascii() || max_candidates <= 0 {
            return res;
        }
        let max_cands = max_candidates as usize;
        let bytes = active_input.as_bytes();
        let n = bytes.len();
        let start0 = skip_quotes(bytes, 0);
        if start0 >= n {
            return res;
        }

        let (unlocked_start, locked_complete_count) = match locked_syls.last() {
            Some(last) if last.is_prefix && last.next_pos == last.raw_end => {
                (last.raw_start, locked_syls.len() - 1)
            }
            Some(last) => (
                skip_quotes(bytes, last.next_pos.min(n)),
                locked_syls.len(),
            ),
            None => (start0, 0),
        };

        let dag = self.parse_nine_key_syllables(active_input, locked_syls);
        let lattice =
            self.build_nine_key_word_lattice(active_input, &dag, locked_syls, store, unlocked_start);
        let full = self.run_viterbi_n_best(
            active_input,
            &lattice,
            MAX_NINE_KEY_FULL_BEST,
            0,
            false,
            prev_word_id,
        );

        let out = &mut res.candidates;
        let mut seen: HashSet<String> = HashSet::new();
        let push_unique =
            |out: &mut Vec<DecodedCandidate>, seen: &mut HashSet<String>, c: DecodedCandidate| {
                if out.len() >= max_cands {
                    return;
                }
                if seen.insert(c.text.clone()) {
                    out.push(c);
                }
            };

        // 1. Pin exact full-span learned / My words at rank 0 (#510)
        {
            let mut pinned: Vec<&WordArc> = lattice[start0]
                .iter()
                .filter(|a| a.next_pos as usize == n && a.learned)
                .collect();
            pinned.sort_by(|a, b| {
                b.my_word.cmp(&a.my_word).then_with(|| {
                    if a.my_word {
                        b.user_weight
                            .cmp(&a.user_weight)
                            .then_with(|| desc_f32(b.extra_cost, a.extra_cost))
                            .then_with(|| a.text.cmp(&b.text))
                    } else {
                        b.user_commits
                            .cmp(&a.user_commits)
                            .then_with(|| b.user_last_time.cmp(&a.user_last_time))
                            .then_with(|| {
                                desc_f32(a.user_bonus - a.extra_cost, b.user_bonus - b.extra_cost)
                            })
                            .then_with(|| a.text.cmp(&b.text))
                    }
                })
            });
            for a in pinned {
                push_unique(
                    out,
                    &mut seen,
                    DecodedCandidate {
                        text: a.text.clone(),
                        preedit: a.preedit.clone(),
                        canonical_code: a.canonical_code.clone(),
                        raw_end: n,
                        score: a.unigram + a.user_bonus,
                        learned: true,
                        exact_full: a.exact_full,
                        ..Default::default()
                    },
                );
            }
        }

        // 2. Emit full-span Viterbi/A* paths
        let top_syls = if !full.is_empty() && full[0].sentence {
            full[0]
                .preedit
                .split(|c| c == ' ' || c == '\'')
                .filter(|t| !t.is_empty())
                .count()
        } else {
            0
        };
        let interleave_prefix = !full.is_empty() && full[0].sentence && top_syls >= 5;
        let head_full = if interleave_prefix {
            full.len().min(4)
        } else {
            full.len()
        };
        for c in full.iter().take(head_full) {
            push_unique(out, &mut seen, c.clone());
        }

        let top_leading_token = out
            .first()
            .and_then(|c| {
                c.preedit
                    .split(|ch| ch == ' ' || ch == '\'')
                    .filter(|t| !t.is_empty())
                    .nth(locked_complete_count)
            })
            .unwrap_or("")
            .to_owned();
        res.sidebar = self.compute_nine_key_sidebar(
            active_input,
            &dag,
            &lattice,
            locked_syls,
            unlocked_start,
            &top_leading_token,
        );

        // 3. Emit additional full-span word arcs
        {
            let mut full_arcs: Vec<&WordArc> = lattice[start0]
                .iter()
                .filter(|a| a.next_pos as usize == n && !a.has_passthrough)
                .collect();
            full_arcs.sort_by(|a, b| {
                desc_f32(
                    a.unigram - a.extra_cost + a.user_bonus,
                    b.unigram - b.extra_cost + b.user_bonus,
                )
            });
            for a in full_arcs {
                push_unique(
                    out,
                    &mut seen,
                    DecodedCandidate {
                        text: a.text.clone(),
                        preedit: a.preedit.clone(),
                        canonical_code: a.canonical_code.clone(),
                        raw_end: n,
                        score: a.unigram - a.extra_cost + a.user_bonus,
                        learned: a.learned,
                        exact_full: a.exact_full,
                        ..Default::default()
                    },
                );
            }
        }

        // 4. Bounded deep full-span trie & abbr enumeration
        if out.len() < max_cands {
            struct DeepFrame {
                trie_target: u32,
                pos: usize,
                depth: u8,
                cost: f32,
                exact_full: bool,
                prev_sep: bool,
                preedit: String,
                code: String,
            }
            let mut dqueue = VecDeque::new();
            dqueue.push_back(DeepFrame {
                trie_target: 0,
                pos: start0,
                depth: 0,
                cost: 0.0,
                exact_full: true,
                prev_sep: false,
                preedit: String::new(),
                code: String::new(),
            });
            let mut deep_full: Vec<DecodedCandidate> = Vec::new();
            let mut deep_exp = 0usize;
            while let Some(f) = dqueue.pop_front() {
                if deep_exp >= MAX_NINE_KEY_TRIE_EXPANSIONS {
                    break;
                }
                deep_exp += 1;
                if f.pos == n && f.depth > 0 {
                    let (pstart, pcount) = dict.postings_range(f.trie_target);
                    for i in 0..pcount {
                        let packed = dict.posting_at(pstart + i);
                        let wid = posting_word_id(packed);
                        let eff = dict.word_unigram(wid) - posting_reading_penalty(packed) - f.cost;
                        deep_full.push(DecodedCandidate {
                            text: dict.word_text(wid),
                            preedit: f.preedit.clone(),
                            canonical_code: f.code.clone(),
                            raw_end: n,
                            score: eff,
                            exact_full: f.exact_full,
                            ..Default::default()
                        });
                    }
                    continue;
                }
                if f.pos >= n || f.depth >= MAX_WORD_SYLS || (f.trie_target & TRIE_LEAF_BIT) != 0 {
                    continue;
                }
                for sa in &dag[f.pos] {
                    if sa.kind == ARC_PARTIAL_LAST
                        && f.depth == 0
                        && sa.end as usize == n
                        && sa.lo_syl <= sa.hi_syl
                        && (sa.lo_syl > 1 || sa.hi_syl < dict.syllable_count())
                    {
                        let sub = &active_input[sa.start as usize..sa.end as usize];
                        dict.trie_range(0, sa.lo_syl, sa.hi_syl, |sid, tgt| {
                            let Some(sd) = self.syl_digits.get(sid as usize) else {
                                return;
                            };
                            if sd.len() < sub.len() || !sd.starts_with(sub) {
                                return;
                            }
                            let syl_txt = dict.syllable_text(sid);
                            let shown_part = &syl_txt[..syl_txt.len().min(sub.len())];
                            let (pstart, pcount) = dict.postings_range(tgt);
                            for i in 0..pcount.min(8) {
                                let packed = dict.posting_at(pstart + i);
                                let wid = posting_word_id(packed);
                                let eff = dict.word_unigram(wid)
                                    - posting_reading_penalty(packed)
                                    - sa.cost;
                                deep_full.push(DecodedCandidate {
                                    text: dict.word_text(wid),
                                    preedit: shown_part.to_owned(),
                                    canonical_code: syl_txt.to_owned(),
                                    raw_end: n,
                                    score: eff,
                                    ..Default::default()
                                });
                            }
                        });
                        continue;
                    }
                    if sa.kind != ARC_EXACT && sa.kind != ARC_FUZZY {
                        continue;
                    }
                    let Some(next_tgt) = dict.trie_step(f.trie_target, sa.syl_id) else {
                        continue;
                    };
                    let syl_txt = dict.syllable_text(sa.syl_id);
                    let next_pre = join_preedit(&f.preedit, f.prev_sep, syl_txt);
                    let next_code = if f.code.is_empty() {
                        syl_txt.to_owned()
                    } else {
                        format!("{} {}", f.code, syl_txt)
                    };
                    let cur_sep = sa.locked || (sa.next_pos > sa.end);
                    dqueue.push_back(DeepFrame {
                        trie_target: next_tgt,
                        pos: sa.next_pos as usize,
                        depth: f.depth + 1,
                        cost: f.cost + sa.cost,
                        exact_full: f.exact_full && (sa.kind == ARC_EXACT),
                        prev_sep: cur_sep,
                        preedit: next_pre,
                        code: next_code,
                    });
                }
            }
            deep_full.sort_by(|a, b| desc_f32(a.score, b.score));
            for c in deep_full {
                if out.len() >= max_cands {
                    break;
                }
                push_unique(out, &mut seen, c);
            }

            if n <= 6 && out.len() < max_cands {
                struct AbbrWalk {
                    pos: usize,
                    len: u8,
                    prev_sep: bool,
                    inits: [u8; 4],
                    preedit: String,
                }
                let mut astack = vec![AbbrWalk {
                    pos: start0,
                    len: 0,
                    prev_sep: false,
                    inits: [0; 4],
                    preedit: String::new(),
                }];
                let mut deep_abbr: Vec<DecodedCandidate> = Vec::new();
                let mut a_exp = 0usize;
                let mut a_look = 0usize;
                while let Some(aw) = astack.pop() {
                    if a_exp >= MAX_NINE_KEY_ABBR_EXPANSIONS || a_look >= MAX_NINE_KEY_ABBR_LOOKUPS
                    {
                        break;
                    }
                    a_exp += 1;
                    if aw.pos == n && aw.len >= 2 {
                        let mut opts = [[0u8; 2]; 4];
                        let mut cnt = [1usize; 4];
                        for i in 0..aw.len as usize {
                            let (o, c) = expand_abbr_init(aw.inits[i]);
                            opts[i] = o;
                            cnt[i] = c;
                        }
                        let combos = cnt[0] * cnt[1] * cnt[2] * cnt[3];
                        for c in 0..combos {
                            if a_look >= MAX_NINE_KEY_ABBR_LOOKUPS {
                                break;
                            }
                            a_look += 1;
                            let mut seq = [0u8; 4];
                            let mut rem = c;
                            for i in 0..aw.len as usize {
                                seq[i] = opts[i][rem % cnt[i]];
                                rem /= cnt[i];
                            }
                            let key = pack_abbr_key(&seq[..aw.len as usize]);
                            let abbr_cost = if aw.len >= 4 {
                                NINE_KEY_ABBR4_PENALTY
                            } else if aw.len == 3 {
                                NINE_KEY_ABBR3_PENALTY
                            } else {
                                NINE_KEY_ABBR2_PENALTY
                            };
                            let (astart, acount) = dict.abbr_lookup_range(key);
                            for i in 0..acount {
                                let wid = dict.abbr_word_at(astart + i);
                                deep_abbr.push(DecodedCandidate {
                                    text: dict.word_text(wid),
                                    preedit: aw.preedit.clone(),
                                    canonical_code: aw.preedit.clone(),
                                    raw_end: n,
                                    score: dict.word_unigram(wid) - abbr_cost,
                                    ..Default::default()
                                });
                            }
                        }
                        continue;
                    }
                    if aw.pos >= n || aw.len >= 4 {
                        continue;
                    }
                    for sa in &dag[aw.pos] {
                        if sa.kind != ARC_INITIAL {
                            continue;
                        }
                        let mut nxt_inits = aw.inits;
                        let nxt_len = aw.len + 1;
                        nxt_inits[aw.len as usize] = sa.init_id;
                        let nxt_pre =
                            join_preedit(&aw.preedit, aw.prev_sep, initial_text_of(sa.init_id));
                        let cur_sep = sa.locked || (sa.next_pos > sa.end);
                        astack.push(AbbrWalk {
                            pos: sa.next_pos as usize,
                            len: nxt_len,
                            prev_sep: cur_sep,
                            inits: nxt_inits,
                            preedit: nxt_pre,
                        });
                    }
                }
                deep_abbr.sort_by(|a, b| desc_f32(a.score, b.score));
                for c in deep_abbr {
                    if out.len() >= max_cands {
                        break;
                    }
                    push_unique(out, &mut seen, c);
                }
            }
        }

        // 5. Split-aligned prefix candidates
        if !out.is_empty() && out.len() < max_cands {
            let mut top_ends: HashSet<usize> = HashSet::new();
            let mut cur_pos = start0;
            for tok in out[0].preedit.split(|c| c == ' ' || c == '\'') {
                if tok.is_empty() {
                    continue;
                }
                cur_pos += tok.len();
                if cur_pos < n {
                    top_ends.insert(cur_pos);
                }
                cur_pos = skip_quotes(bytes, cur_pos);
                if cur_pos < n {
                    top_ends.insert(cur_pos);
                }
            }
            let mut aligned: Vec<&WordArc> = Vec::new();
            let mut unaligned: Vec<&WordArc> = Vec::new();
            for a in &lattice[start0] {
                if a.next_pos as usize >= n || a.has_passthrough {
                    continue;
                }
                if top_ends.contains(&(a.end as usize)) || top_ends.contains(&(a.next_pos as usize))
                {
                    aligned.push(a);
                } else {
                    unaligned.push(a);
                }
            }
            let by_len_score = |a: &&WordArc, b: &&WordArc| {
                b.end.cmp(&a.end).then_with(|| {
                    desc_f32(
                        a.unigram - a.extra_cost + a.user_bonus,
                        b.unigram - b.extra_cost + b.user_bonus,
                    )
                })
            };
            aligned.sort_by(by_len_score);
            unaligned.sort_by(by_len_score);
            for a in aligned {
                push_unique(
                    out,
                    &mut seen,
                    DecodedCandidate {
                        text: a.text.clone(),
                        preedit: a.preedit.clone(),
                        canonical_code: a.canonical_code.clone(),
                        raw_end: a.next_pos as usize,
                        score: a.unigram - a.extra_cost + a.user_bonus,
                        learned: a.learned,
                        exact_full: a.exact_full,
                        ..Default::default()
                    },
                );
            }
            for a in unaligned {
                push_unique(
                    out,
                    &mut seen,
                    DecodedCandidate {
                        text: a.text.clone(),
                        preedit: a.preedit.clone(),
                        canonical_code: a.canonical_code.clone(),
                        raw_end: a.next_pos as usize,
                        score: a.unigram - a.extra_cost + a.user_bonus,
                        learned: a.learned,
                        exact_full: a.exact_full,
                        ..Default::default()
                    },
                );
            }
        }

        // 6. Deferred full-span sentence alternatives
        if interleave_prefix && out.len() < max_cands {
            for c in full.into_iter().skip(head_full) {
                push_unique(out, &mut seen, c);
            }
        }

        // 7. Emoji candidates for top Han candidate
        if include_emoji && !out.is_empty() {
            let emojis = dict.lookup_emoji(&out[0].text);
            if !emojis.is_empty() {
                let top_pre = out[0].preedit.clone();
                let top_raw_end = out[0].raw_end;
                let top_score = out[0].score;
                let mut inserted = 0usize;
                for emo in emojis {
                    if !seen.insert(emo.clone()) {
                        continue;
                    }
                    let insert_at = if inserted == 0 {
                        1usize.min(out.len())
                    } else {
                        (4 + inserted - 1).min(out.len())
                    };
                    out.insert(
                        insert_at,
                        DecodedCandidate {
                            text: emo,
                            preedit: top_pre.clone(),
                            raw_end: top_raw_end,
                            score: top_score - 0.1,
                            ..Default::default()
                        },
                    );
                    inserted += 1;
                }
                if out.len() > max_cands {
                    out.truncate(max_cands);
                }
            }
        }

        res
    }
}
