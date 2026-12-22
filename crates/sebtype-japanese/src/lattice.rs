// SebType core: Japanese kana-to-kanji lattice, POS Viterbi + A* N-best, bunsetsu segmenter,
// predictor, and typo recovery. Zero external deps. Apache-2.0, SebType.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::Arc;

use crate::dict::{
    append_utf8, char_to_kana_id, has_kana_text, hiragana_to_katakana, is_hiragana,
    is_katakana_text, next_codepoint, to_half_width_katakana, BigramSlice, JaDict, UserPosInfo,
    CONN_INVALID_COST, SURF_EQ_KATAKANA, SURF_EQ_READING, TRIE_LEAF_BIT,
};
use crate::romaji::RomajiBuffer;
use crate::store::{JaStore, POS_NOUN};

const INF_COST: i32 = 1_000_000_000;
const BEAM_PER_POS: usize = 32;
const MAX_POSTINGS_PER_SPAN: usize = 20;
const EXACT_KATA_MAX_WORD_COST: i32 = 5800;

/// Preceding committed word context seeded at lattice pos=0 (defaults to BOS).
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
struct LatticeNode {
    start: u16,
    end: u16,
    entry_id: u32,
    lid: u16,
    rid: u16,
    word_cost: i32,
    surface: String,
    learned: bool,
    my_word: bool,
    is_fallback: bool,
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

struct SpanSlice {
    char_off: Vec<usize>,
    kana_ids: Vec<u8>,
    cps: Vec<u32>,
    m: usize,
}

struct ViterbiPath {
    nodes: Vec<LatticeNode>,
    total_cost: i32,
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
struct AStarItem {
    f_cost: i32,
    g_cost: i32,
    pos: u16,
    node_idx: u16,
    parent_item: i32,
}

impl Ord for AStarItem {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse ordering so BinaryHeap acts as a min-heap by f_cost (matching C++ std::greater).
        other.f_cost.cmp(&self.f_cost)
    }
}

impl PartialOrd for AStarItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn kana_modifier_variants(cp: u32) -> Vec<u32> {
    const GROUPS: [[u32; 4]; 29] = [
        ['あ' as u32, 'ぁ' as u32, 0, 0],
        ['い' as u32, 'ぃ' as u32, 0, 0],
        ['う' as u32, 'ぅ' as u32, 'ゔ' as u32, 0],
        ['え' as u32, 'ぇ' as u32, 0, 0],
        ['お' as u32, 'ぉ' as u32, 0, 0],
        ['か' as u32, 'が' as u32, 'ゕ' as u32, 0],
        ['き' as u32, 'ぎ' as u32, 0, 0],
        ['く' as u32, 'ぐ' as u32, 0, 0],
        ['け' as u32, 'げ' as u32, 'ゖ' as u32, 0],
        ['こ' as u32, 'ご' as u32, 0, 0],
        ['さ' as u32, 'ざ' as u32, 0, 0],
        ['し' as u32, 'じ' as u32, 0, 0],
        ['す' as u32, 'ず' as u32, 0, 0],
        ['せ' as u32, 'ぜ' as u32, 0, 0],
        ['そ' as u32, 'ぞ' as u32, 0, 0],
        ['た' as u32, 'だ' as u32, 0, 0],
        ['ち' as u32, 'ぢ' as u32, 0, 0],
        ['つ' as u32, 'づ' as u32, 'っ' as u32, 0],
        ['て' as u32, 'で' as u32, 0, 0],
        ['と' as u32, 'ど' as u32, 0, 0],
        ['は' as u32, 'ば' as u32, 'ぱ' as u32, 0],
        ['ひ' as u32, 'び' as u32, 'ぴ' as u32, 0],
        ['ふ' as u32, 'ぶ' as u32, 'ぷ' as u32, 0],
        ['へ' as u32, 'べ' as u32, 'ぺ' as u32, 0],
        ['ほ' as u32, 'ぼ' as u32, 'ぽ' as u32, 0],
        ['や' as u32, 'ゃ' as u32, 0, 0],
        ['ゆ' as u32, 'ゅ' as u32, 0, 0],
        ['よ' as u32, 'ょ' as u32, 0, 0],
        ['わ' as u32, 'ゎ' as u32, 0, 0],
    ];
    let mut out = Vec::new();
    for g in &GROUPS {
        if g.contains(&cp) {
            for &x in g {
                if x != 0 && x != cp {
                    out.push(x);
                }
            }
            break;
        }
    }
    out
}

#[inline]
fn is_ascii_digit(cp: u32) -> bool {
    (b'0' as u32..=b'9' as u32).contains(&cp)
}

#[inline]
fn is_ascii_alpha(cp: u32) -> bool {
    (b'a' as u32..=b'z' as u32).contains(&cp) || (b'A' as u32..=b'Z' as u32).contains(&cp)
}

fn ends_with_kanji(s: &str) -> bool {
    if s.len() < 3 {
        return false;
    }
    let Some(ch) = s.chars().next_back() else {
        return false;
    };
    let cp = ch as u32;
    (0x4E00..=0x9FFF).contains(&cp) || (0x3400..=0x4DBF).contains(&cp)
}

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

    fn valid_dict(&self) -> Option<&JaDict> {
        self.dict.as_deref().filter(|d| d.valid())
    }

    fn exact_kata_cost_cap(&self) -> i32 {
        let noun_conn = self
            .valid_dict()
            .map_or(0, |d| d.conn_cost(0, self.noun_pos) + d.conn_cost(self.noun_pos, 0));
        noun_conn + EXACT_KATA_MAX_WORD_COST
    }

    fn walk_trie(&self, sl: &SpanSlice) -> Option<u32> {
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

    fn slice_reading(reading: &str) -> SpanSlice {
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

    fn build_lattice(
        &self,
        reading: &str,
        sl: &SpanSlice,
        store: Option<&JaStore>,
        use_history: bool,
        allow_typo: bool,
    ) -> Vec<Vec<LatticeNode>> {
        let m = sl.m;
        let mut by_start: Vec<Vec<LatticeNode>> = (0..m).map(|_| Vec::new()).collect();
        if m == 0 {
            return by_start;
        }

        let add_node = |by_start: &mut [Vec<LatticeNode>], start: usize, end: usize, n: LatticeNode| {
            let vec = &mut by_start[start];
            for ex in vec.iter_mut() {
                if ex.end as usize == end
                    && ex.lid == n.lid
                    && ex.rid == n.rid
                    && ex.surface == n.surface
                {
                    if n.word_cost < ex.word_cost {
                        ex.word_cost = n.word_cost;
                        ex.entry_id = n.entry_id;
                        ex.learned = ex.learned || n.learned;
                        ex.my_word = ex.my_word || n.my_word;
                    }
                    return;
                }
            }
            vec.push(n);
        };

        // 1. Dictionary TRIE exact edges
        if let Some(dict) = self.valid_dict() {
            for i in 0..m {
                let mut target = 0u32;
                for j in i..m {
                    let kid = sl.kana_ids[j];
                    if kid == 0 || (target & TRIE_LEAF_BIT) != 0 {
                        break;
                    }
                    let Some(next_target) = dict.trie_step(target, kid) else {
                        break;
                    };
                    target = next_target;
                    let posts = dict.postings_for(target);
                    if posts.is_empty() {
                        continue;
                    }
                    let span_read = &reading[sl.char_off[i]..sl.char_off[j + 1]];
                    let mut added = 0usize;
                    for eid in posts.iter() {
                        if added >= MAX_POSTINGS_PER_SPAN {
                            break;
                        }
                        let e = dict.entry(eid);
                        let surf = dict.entry_surface(eid, span_read);
                        if surf.is_empty() {
                            continue;
                        }
                        if store.is_some_and(|st| st.is_suppressed(span_read, &surf)) {
                            continue;
                        }
                        add_node(
                            &mut by_start,
                            i,
                            j + 1,
                            LatticeNode {
                                start: i as u16,
                                end: (j + 1) as u16,
                                entry_id: eid,
                                lid: e.lid,
                                rid: e.rid,
                                word_cost: e.cost as i32,
                                surface: surf,
                                learned: false,
                                my_word: false,
                                is_fallback: false,
                            },
                        );
                        added += 1;
                    }
                }
            }

            // 2. Reading corrections (RCOR, e.g. ふいんき -> 雰囲気)
            for i in 0..m {
                let max_len = (m - i).min(12);
                for len in 2..=max_len {
                    let span_read = &reading[sl.char_off[i]..sl.char_off[i + len]];
                    for rc in dict.lookup_reading_corrections(span_read) {
                        if store.is_some_and(|st| st.is_suppressed(span_read, rc.word)) {
                            continue;
                        }
                        add_node(
                            &mut by_start,
                            i,
                            i + len,
                            LatticeNode {
                                start: i as u16,
                                end: (i + len) as u16,
                                entry_id: u32::MAX,
                                lid: self.noun_pos,
                                rid: self.noun_pos,
                                word_cost: 4600,
                                surface: rc.word.to_owned(),
                                learned: false,
                                my_word: false,
                                is_fallback: false,
                            },
                        );
                    }
                }
            }
        }

        // 3. User learning store & My words / imported user dictionaries
        if let Some(store) = store {
            for i in 0..m {
                let max_len = (m - i).min(24);
                for len in 1..=max_len {
                    let span_read = &reading[sl.char_off[i]..sl.char_off[i + len]];
                    for um in store.lookup_exact(span_read) {
                        if !use_history && um.learned && !um.my_word {
                            continue;
                        }
                        let up = self
                            .valid_dict()
                            .map_or_else(UserPosInfo::default, |d| d.lookup_user_pos(um.pos_type));
                        let mut cost = up.cost as i32;
                        if um.my_word {
                            cost = cost.min(1600);
                        } else if um.learned {
                            cost = 800.max(cost - 1400 - um.commits.min(8) * 150);
                        }
                        add_node(
                            &mut by_start,
                            i,
                            i + len,
                            LatticeNode {
                                start: i as u16,
                                end: (i + len) as u16,
                                entry_id: u32::MAX,
                                lid: up.lid,
                                rid: up.rid,
                                word_cost: cost,
                                surface: um.surface,
                                learned: um.learned,
                                my_word: um.my_word,
                                is_fallback: false,
                            },
                        );
                    }
                }
            }
        }

        // 3b. Nasal-n + vowel disambiguation
        if let Some(dict) = self.valid_dict() {
            let nasal_vowel_to_n_row = |cp: u32| -> u32 {
                match cp {
                    x if x == 'あ' as u32 => 'な' as u32,
                    x if x == 'い' as u32 => 'に' as u32,
                    x if x == 'う' as u32 => 'ぬ' as u32,
                    x if x == 'え' as u32 => 'ね' as u32,
                    x if x == 'お' as u32 => 'の' as u32,
                    _ => 0,
                }
            };
            for np in 0..m.saturating_sub(1) {
                if sl.cps[np] != 'ん' as u32 {
                    continue;
                }
                let n_row = nasal_vowel_to_n_row(sl.cps[np + 1]);
                if n_row == 0 {
                    continue;
                }
                let n_row_id = char_to_kana_id(n_row);
                let min_start = np.saturating_sub(6);
                for s in min_start..=np {
                    let mut cur = 0u32;
                    let mut alt_read = String::new();
                    let max_end = m.min(s + 10);
                    for e in s..max_end {
                        let cp = if e == np + 1 { n_row } else { sl.cps[e] };
                        let kid = if e == np + 1 { n_row_id } else { sl.kana_ids[e] };
                        if kid == 0 || (cur & TRIE_LEAF_BIT) != 0 {
                            break;
                        }
                        let Some(nxt) = dict.trie_step(cur, kid) else {
                            break;
                        };
                        cur = nxt;
                        append_utf8(cp, &mut alt_read);
                        if e >= np + 1 {
                            let has_exact_span = by_start[s]
                                .iter()
                                .any(|ex| ex.end as usize == e + 1 && !ex.is_fallback);
                            if has_exact_span {
                                continue;
                            }
                            let posts = dict.postings_for(cur);
                            let orig_span = &reading[sl.char_off[s]..sl.char_off[e + 1]];
                            let mut added = 0usize;
                            for eid in posts.iter() {
                                if added >= 4 {
                                    break;
                                }
                                let ent = dict.entry(eid);
                                let surf = dict.entry_surface(eid, &alt_read);
                                if surf.is_empty() {
                                    continue;
                                }
                                if store.is_some_and(|st| {
                                    st.is_suppressed(&alt_read, &surf)
                                        || st.is_suppressed(orig_span, &surf)
                                }) {
                                    continue;
                                }
                                add_node(
                                    &mut by_start,
                                    s,
                                    e + 1,
                                    LatticeNode {
                                        start: s as u16,
                                        end: (e + 1) as u16,
                                        entry_id: eid,
                                        lid: ent.lid,
                                        rid: ent.rid,
                                        word_cost: ent.cost as i32 + 1600,
                                        surface: surf,
                                        learned: false,
                                        my_word: false,
                                        is_fallback: false,
                                    },
                                );
                                added += 1;
                            }
                        }
                    }
                }
            }
        }

        // 4. Pass 2 Typo / Kana-modifier recovery
        if allow_typo && m <= 24 {
            if let Some(dict) = self.valid_dict() {
                let inject_alt = |by_start: &mut [Vec<LatticeNode>],
                                  start: usize,
                                  end: usize,
                                  alt_ids: &[u8],
                                  penalty: i32| {
                    let mut target = 0u32;
                    for &kid in alt_ids {
                        if kid == 0 || (target & TRIE_LEAF_BIT) != 0 {
                            return;
                        }
                        let Some(nxt) = dict.trie_step(target, kid) else {
                            return;
                        };
                        target = nxt;
                    }
                    let posts = dict.postings_for(target);
                    if posts.is_empty() {
                        return;
                    }
                    let orig_read = &reading[sl.char_off[start]..sl.char_off[end]];
                    let mut added = 0usize;
                    for eid in posts.iter() {
                        if added >= 4 {
                            break;
                        }
                        let e = dict.entry(eid);
                        if (e.surf_off & (SURF_EQ_READING | SURF_EQ_KATAKANA)) != 0 {
                            continue;
                        }
                        let surf = dict.entry_surface(eid, orig_read);
                        if surf.is_empty() {
                            continue;
                        }
                        if store.is_some_and(|st| st.is_suppressed(orig_read, &surf)) {
                            continue;
                        }
                        add_node(
                            by_start,
                            start,
                            end,
                            LatticeNode {
                                start: start as u16,
                                end: end as u16,
                                entry_id: eid,
                                lid: e.lid,
                                rid: e.rid,
                                word_cost: e.cost as i32 + penalty,
                                surface: surf,
                                learned: false,
                                my_word: false,
                                is_fallback: false,
                            },
                        );
                        added += 1;
                    }
                };

                for i in 0..m {
                    let max_len = (m - i).min(9);
                    for len in 2..=max_len {
                        let strong_limit = if len >= 3 { 7800 } else { 5200 };
                        let has_strong = by_start[i].iter().any(|ex| {
                            ex.end as usize == i + len
                                && !ex.is_fallback
                                && ex.word_cost < strong_limit
                        });
                        if has_strong {
                            continue;
                        }
                        let mut alt = sl.kana_ids[i..i + len].to_vec();
                        // 4a. Dakuten / handakuten / small-kana single-char toggle
                        for k in 0..len {
                            let vars = kana_modifier_variants(sl.cps[i + k]);
                            let orig = alt[k];
                            for v in vars {
                                alt[k] = char_to_kana_id(v);
                                inject_alt(&mut by_start, i, i + len, &alt, 1400);
                            }
                            alt[k] = orig;
                        }
                        // 4b. Adjacent kana transposition
                        for k in 0..len.saturating_sub(1) {
                            if alt[k] == alt[k + 1] {
                                continue;
                            }
                            alt.swap(k, k + 1);
                            inject_alt(&mut by_start, i, i + len, &alt, 2000);
                            alt.swap(k, k + 1);
                        }
                        // 4c. Accidental extra/doubled kana collapse
                        if len >= 3 {
                            let mut collapsed = Vec::with_capacity(len - 1);
                            for k in 0..len {
                                let cp = sl.cps[i + k];
                                let is_dup_or_vowel = (k > 0 && alt[k] == alt[k - 1])
                                    || cp == 'っ' as u32
                                    || cp == 'あ' as u32
                                    || cp == 'い' as u32
                                    || cp == 'う' as u32
                                    || cp == 'え' as u32
                                    || cp == 'お' as u32;
                                if !is_dup_or_vowel {
                                    continue;
                                }
                                collapsed.clear();
                                for (idx, &v) in alt.iter().enumerate() {
                                    if idx != k {
                                        collapsed.push(v);
                                    }
                                }
                                inject_alt(&mut by_start, i, i + len, &collapsed, 2200);
                            }
                        }
                        // 4d. Omitted common mora insertion
                        if (2..=8).contains(&len) {
                            const OMIT_KANA: [u32; 5] = [
                                'ん' as u32,
                                'っ' as u32,
                                0x30FC,
                                'い' as u32,
                                'う' as u32,
                            ];
                            let mut expanded = Vec::with_capacity(len + 1);
                            for ins in OMIT_KANA {
                                let ins_id = char_to_kana_id(ins);
                                for k in 1..=len {
                                    expanded.clear();
                                    expanded.extend_from_slice(&alt[..k]);
                                    expanded.push(ins_id);
                                    expanded.extend_from_slice(&alt[k..]);
                                    inject_alt(&mut by_start, i, i + len, &expanded, 2300);
                                }
                            }
                        }
                    }
                }
            }
        }

        // 5. Contiguous ASCII digit / Latin runs & guaranteed fallback edges
        let mut i = 0usize;
        while i < m {
            if is_ascii_digit(sl.cps[i]) {
                let mut j = i + 1;
                while j < m
                    && (is_ascii_digit(sl.cps[j])
                        || sl.cps[j] == '.' as u32
                        || sl.cps[j] == ',' as u32)
                {
                    j += 1;
                }
                let run = &reading[sl.char_off[i]..sl.char_off[j]];
                let whole_input_digits = i == 0 && j == m;
                let mut fw = String::with_capacity(run.len() * 3);
                for b in run.bytes() {
                    if b.is_ascii_digit() {
                        append_utf8(0xFF10 + (b - b'0') as u32, &mut fw);
                    } else if b == b'.' {
                        append_utf8(0xFF0E, &mut fw);
                    } else if b == b',' {
                        append_utf8(0xFF0C, &mut fw);
                    } else {
                        fw.push(b as char);
                    }
                }
                add_node(
                    &mut by_start,
                    i,
                    j,
                    LatticeNode {
                        start: i as u16,
                        end: j as u16,
                        entry_id: u32::MAX,
                        lid: self.num_pos,
                        rid: self.num_pos,
                        word_cost: if whole_input_digits { 3150 } else { 3250 },
                        surface: fw,
                        learned: false,
                        my_word: false,
                        is_fallback: false,
                    },
                );
                add_node(
                    &mut by_start,
                    i,
                    j,
                    LatticeNode {
                        start: i as u16,
                        end: j as u16,
                        entry_id: u32::MAX,
                        lid: self.num_pos,
                        rid: self.num_pos,
                        word_cost: if whole_input_digits { 3200 } else { 3150 },
                        surface: run.to_owned(),
                        learned: false,
                        my_word: false,
                        is_fallback: false,
                    },
                );
                i = j;
            } else if is_ascii_alpha(sl.cps[i]) {
                let mut j = i + 1;
                while j < m
                    && (is_ascii_alpha(sl.cps[j])
                        || is_ascii_digit(sl.cps[j])
                        || sl.cps[j] == '\'' as u32
                        || sl.cps[j] == '-' as u32)
                {
                    j += 1;
                }
                let run = &reading[sl.char_off[i]..sl.char_off[j]];
                add_node(
                    &mut by_start,
                    i,
                    j,
                    LatticeNode {
                        start: i as u16,
                        end: j as u16,
                        entry_id: u32::MAX,
                        lid: self.alpha_pos,
                        rid: self.alpha_pos,
                        word_cost: 3400,
                        surface: run.to_owned(),
                        learned: false,
                        my_word: false,
                        is_fallback: false,
                    },
                );
                i = j;
            } else {
                i += 1;
            }
        }

        // Guaranteed single-char fallback so lattice is ALWAYS connected
        for i in 0..m {
            let ch_utf8 = &reading[sl.char_off[i]..sl.char_off[i + 1]];
            add_node(
                &mut by_start,
                i,
                i + 1,
                LatticeNode {
                    start: i as u16,
                    end: (i + 1) as u16,
                    entry_id: u32::MAX,
                    lid: self.noun_pos,
                    rid: self.noun_pos,
                    word_cost: 9800,
                    surface: ch_utf8.to_owned(),
                    learned: false,
                    my_word: false,
                    is_fallback: true,
                },
            );
        }

        // Sub-span Katakana OOV nodes for spans containing foreign loanword markers
        let is_foreign_kana_marker = |idx: usize| -> bool {
            let cp = sl.cps[idx];
            if cp == 0x30FC || cp == 'ゔ' as u32 {
                return true;
            }
            if matches!(cp, x if x == 'ぁ' as u32 || x == 'ぃ' as u32 || x == 'ぇ' as u32 || x == 'ぉ' as u32) {
                return true;
            }
            if (cp == 'ゅ' as u32 || cp == 'ゃ' as u32 || cp == 'ょ' as u32) && idx > 0 {
                let prev = sl.cps[idx - 1];
                if prev == 'ふ' as u32
                    || prev == 'て' as u32
                    || prev == 'で' as u32
                    || prev == 'ゔ' as u32
                    || prev == 'と' as u32
                    || prev == 'ど' as u32
                {
                    return true;
                }
            }
            false
        };
        let is_common_particle_char = |cp: u32| -> bool {
            cp == 'は' as u32
                || cp == 'が' as u32
                || cp == 'の' as u32
                || cp == 'を' as u32
                || cp == 'に' as u32
                || cp == 'で' as u32
                || cp == 'と' as u32
                || cp == 'も' as u32
                || cp == 'へ' as u32
                || cp == 'や' as u32
        };
        let mut has_foreign_prefix = vec![0u32; m + 1];
        for i in 0..m {
            has_foreign_prefix[i + 1] =
                has_foreign_prefix[i] + u32::from(is_foreign_kana_marker(i));
        }
        let is_trailing_particle_span = |start: usize, end: usize| -> bool {
            let len = end - start;
            if len < 3 {
                return false;
            }
            let last = sl.cps[end - 1];
            if last == 'を' as u32 {
                return true;
            }
            if len >= 5 && sl.cps[end - 2] == 'と' as u32 && last == 'は' as u32 {
                return true;
            }
            if len >= 4
                && last == 'は' as u32
                && (has_foreign_prefix[end - 1] > has_foreign_prefix[start]
                    || sl.cps[end - 2] == 0x30FC
                    || sl.cps[end - 2] == 'ん' as u32)
            {
                return true;
            }
            if is_common_particle_char(last)
                && (sl.cps[end - 2] == 0x30FC || sl.cps[end - 2] == 'ん' as u32)
                && !(end == m && last == 'と' as u32 && sl.cps[end - 2] == 0x30FC)
            {
                return true;
            }
            false
        };

        if has_foreign_prefix[m] > 0 {
            for i in 0..m {
                if !is_hiragana(sl.cps[i]) {
                    continue;
                }
                let cp = sl.cps[i];
                if cp == 0x30FC
                    || cp == 'ぁ' as u32
                    || cp == 'ぃ' as u32
                    || cp == 'ぅ' as u32
                    || cp == 'ぇ' as u32
                    || cp == 'ぉ' as u32
                    || cp == 'ゃ' as u32
                    || cp == 'ゅ' as u32
                    || cp == 'ょ' as u32
                    || cp == 'っ' as u32
                    || cp == 'を' as u32
                {
                    continue;
                }
                if i > 0
                    && is_common_particle_char(cp)
                    && i + 1 < m
                    && !is_foreign_kana_marker(i + 1)
                {
                    continue;
                }
                let max_end = m.min(i + 9);
                for j in (i + 2)..=max_end {
                    if !is_hiragana(sl.cps[j - 1]) && sl.cps[j - 1] != 0x30FC {
                        break;
                    }
                    if has_foreign_prefix[j] == has_foreign_prefix[i] {
                        continue;
                    }
                    if is_trailing_particle_span(i, j) {
                        continue;
                    }
                    let has_real_entry = by_start[i]
                        .iter()
                        .any(|ex| ex.end as usize == j && !ex.is_fallback);
                    if has_real_entry {
                        continue;
                    }
                    let len = j - i;
                    let span = &reading[sl.char_off[i]..sl.char_off[j]];
                    let whole_or_before_particle = (i == 0 && j == m)
                        || (i == 0 && j + 1 == m && is_common_particle_char(sl.cps[m - 1]))
                        || (i == 0
                            && j + 2 == m
                            && sl.cps[m - 2] == 'と' as u32
                            && sl.cps[m - 1] == 'は' as u32);
                    let word_cost = if whole_or_before_particle {
                        2100 + (len as i32) * 1300
                    } else {
                        3200 + (len as i32) * 1850
                    };
                    add_node(
                        &mut by_start,
                        i,
                        j,
                        LatticeNode {
                            start: i as u16,
                            end: j as u16,
                            entry_id: u32::MAX,
                            lid: self.noun_pos,
                            rid: self.noun_pos,
                            word_cost,
                            surface: hiragana_to_katakana(span),
                            learned: false,
                            my_word: false,
                            is_fallback: true,
                        },
                    );
                }
            }
        }

        // Whole-span katakana & hiragana fallback for OOV loanwords / expressions
        if (2..=20).contains(&m) {
            let all_kana = sl.cps.iter().all(|&cp| is_hiragana(cp) || cp == 0x30FC);
            if all_kana {
                if !is_trailing_particle_span(0, m) {
                    add_node(
                        &mut by_start,
                        0,
                        m,
                        LatticeNode {
                            start: 0,
                            end: m as u16,
                            entry_id: u32::MAX,
                            lid: self.noun_pos,
                            rid: self.noun_pos,
                            word_cost: 2700 + (m as i32) * 1850,
                            surface: hiragana_to_katakana(reading),
                            learned: false,
                            my_word: false,
                            is_fallback: true,
                        },
                    );
                }
                add_node(
                    &mut by_start,
                    0,
                    m,
                    LatticeNode {
                        start: 0,
                        end: m as u16,
                        entry_id: u32::MAX,
                        lid: self.noun_pos,
                        rid: self.noun_pos,
                        word_cost: 3600 + (m as i32) * 2600,
                        surface: reading.to_owned(),
                        learned: false,
                        my_word: false,
                        is_fallback: true,
                    },
                );
            }
        }

        by_start
    }

    fn build_next_bonus_map(
        store: Option<&JaStore>,
        use_history: bool,
        prev_surface: &str,
    ) -> HashMap<String, i32> {
        let mut out = HashMap::new();
        let Some(store) = store else {
            return out;
        };
        if !use_history || prev_surface.is_empty() {
            return out;
        }
        let nexts = store.lookup_next(prev_surface, 32);
        out.reserve(nexts.len());
        for n in nexts {
            if n.surface.is_empty() {
                continue;
            }
            let bonus = 900 + n.commits.clamp(1, 8) * 150;
            let cur = out.entry(n.surface).or_insert(0);
            if bonus > *cur {
                *cur = bonus;
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn start_edge_cost(
        &self,
        left_rid: u16,
        prev_entry_id: u32,
        next_bonus: Option<&HashMap<String, i32>>,
        lid: u16,
        entry_id: u32,
        surface: &str,
        include_prefix_penalty: bool,
        cap_boundary: bool,
    ) -> i32 {
        let mut cost = 0i32;
        if let Some(dict) = self.dict.as_deref() {
            if left_rid != 0 {
                let ctx_conn = dict.conn_cost(left_rid, lid);
                if cap_boundary {
                    let bos_conn = dict.conn_cost(0, lid)
                        + if include_prefix_penalty {
                            dict.prefix_penalty(lid)
                        } else {
                            0
                        };
                    const CROSS_BOUNDARY_MAX_PENALTY: i32 = 800;
                    cost = if ctx_conn < CONN_INVALID_COST {
                        ctx_conn.min(bos_conn + CROSS_BOUNDARY_MAX_PENALTY)
                    } else {
                        bos_conn + CROSS_BOUNDARY_MAX_PENALTY
                    };
                } else {
                    cost = ctx_conn;
                }
            } else {
                cost = dict.conn_cost(0, lid)
                    + if include_prefix_penalty {
                        dict.prefix_penalty(lid)
                    } else {
                        0
                    };
            }
            if prev_entry_id != u32::MAX && entry_id != u32::MAX {
                cost += dict.bigram_delta(prev_entry_id, entry_id);
            }
        }
        if let Some(nb) = next_bonus {
            if !nb.is_empty() && !surface.is_empty() {
                if let Some(&b) = nb.get(surface) {
                    cost -= b;
                }
            }
        }
        cost
    }

    #[allow(clippy::too_many_arguments)]
    fn run_viterbi(
        &self,
        by_start: &[Vec<LatticeNode>],
        m: usize,
        left_rid: u16,
        right_lid: u16,
        prev_entry_id: u32,
        next_bonus: Option<&HashMap<String, i32>>,
        cap_boundary: bool,
    ) -> ViterbiPath {
        let mut res = ViterbiPath::default();
        if m == 0 {
            res.total_cost = 0;
            return res;
        }
        #[derive(Clone, Copy)]
        struct State {
            start_pos: u16,
            node_idx: u16,
            best_cost: i32,
            prev_end_pos: i32,
            prev_state_idx: i32,
        }

        let mut states_by_end: Vec<Vec<State>> = (0..=m).map(|_| Vec::new()).collect();
        let dict = self.dict.as_deref();

        for pos in 0..m {
            if pos > 0 {
                let inc = &mut states_by_end[pos];
                if inc.is_empty() {
                    continue;
                }
                if inc.len() > BEAM_PER_POS {
                    inc.select_nth_unstable_by(BEAM_PER_POS, |a, b| a.best_cost.cmp(&b.best_cost));
                    inc.truncate(BEAM_PER_POS);
                }
            }

            let outs = &by_start[pos];
            for (ni, node) in outs.iter().enumerate() {
                let mut best = INF_COST;
                let mut best_prev_idx = -1i32;

                if pos == 0 {
                    best = node.word_cost
                        + self.start_edge_cost(
                            left_rid,
                            prev_entry_id,
                            next_bonus,
                            node.lid,
                            node.entry_id,
                            &node.surface,
                            true,
                            cap_boundary,
                        );
                } else {
                    let is_standalone_prolong = node.surface == "ー";
                    let inc = &states_by_end[pos];
                    for (pi, ps) in inc.iter().enumerate() {
                        let pnode = &by_start[ps.start_pos as usize][ps.node_idx as usize];
                        let mut trans = dict.map_or(0, |d| d.conn_cost(pnode.rid, node.lid));
                        if let Some(d) = dict {
                            if pnode.entry_id != u32::MAX && node.entry_id != u32::MAX {
                                trans += d.bigram_delta(pnode.entry_id, node.entry_id);
                            }
                        }
                        if is_standalone_prolong && ends_with_kanji(&pnode.surface) {
                            trans += 4000;
                        }
                        let cand = ps.best_cost + trans + node.word_cost;
                        if cand < best {
                            best = cand;
                            best_prev_idx = pi as i32;
                        }
                    }
                }

                if best < INF_COST {
                    states_by_end[node.end as usize].push(State {
                        start_pos: pos as u16,
                        node_idx: ni as u16,
                        best_cost: best,
                        prev_end_pos: if pos == 0 { -1 } else { pos as i32 },
                        prev_state_idx: best_prev_idx,
                    });
                }
            }
        }

        let mut best_final = INF_COST;
        let mut best_idx = -1i32;
        for (i, s) in states_by_end[m].iter().enumerate() {
            let node = &by_start[s.start_pos as usize][s.node_idx as usize];
            let conn = dict.map_or(0, |d| d.conn_cost(node.rid, right_lid));
            let suff = if right_lid == 0 {
                dict.map_or(0, |d| d.suffix_penalty(node.rid))
            } else {
                0
            };
            let total = s.best_cost + conn + suff;
            if total < best_final {
                best_final = total;
                best_idx = i as i32;
            }
        }

        if best_idx < 0 {
            return res;
        }
        res.total_cost = best_final;
        let mut cur_end = m as i32;
        let mut cur_idx = best_idx;
        while cur_end > 0 && cur_idx >= 0 {
            let s = states_by_end[cur_end as usize][cur_idx as usize];
            res.nodes
                .push(by_start[s.start_pos as usize][s.node_idx as usize].clone());
            cur_end = s.prev_end_pos;
            cur_idx = s.prev_state_idx;
        }
        res.nodes.reverse();
        res
    }

    fn compute_backward(&self, by_start: &[Vec<LatticeNode>], m: usize, right_lid: u16) -> Vec<Vec<i32>> {
        let dict = self.dict.as_deref();
        let mut h_cost: Vec<Vec<i32>> = (0..m)
            .map(|pos| vec![INF_COST; by_start[pos].len()])
            .collect();
        for pos in (0..m).rev() {
            for ni in 0..by_start[pos].len() {
                let node = &by_start[pos][ni];
                if node.end as usize == m {
                    let conn = dict.map_or(0, |d| d.conn_cost(node.rid, right_lid));
                    let suff = if right_lid == 0 {
                        dict.map_or(0, |d| d.suffix_penalty(node.rid))
                    } else {
                        0
                    };
                    h_cost[pos][ni] = conn + suff;
                } else {
                    let mut best = INF_COST;
                    let nxt_pos = node.end as usize;
                    let nexts = &by_start[nxt_pos];
                    let bigrs = match dict {
                        Some(d) if node.entry_id != u32::MAX => d.bigrams_for_entry(node.entry_id),
                        _ => BigramSlice::EMPTY,
                    };
                    let prev_kanji = ends_with_kanji(&node.surface);
                    for (nj, n2) in nexts.iter().enumerate() {
                        let nh = h_cost[nxt_pos][nj];
                        if nh >= INF_COST {
                            continue;
                        }
                        let mut trans = dict.map_or(0, |d| d.conn_cost(node.rid, n2.lid));
                        if !bigrs.is_empty() {
                            trans += bigrs.lookup_delta(n2.entry_id);
                        }
                        if prev_kanji && n2.surface == "ー" {
                            trans += 4000;
                        }
                        let cand = trans + n2.word_cost + nh;
                        if cand < best {
                            best = cand;
                        }
                    }
                    h_cost[pos][ni] = best;
                }
            }
        }
        h_cost
    }

    #[allow(clippy::too_many_arguments)]
    fn run_a_star_n_best(
        &self,
        by_start: &[Vec<LatticeNode>],
        m: usize,
        left_rid: u16,
        right_lid: u16,
        k_best: i32,
        reading: &str,
        prev_entry_id: u32,
        next_bonus: Option<&HashMap<String, i32>>,
        cap_boundary: bool,
    ) -> Vec<JaCandidate> {
        let mut results = Vec::new();
        if m == 0 || k_best <= 0 {
            return results;
        }
        let dict = self.dict.as_deref();
        let h_cost = self.compute_backward(by_start, m, right_lid);

        let mut pq: BinaryHeap<AStarItem> = BinaryHeap::new();
        let mut pool: Vec<AStarItem> = Vec::with_capacity(512);

        for (ni, node) in by_start[0].iter().enumerate() {
            if h_cost[0][ni] >= INF_COST {
                continue;
            }
            let g = self.start_edge_cost(
                left_rid,
                prev_entry_id,
                next_bonus,
                node.lid,
                node.entry_id,
                &node.surface,
                true,
                cap_boundary,
            ) + node.word_cost;
            pq.push(AStarItem {
                f_cost: g + h_cost[0][ni],
                g_cost: g,
                pos: 0,
                node_idx: ni as u16,
                parent_item: -1,
            });
        }

        let mut seen: HashSet<String> = HashSet::new();
        let max_pops = (k_best * 24).max(160);
        let mut pops = 0;
        while let Some(cur) = pq.pop() {
            if results.len() as i32 >= k_best || pops >= max_pops {
                break;
            }
            pops += 1;

            let cur_pool_idx = pool.len() as i32;
            pool.push(cur);

            let node = &by_start[cur.pos as usize][cur.node_idx as usize];
            if node.end as usize == m {
                let mut chain: Vec<&LatticeNode> = Vec::new();
                let mut p = cur_pool_idx;
                while p >= 0 {
                    let it = pool[p as usize];
                    chain.push(&by_start[it.pos as usize][it.node_idx as usize]);
                    p = it.parent_item;
                }
                chain.reverse();
                let mut text = String::new();
                let mut any_learned = false;
                let mut any_my_word = false;
                for n in &chain {
                    text.push_str(&n.surface);
                    any_learned |= n.learned;
                    any_my_word |= n.my_word;
                }
                if seen.insert(text.clone()) {
                    results.push(JaCandidate {
                        text,
                        reading: reading.to_owned(),
                        description: String::new(),
                        cost: cur.f_cost,
                        entry_id: chain.last().unwrap().entry_id,
                        lid: chain.first().unwrap().lid,
                        rid: chain.last().unwrap().rid,
                        cursor_offset: 0,
                        learned: any_learned && chain.len() == 1,
                        my_word: any_my_word && chain.len() == 1,
                        from_history: false,
                    });
                }
                continue;
            }

            let nxt_pos = node.end as usize;
            let nexts = &by_start[nxt_pos];
            let bigrs = match dict {
                Some(d) if node.entry_id != u32::MAX => d.bigrams_for_entry(node.entry_id),
                _ => BigramSlice::EMPTY,
            };
            let prev_kanji = ends_with_kanji(&node.surface);
            for (nj, n2) in nexts.iter().enumerate() {
                if h_cost[nxt_pos][nj] >= INF_COST {
                    continue;
                }
                let mut trans = dict.map_or(0, |d| d.conn_cost(node.rid, n2.lid));
                if !bigrs.is_empty() {
                    trans += bigrs.lookup_delta(n2.entry_id);
                }
                if prev_kanji && n2.surface == "ー" {
                    trans += 4000;
                }
                let ng = cur.g_cost + trans + n2.word_cost;
                let nf = ng + h_cost[nxt_pos][nj];
                if nf < INF_COST {
                    pq.push(AStarItem {
                        f_cost: nf,
                        g_cost: ng,
                        pos: nxt_pos as u16,
                        node_idx: nj as u16,
                        parent_item: cur_pool_idx,
                    });
                }
            }
        }

        if results.is_empty() {
            let best = self.run_viterbi(
                by_start,
                m,
                left_rid,
                right_lid,
                prev_entry_id,
                next_bonus,
                cap_boundary,
            );
            if !best.nodes.is_empty() {
                let mut text = String::new();
                for n in &best.nodes {
                    text.push_str(&n.surface);
                }
                results.push(JaCandidate {
                    text,
                    reading: reading.to_owned(),
                    description: String::new(),
                    cost: best.total_cost,
                    entry_id: if best.nodes.len() == 1 {
                        best.nodes[0].entry_id
                    } else {
                        u32::MAX
                    },
                    lid: best.nodes.first().unwrap().lid,
                    rid: best.nodes.last().unwrap().rid,
                    cursor_offset: 0,
                    learned: best.nodes.len() == 1 && best.nodes[0].learned,
                    my_word: best.nodes.len() == 1 && best.nodes[0].my_word,
                    from_history: false,
                });
            }
        }
        results
    }

    fn group_bunsetsu(
        &self,
        path: &[LatticeNode],
        sl: &SpanSlice,
        full_reading: &str,
        base_char_offset: usize,
    ) -> Vec<BunsetsuSegment> {
        let mut segs = Vec::new();
        if path.is_empty() {
            return segs;
        }
        let dict = self.dict.as_deref();

        let mut cur = BunsetsuSegment {
            start_char: base_char_offset + path[0].start as usize,
            end_char: base_char_offset + path[0].end as usize,
            surface: path[0].surface.clone(),
            entry_id: path[0].entry_id,
            lid: path[0].lid,
            rid: path[0].rid,
            cost: path[0].word_cost,
            ..Default::default()
        };
        let mut cur_local_start = path[0].start as usize;
        let mut cur_local_end = path[0].end as usize;

        for i in 1..path.len() {
            let prev = &path[i - 1];
            let next = &path[i];
            let bnd = dict.map_or(true, |d| d.is_bunsetsu_boundary(prev.rid, next.lid));
            if bnd {
                cur.reading = full_reading
                    [sl.char_off[cur_local_start]..sl.char_off[cur_local_end]]
                    .to_owned();
                segs.push(cur);
                cur = BunsetsuSegment {
                    start_char: base_char_offset + next.start as usize,
                    end_char: base_char_offset + next.end as usize,
                    surface: next.surface.clone(),
                    entry_id: next.entry_id,
                    lid: next.lid,
                    rid: next.rid,
                    cost: next.word_cost,
                    ..Default::default()
                };
                cur_local_start = next.start as usize;
                cur_local_end = next.end as usize;
            } else {
                cur.end_char = base_char_offset + next.end as usize;
                cur.surface.push_str(&next.surface);
                cur.entry_id = next.entry_id;
                cur.rid = next.rid;
                cur.cost += next.word_cost;
                cur_local_end = next.end as usize;
            }
        }
        cur.reading =
            full_reading[sl.char_off[cur_local_start]..sl.char_off[cur_local_end]].to_owned();
        segs.push(cur);
        segs
    }

    pub fn convert(
        &self,
        reading: &str,
        store: Option<&JaStore>,
        use_history: bool,
        prev: PrevContext<'_>,
    ) -> ConversionResult {
        let mut out = ConversionResult::default();
        let sl = Self::slice_reading(reading);
        if sl.m == 0 {
            return out;
        }
        let next_bonus = Self::build_next_bonus_map(store, use_history, prev.surface);
        let by_start = self.build_lattice(reading, &sl, store, use_history, self.touch);
        let mut best =
            self.run_viterbi(&by_start, sl.m, prev.rid, 0, prev.entry_id, Some(&next_bonus), true);

        let has_fallback = best.nodes.iter().any(|n| n.is_fallback);
        let fragmented = sl.m >= 3
            && best.nodes.len() * 2 >= sl.m
            && best.total_cost > (sl.m as i32) * 1400 + 1200;
        if !self.touch
            && (2..=18).contains(&sl.m)
            && (has_fallback || fragmented || best.total_cost > (sl.m as i32) * 1750 + 1500)
        {
            let typo_lat = self.build_lattice(reading, &sl, store, use_history, true);
            let alt = self.run_viterbi(
                &typo_lat,
                sl.m,
                prev.rid,
                0,
                prev.entry_id,
                Some(&next_bonus),
                true,
            );
            let margin = if has_fallback { 0 } else { 2200 };
            if alt.total_cost + margin < best.total_cost {
                best = alt;
            }
        }

        out.total_cost = best.total_cost;
        out.has_fallback = best.nodes.iter().any(|n| n.is_fallback);
        out.learned = best.nodes.len() == 1 && best.nodes[0].learned;
        out.my_word = best.nodes.len() == 1 && best.nodes[0].my_word;
        out.segments = self.group_bunsetsu(&best.nodes, &sl, reading, 0);
        out
    }

    pub fn convert_n_best(
        &self,
        reading: &str,
        store: Option<&JaStore>,
        use_history: bool,
        k_best: i32,
        katakana_mode: bool,
        prev: PrevContext<'_>,
    ) -> Vec<ConversionResult> {
        let mut results = Vec::new();
        if k_best <= 0 {
            return results;
        }
        let sl = Self::slice_reading(reading);
        if sl.m == 0 {
            return results;
        }
        let m = sl.m;
        let dict = self.dict.as_deref();
        let next_bonus = Self::build_next_bonus_map(store, use_history, prev.surface);

        let extract_best_stats =
            |lat: &[Vec<LatticeNode>], hc: &[Vec<i32>], want_chain: bool| -> (i32, usize, bool, Vec<LatticeNode>) {
                let mut best_cost = INF_COST;
                let mut node_count = 0usize;
                let mut any_fallback = false;
                let mut chain = Vec::new();
                let mut cur_pos = 0usize;
                let mut cur_ni = -1i32;

                for (ni, node) in lat[0].iter().enumerate() {
                    if hc[0][ni] >= INF_COST {
                        continue;
                    }
                    let start_cost = self.start_edge_cost(
                        prev.rid,
                        prev.entry_id,
                        Some(&next_bonus),
                        node.lid,
                        node.entry_id,
                        &node.surface,
                        true,
                        true,
                    );
                    let total = start_cost + node.word_cost + hc[0][ni];
                    if total < best_cost {
                        best_cost = total;
                        cur_ni = ni as i32;
                    }
                }
                while cur_ni >= 0 {
                    let node = &lat[cur_pos][cur_ni as usize];
                    if want_chain {
                        chain.push(node.clone());
                    }
                    node_count += 1;
                    any_fallback |= node.is_fallback;
                    if node.end as usize == m {
                        break;
                    }
                    let nxt_pos = node.end as usize;
                    let nexts = &lat[nxt_pos];
                    let bigrs = match dict {
                        Some(d) if node.entry_id != u32::MAX => d.bigrams_for_entry(node.entry_id),
                        _ => BigramSlice::EMPTY,
                    };
                    let prev_kanji = ends_with_kanji(&node.surface);
                    let mut best_nxt = INF_COST;
                    let mut nxt_ni = -1i32;
                    for (nj, n2) in nexts.iter().enumerate() {
                        let nh = hc[nxt_pos][nj];
                        if nh >= INF_COST {
                            continue;
                        }
                        let mut trans = dict.map_or(0, |d| d.conn_cost(node.rid, n2.lid));
                        if !bigrs.is_empty() {
                            trans += bigrs.lookup_delta(n2.entry_id);
                        }
                        if prev_kanji && n2.surface == "ー" {
                            trans += 4000;
                        }
                        let cand = trans + n2.word_cost + nh;
                        if cand < best_nxt {
                            best_nxt = cand;
                            nxt_ni = nj as i32;
                        }
                    }
                    cur_pos = nxt_pos;
                    cur_ni = nxt_ni;
                }
                (best_cost, node_count, any_fallback, chain)
            };

        let mut by_start = self.build_lattice(reading, &sl, store, use_history, self.touch);
        let mut h_cost = self.compute_backward(&by_start, m, 0);

        if !self.touch && (2..=18).contains(&m) {
            let (best_cost, best_nodes, has_fallback, _) =
                extract_best_stats(&by_start, &h_cost, false);
            let fragmented =
                m >= 3 && best_nodes * 2 >= m && best_cost > (m as i32) * 1400 + 1200;
            if has_fallback || fragmented || best_cost > (m as i32) * 1750 + 1500 {
                let typo_lat = self.build_lattice(reading, &sl, store, use_history, true);
                let typo_h = self.compute_backward(&typo_lat, m, 0);
                let (alt_cost, _, _, _) = extract_best_stats(&typo_lat, &typo_h, false);
                let margin = if has_fallback { 0 } else { 2200 };
                if alt_cost + margin < best_cost {
                    by_start = typo_lat;
                    h_cost = typo_h;
                }
            }
        }

        let mut pq: BinaryHeap<AStarItem> = BinaryHeap::new();
        let mut pool: Vec<AStarItem> = Vec::with_capacity(512);
        for (ni, node) in by_start[0].iter().enumerate() {
            if h_cost[0][ni] >= INF_COST {
                continue;
            }
            let g = self.start_edge_cost(
                prev.rid,
                prev.entry_id,
                Some(&next_bonus),
                node.lid,
                node.entry_id,
                &node.surface,
                true,
                true,
            ) + node.word_cost;
            pq.push(AStarItem {
                f_cost: g + h_cost[0][ni],
                g_cost: g,
                pos: 0,
                node_idx: ni as u16,
                parent_item: -1,
            });
        }

        let mut seen: HashSet<String> = HashSet::new();
        let max_pops = ((m as i32) * 2 + k_best * 32).clamp(200, 1200);
        let mut pops = 0;
        while let Some(cur) = pq.pop() {
            if results.len() as i32 >= k_best || pops >= max_pops {
                break;
            }
            pops += 1;

            let cur_pool_idx = pool.len() as i32;
            pool.push(cur);

            let node = &by_start[cur.pos as usize][cur.node_idx as usize];
            if node.end as usize == m {
                let mut chain: Vec<LatticeNode> = Vec::new();
                let mut p = cur_pool_idx;
                while p >= 0 {
                    let it = pool[p as usize];
                    chain.push(by_start[it.pos as usize][it.node_idx as usize].clone());
                    p = it.parent_item;
                }
                chain.reverse();
                let mut text = String::new();
                let mut any_fallback = false;
                for n in &chain {
                    text.push_str(&n.surface);
                    any_fallback |= n.is_fallback;
                }
                if seen.insert(text) {
                    results.push(ConversionResult {
                        total_cost: cur.f_cost,
                        has_fallback: any_fallback,
                        learned: chain.len() == 1 && chain[0].learned,
                        my_word: chain.len() == 1 && chain[0].my_word,
                        segments: self.group_bunsetsu(&chain, &sl, reading, 0),
                    });
                }
                continue;
            }

            let nxt_pos = node.end as usize;
            let nexts = &by_start[nxt_pos];
            let bigrs = match dict {
                Some(d) if node.entry_id != u32::MAX => d.bigrams_for_entry(node.entry_id),
                _ => BigramSlice::EMPTY,
            };
            let prev_kanji = ends_with_kanji(&node.surface);
            for (nj, n2) in nexts.iter().enumerate() {
                if h_cost[nxt_pos][nj] >= INF_COST {
                    continue;
                }
                let mut trans = dict.map_or(0, |d| d.conn_cost(node.rid, n2.lid));
                if !bigrs.is_empty() {
                    trans += bigrs.lookup_delta(n2.entry_id);
                }
                if prev_kanji && n2.surface == "ー" {
                    trans += 4000;
                }
                let ng = cur.g_cost + trans + n2.word_cost;
                let nf = ng + h_cost[nxt_pos][nj];
                if nf < INF_COST {
                    pq.push(AStarItem {
                        f_cost: nf,
                        g_cost: ng,
                        pos: nxt_pos as u16,
                        node_idx: nj as u16,
                        parent_item: cur_pool_idx,
                    });
                }
            }
        }

        if results.is_empty() {
            let (best_cost, _, any_fallback, best_chain) =
                extract_best_stats(&by_start, &h_cost, true);
            if !best_chain.is_empty() {
                results.push(ConversionResult {
                    total_cost: best_cost,
                    has_fallback: any_fallback,
                    learned: best_chain.len() == 1 && best_chain[0].learned,
                    my_word: best_chain.len() == 1 && best_chain[0].my_word,
                    segments: self.group_bunsetsu(&best_chain, &sl, reading, 0),
                });
            }
        }

        if katakana_mode && has_kana_text(reading) {
            let exact_kata = hiragana_to_katakana(reading);
            let cost_cap = self.exact_kata_cost_cap();

            let joined_surface = |cr: &ConversionResult| -> String {
                let mut s = String::new();
                for seg in &cr.segments {
                    s.push_str(&seg.surface);
                }
                s
            };

            let mut kata_results = Vec::new();
            let mut other_results = Vec::new();
            let mut seen_kata = HashSet::new();
            let mut has_exact_kata = false;

            for mut cr in results.drain(..) {
                let full = joined_surface(&cr);
                if full == exact_kata || is_katakana_text(&full) {
                    if full == exact_kata {
                        has_exact_kata = true;
                        if cr.total_cost > cost_cap {
                            cr.total_cost = cost_cap;
                        }
                        cr.has_fallback = false;
                    }
                    if seen_kata.insert(full) {
                        kata_results.push(cr);
                    }
                } else {
                    other_results.push(cr);
                }
            }

            if let Some(store) = store {
                for um in store.lookup_exact(reading) {
                    if !use_history && um.learned && !um.my_word {
                        continue;
                    }
                    if !um.my_word && !um.learned {
                        continue;
                    }
                    if um.surface != exact_kata && !is_katakana_text(&um.surface) {
                        continue;
                    }
                    if !seen_kata.insert(um.surface.clone()) {
                        continue;
                    }
                    let up = self
                        .valid_dict()
                        .map_or_else(UserPosInfo::default, |d| d.lookup_user_pos(um.pos_type));
                    let seg_cost = if um.my_word {
                        (up.cost as i32).min(1600)
                    } else {
                        800.max(up.cost as i32 - 1400)
                    };
                    let conn = self
                        .valid_dict()
                        .map_or(0, |d| d.conn_cost(0, up.lid) + d.conn_cost(up.rid, 0));
                    if um.surface == exact_kata {
                        has_exact_kata = true;
                    }
                    kata_results.push(ConversionResult {
                        total_cost: seg_cost + conn,
                        learned: um.learned,
                        my_word: um.my_word,
                        has_fallback: false,
                        segments: vec![BunsetsuSegment {
                            start_char: 0,
                            end_char: sl.m,
                            reading: reading.to_owned(),
                            surface: um.surface,
                            lid: up.lid,
                            rid: up.rid,
                            cost: seg_cost,
                            ..Default::default()
                        }],
                    });
                }
            }

            if !has_exact_kata {
                let mut exact_eid = u32::MAX;
                let mut exact_lid = self.noun_pos;
                let mut exact_rid = self.noun_pos;
                let mut exact_word_cost = EXACT_KATA_MAX_WORD_COST;
                let mut exact_total_cost = cost_cap;
                if let (Some(d), Some(cur)) = (self.valid_dict(), self.walk_trie(&sl)) {
                    for eid in d.postings_for(cur).iter() {
                        let e = d.entry(eid);
                        if e.cost > 6800 {
                            break;
                        }
                        let surf = d.entry_surface(eid, reading);
                        if surf != exact_kata {
                            continue;
                        }
                        if store.is_some_and(|st| st.is_suppressed(reading, &surf)) {
                            continue;
                        }
                        let tc = e.cost as i32 + d.conn_cost(0, e.lid) + d.conn_cost(e.rid, 0);
                        if tc < exact_total_cost || exact_eid == u32::MAX {
                            exact_eid = eid;
                            exact_lid = e.lid;
                            exact_rid = e.rid;
                            exact_word_cost = e.cost as i32;
                            exact_total_cost = tc.min(cost_cap);
                        }
                    }
                }
                kata_results.push(ConversionResult {
                    total_cost: exact_total_cost,
                    has_fallback: false,
                    learned: false,
                    my_word: false,
                    segments: vec![BunsetsuSegment {
                        start_char: 0,
                        end_char: sl.m,
                        reading: reading.to_owned(),
                        surface: exact_kata.clone(),
                        entry_id: exact_eid,
                        lid: exact_lid,
                        rid: exact_rid,
                        cost: exact_word_cost,
                        ..Default::default()
                    }],
                });
            }

            kata_results.sort_by(|a, b| {
                let a_pinned = a.my_word || a.learned;
                let b_pinned = b.my_word || b.learned;
                b_pinned
                    .cmp(&a_pinned)
                    .then_with(|| {
                        let a_exact = joined_surface(a) == exact_kata;
                        let b_exact = joined_surface(b) == exact_kata;
                        b_exact.cmp(&a_exact)
                    })
                    .then_with(|| a.total_cost.cmp(&b.total_cost))
            });

            let mut exact_result_cost = cost_cap;
            for cr in &kata_results {
                if joined_surface(cr) == exact_kata {
                    exact_result_cost = exact_result_cost.min(cr.total_cost);
                }
            }
            for cr in &mut kata_results {
                if !cr.my_word
                    && !cr.learned
                    && joined_surface(cr) != exact_kata
                    && cr.total_cost <= exact_result_cost
                {
                    cr.total_cost = exact_result_cost + 1;
                }
            }

            results.reserve(k_best as usize);
            for cr in kata_results {
                if results.len() as i32 >= k_best {
                    break;
                }
                results.push(cr);
            }
            for cr in other_results {
                if results.len() as i32 >= k_best {
                    break;
                }
                results.push(cr);
            }
        }
        results
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resize_segment(
        &self,
        segments: &mut Vec<BunsetsuSegment>,
        focus_idx: usize,
        delta_chars: i32,
        full_reading: &str,
        store: Option<&JaStore>,
        use_history: bool,
        katakana_mode: bool,
    ) -> bool {
        if focus_idx >= segments.len() || delta_chars == 0 {
            return false;
        }
        let full_sl = Self::slice_reading(full_reading);
        let total_m = full_sl.m;
        if total_m == 0 {
            return false;
        }

        let seg_start = segments[focus_idx].start_char;
        let want_end = segments[focus_idx].end_char as i64 + delta_chars as i64;
        if want_end <= seg_start as i64 || want_end > total_m as i64 {
            return false;
        }
        let new_end = want_end as usize;
        let prev_rid = if focus_idx > 0 {
            segments[focus_idx - 1].rid
        } else {
            0
        };
        let seg_read = &full_reading[full_sl.char_off[seg_start]..full_sl.char_off[new_end]];

        let mut resized = BunsetsuSegment {
            start_char: seg_start,
            end_char: new_end,
            reading: seg_read.to_owned(),
            ..Default::default()
        };
        if katakana_mode && has_kana_text(seg_read) {
            resized.surface = hiragana_to_katakana(seg_read);
            resized.lid = self.noun_pos;
            resized.rid = self.noun_pos;
        } else {
            let seg_sl = Self::slice_reading(seg_read);
            let seg_lat = self.build_lattice(seg_read, &seg_sl, store, use_history, false);
            let seg_path = self.run_viterbi(&seg_lat, seg_sl.m, prev_rid, 0, u32::MAX, None, false);
            if !seg_path.nodes.is_empty() {
                for n in &seg_path.nodes {
                    resized.surface.push_str(&n.surface);
                }
                resized.lid = seg_path.nodes.first().unwrap().lid;
                resized.rid = seg_path.nodes.last().unwrap().rid;
                resized.cost = seg_path.total_cost;
            } else {
                resized.surface = resized.reading.clone();
                resized.lid = self.noun_pos;
                resized.rid = self.noun_pos;
            }
        }

        segments.truncate(focus_idx);
        segments.push(resized);

        if new_end < total_m {
            let tail_read = &full_reading[full_sl.char_off[new_end]..];
            if katakana_mode && has_kana_text(tail_read) {
                segments.push(BunsetsuSegment {
                    start_char: new_end,
                    end_char: total_m,
                    reading: tail_read.to_owned(),
                    surface: hiragana_to_katakana(tail_read),
                    lid: self.noun_pos,
                    rid: self.noun_pos,
                    ..Default::default()
                });
            } else {
                let tail_sl = Self::slice_reading(tail_read);
                let tail_lat = self.build_lattice(tail_read, &tail_sl, store, use_history, false);
                let tail_rid = segments.last().unwrap().rid;
                let tail_path =
                    self.run_viterbi(&tail_lat, tail_sl.m, tail_rid, 0, u32::MAX, None, false);
                let tail_segs = self.group_bunsetsu(&tail_path.nodes, &tail_sl, tail_read, new_end);
                segments.extend(tail_segs);
            }
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub fn segment_candidates(
        &self,
        seg_reading: &str,
        seg_raw: &str,
        prev_rid: u16,
        next_lid: u16,
        store: Option<&JaStore>,
        use_history: bool,
        max_candidates: i32,
        katakana_mode: bool,
        prev_entry_id: u32,
        prev_surface: &str,
        cap_boundary: bool,
    ) -> Vec<JaCandidate> {
        let mut out = Vec::new();
        if seg_reading.is_empty() || max_candidates <= 0 {
            return out;
        }
        let mut seen: HashSet<String> = HashSet::new();
        let push_unique =
            |out: &mut Vec<JaCandidate>, seen: &mut HashSet<String>, c: JaCandidate| {
                if c.text.is_empty() || out.len() as i32 >= max_candidates {
                    return;
                }
                if seen.insert(c.text.clone()) {
                    out.push(c);
                }
            };

        let kata_active = katakana_mode && has_kana_text(seg_reading);
        let exact_kata = if kata_active {
            RomajiBuffer::to_full_katakana(seg_reading)
        } else {
            String::new()
        };
        let mut non_kata_user = Vec::new();

        // 1. Exact user matches
        if let Some(store) = store {
            for um in store.lookup_exact(seg_reading) {
                if !use_history && um.learned && !um.my_word {
                    continue;
                }
                if !um.my_word && !um.learned {
                    continue;
                }
                let up = self
                    .valid_dict()
                    .map_or_else(UserPosInfo::default, |d| d.lookup_user_pos(um.pos_type));
                let c = JaCandidate {
                    text: um.surface,
                    reading: seg_reading.to_owned(),
                    description: um.comment,
                    lid: up.lid,
                    rid: up.rid,
                    learned: um.learned,
                    my_word: um.my_word,
                    from_history: um.learned && !um.my_word,
                    ..Default::default()
                };
                if kata_active && c.text != exact_kata && !is_katakana_text(&c.text) {
                    non_kata_user.push(c);
                } else {
                    push_unique(&mut out, &mut seen, c);
                }
            }
        }

        // 2. Lattice A* N-best
        let sl = Self::slice_reading(seg_reading);
        let next_bonus = Self::build_next_bonus_map(store, use_history, prev_surface);
        let lat = self.build_lattice(seg_reading, &sl, store, use_history, self.touch);
        let nbest = self.run_a_star_n_best(
            &lat,
            sl.m,
            prev_rid,
            next_lid,
            max_candidates.min(24),
            seg_reading,
            prev_entry_id,
            Some(&next_bonus),
            cap_boundary,
        );
        if kata_active {
            let mut emitted_exact = false;
            let mut remaining = Vec::with_capacity(nbest.len());
            for c in nbest {
                if !emitted_exact && c.text == exact_kata {
                    push_unique(&mut out, &mut seen, c);
                    emitted_exact = true;
                } else {
                    remaining.push(c);
                }
            }
            if !emitted_exact {
                push_unique(
                    &mut out,
                    &mut seen,
                    JaCandidate {
                        text: exact_kata,
                        reading: seg_reading.to_owned(),
                        lid: self.noun_pos,
                        rid: self.noun_pos,
                        ..Default::default()
                    },
                );
            }
            let mut non_kata_rest = Vec::new();
            for c in remaining {
                if !c.text.is_empty() && is_katakana_text(&c.text) {
                    push_unique(&mut out, &mut seen, c);
                } else {
                    non_kata_rest.push(c);
                }
            }
            for c in non_kata_user {
                push_unique(&mut out, &mut seen, c);
            }
            for c in non_kata_rest {
                if !c.text.is_empty() {
                    push_unique(&mut out, &mut seen, c);
                }
            }
        } else {
            for c in nbest {
                push_unique(&mut out, &mut seen, c);
            }
        }

        // 3. Deterministic mode forms
        push_unique(
            &mut out,
            &mut seen,
            JaCandidate {
                text: RomajiBuffer::to_hiragana(seg_reading),
                reading: seg_reading.to_owned(),
                lid: self.noun_pos,
                rid: self.noun_pos,
                ..Default::default()
            },
        );
        push_unique(
            &mut out,
            &mut seen,
            JaCandidate {
                text: RomajiBuffer::to_full_katakana(seg_reading),
                reading: seg_reading.to_owned(),
                lid: self.noun_pos,
                rid: self.noun_pos,
                ..Default::default()
            },
        );
        push_unique(
            &mut out,
            &mut seen,
            JaCandidate {
                text: to_half_width_katakana(seg_reading),
                reading: seg_reading.to_owned(),
                description: "半角".to_owned(),
                lid: self.noun_pos,
                rid: self.noun_pos,
                ..Default::default()
            },
        );
        if !seg_raw.is_empty() {
            push_unique(
                &mut out,
                &mut seen,
                JaCandidate {
                    text: RomajiBuffer::to_half_alnum(seg_raw, 0),
                    reading: seg_reading.to_owned(),
                    description: "半角".to_owned(),
                    lid: self.alpha_pos,
                    rid: self.alpha_pos,
                    ..Default::default()
                },
            );
            push_unique(
                &mut out,
                &mut seen,
                JaCandidate {
                    text: RomajiBuffer::to_full_alnum(seg_raw, 0),
                    reading: seg_reading.to_owned(),
                    description: "全角".to_owned(),
                    lid: self.alpha_pos,
                    rid: self.alpha_pos,
                    ..Default::default()
                },
            );
        }

        // 4. Single Kanji + Variant annotations (SKNJ) & 5. Symbols (SYMB)
        if let Some(dict) = self.valid_dict() {
            let sk = dict.lookup_single_kanji(seg_reading);
            if !sk.is_empty() {
                let mut pos = 0usize;
                while pos < sk.len() && (out.len() as i32) < max_candidates {
                    let start = pos;
                    let _ = next_codepoint(sk, &mut pos);
                    let ch = &sk[start..pos];
                    if store.is_some_and(|st| st.is_suppressed(seg_reading, ch)) {
                        continue;
                    }
                    let vdesc = dict.lookup_variant_desc(ch);
                    push_unique(
                        &mut out,
                        &mut seen,
                        JaCandidate {
                            text: ch.to_owned(),
                            reading: seg_reading.to_owned(),
                            description: vdesc.to_owned(),
                            lid: self.noun_pos,
                            rid: self.noun_pos,
                            ..Default::default()
                        },
                    );
                }
            }
            for s in dict.lookup_symbols(seg_reading) {
                if out.len() as i32 >= max_candidates {
                    break;
                }
                push_unique(
                    &mut out,
                    &mut seen,
                    JaCandidate {
                        text: s.value.to_owned(),
                        reading: seg_reading.to_owned(),
                        description: s.desc.to_owned(),
                        cursor_offset: s.cursor_offset,
                        lid: self.noun_pos,
                        rid: self.noun_pos,
                        ..Default::default()
                    },
                );
            }
        }

        out
    }

    #[allow(clippy::too_many_arguments)]
    pub fn decode_n_best(
        &self,
        reading: &str,
        store: Option<&JaStore>,
        use_history: bool,
        max_candidates: i32,
        left_rid: u16,
        right_lid: u16,
        prev_entry_id: u32,
        prev_surface: &str,
    ) -> Vec<JaCandidate> {
        let sl = Self::slice_reading(reading);
        if sl.m == 0 {
            return Vec::new();
        }
        let next_bonus = Self::build_next_bonus_map(store, use_history, prev_surface);
        let lat = self.build_lattice(reading, &sl, store, use_history, false);
        let res = self.run_a_star_n_best(
            &lat,
            sl.m,
            left_rid,
            right_lid,
            max_candidates,
            reading,
            prev_entry_id,
            Some(&next_bonus),
            true,
        );
        if (2..=18).contains(&sl.m)
            && (res.is_empty() || res[0].cost > (sl.m as i32) * 1750 + 1500)
        {
            let typo_lat = self.build_lattice(reading, &sl, store, use_history, true);
            let alt = self.run_a_star_n_best(
                &typo_lat,
                sl.m,
                left_rid,
                right_lid,
                max_candidates,
                reading,
                prev_entry_id,
                Some(&next_bonus),
                true,
            );
            if !alt.is_empty() && (res.is_empty() || alt[0].cost < res[0].cost) {
                return alt;
            }
        }
        res
    }

    #[allow(clippy::too_many_arguments)]
    pub fn predict(
        &self,
        reading: &str,
        raw_ascii: &str,
        store: Option<&JaStore>,
        use_history: bool,
        max_candidates: i32,
        katakana_mode: bool,
        prev: PrevContext<'_>,
    ) -> Vec<JaCandidate> {
        let mut out = Vec::new();
        if reading.is_empty() || max_candidates <= 0 {
            return out;
        }
        let mut seen: HashSet<String> = HashSet::new();
        let push_unique = |out: &mut Vec<JaCandidate>, seen: &mut HashSet<String>, c: JaCandidate| {
            if c.text.is_empty() || out.len() as i32 >= max_candidates {
                return;
            }
            if seen.insert(c.text.clone()) {
                out.push(c);
            }
        };

        let kata_active = katakana_mode && has_kana_text(reading);
        let exact_kata = if kata_active {
            hiragana_to_katakana(reading)
        } else {
            String::new()
        };
        let cost_cap = if kata_active {
            self.exact_kata_cost_cap()
        } else {
            0
        };

        // 1. User history & My words
        let mut non_kata_user = Vec::new();
        if let Some(store) = store {
            for um in store.lookup_prefix(reading, max_candidates as usize, kata_active) {
                if !use_history && um.learned && !um.my_word {
                    continue;
                }
                if !um.my_word && !um.learned {
                    continue;
                }
                let up = self
                    .valid_dict()
                    .map_or_else(UserPosInfo::default, |d| d.lookup_user_pos(um.pos_type));
                let c = JaCandidate {
                    text: um.surface,
                    reading: um.reading,
                    description: um.comment,
                    lid: up.lid,
                    rid: up.rid,
                    learned: um.learned,
                    my_word: um.my_word,
                    from_history: um.learned && !um.my_word,
                    ..Default::default()
                };
                if kata_active && c.text != exact_kata && !is_katakana_text(&c.text) {
                    non_kata_user.push(c);
                } else {
                    if kata_active
                        && !seen.contains(&exact_kata)
                        && !out.is_empty()
                        && (out.len() as i32) + 1 >= max_candidates
                        && c.text != exact_kata
                    {
                        continue;
                    }
                    push_unique(&mut out, &mut seen, c);
                }
            }
        }

        // 2. Exact conversions and TRIE prefix completions
        let sl = Self::slice_reading(reading);
        let next_bonus = Self::build_next_bonus_map(store, use_history, prev.surface);
        let mut pool: Vec<JaCandidate> = Vec::new();
        let mut kata_pool: Vec<JaCandidate> = Vec::new();
        let mut has_exact_kata_in_pool = false;
        let exact_count = if self.touch {
            max_candidates.min(6)
        } else {
            max_candidates.min(4)
        };
        if sl.m > 0 {
            let nbest = self.decode_n_best(
                reading,
                store,
                use_history,
                exact_count,
                prev.rid,
                0,
                prev.entry_id,
                prev.surface,
            );
            for mut c in nbest {
                if kata_active && (c.text == exact_kata || is_katakana_text(&c.text)) {
                    if c.text == exact_kata {
                        has_exact_kata_in_pool = true;
                        if c.cost > cost_cap {
                            c.cost = cost_cap;
                        }
                    }
                    kata_pool.push(c);
                } else {
                    pool.push(c);
                }
            }
        }

        // 3. Dictionary TRIE exact katakana lookup & prefix completions (BFS up to +8 kana deeper)
        if let (Some(dict), Some(cur)) = (self.valid_dict(), self.walk_trie(&sl)) {
            if kata_active {
                for eid in dict.postings_for(cur).iter() {
                    let e = dict.entry(eid);
                    if e.cost > 6800 {
                        break;
                    }
                    let surf = dict.entry_surface(eid, reading);
                    if surf.is_empty() {
                        continue;
                    }
                    if store.is_some_and(|st| st.is_suppressed(reading, &surf)) {
                        continue;
                    }
                    if surf != exact_kata && !is_katakana_text(&surf) {
                        continue;
                    }
                    let mut cost = e.cost as i32
                        + self.start_edge_cost(
                            prev.rid,
                            prev.entry_id,
                            Some(&next_bonus),
                            e.lid,
                            eid,
                            &surf,
                            false,
                            true,
                        )
                        + dict.conn_cost(e.rid, 0);
                    if surf == exact_kata {
                        has_exact_kata_in_pool = true;
                        if cost > cost_cap {
                            cost = cost_cap;
                        }
                    }
                    kata_pool.push(JaCandidate {
                        text: surf,
                        reading: reading.to_owned(),
                        cost,
                        entry_id: eid,
                        lid: e.lid,
                        rid: e.rid,
                        ..Default::default()
                    });
                }
            }

            if (2..=12).contains(&sl.m) && (cur & TRIE_LEAF_BIT) == 0 {
                struct BfsNode {
                    target: u32,
                    read_utf8: String,
                    depth: i32,
                }
                let mut q: Vec<BfsNode> = Vec::with_capacity(512);
                q.push(BfsNode {
                    target: cur,
                    read_utf8: reading.to_owned(),
                    depth: 0,
                });

                let mut head = 0usize;
                const MAX_DEPTH: i32 = 8;
                const MAX_VISITED: usize = 1500;

                let append_kana_id = |kid: u8, s: &mut String| -> bool {
                    if (1..=86).contains(&kid) {
                        append_utf8(0x3041 + (kid - 1) as u32, s);
                        return true;
                    }
                    if kid == 87 {
                        append_utf8(0x30FC, s);
                        return true;
                    }
                    false
                };

                while head < q.len() && q.len() < MAX_VISITED {
                    let bn_target = q[head].target;
                    let bn_depth = q[head].depth;
                    let bn_read = q[head].read_utf8.clone();
                    head += 1;

                    if bn_depth > 0 {
                        let posts = dict.postings_for(bn_target);
                        let mut taken_kata = 0usize;
                        let mut taken_other = 0usize;
                        for eid in posts.iter() {
                            if if kata_active {
                                taken_kata >= 2 && taken_other >= 2
                            } else {
                                taken_other >= 2
                            } {
                                break;
                            }
                            let e = dict.entry(eid);
                            if e.cost > 6800 {
                                break;
                            }
                            let surf = dict.entry_surface(eid, &bn_read);
                            if surf.is_empty() {
                                continue;
                            }
                            if store.is_some_and(|st| st.is_suppressed(&bn_read, &surf)) {
                                continue;
                            }
                            let is_kata = kata_active && is_katakana_text(&surf);
                            if kata_active {
                                if is_kata {
                                    if taken_kata >= 2 {
                                        continue;
                                    }
                                    taken_kata += 1;
                                } else {
                                    if taken_other >= 2 {
                                        continue;
                                    }
                                    taken_other += 1;
                                }
                            } else {
                                taken_other += 1;
                            }
                            let cost = e.cost as i32
                                + self.start_edge_cost(
                                    prev.rid,
                                    prev.entry_id,
                                    Some(&next_bonus),
                                    e.lid,
                                    eid,
                                    &surf,
                                    false,
                                    true,
                                )
                                + dict.conn_cost(e.rid, 0)
                                + bn_depth * 240
                                + 950;
                            let cand = JaCandidate {
                                text: surf,
                                reading: bn_read.clone(),
                                cost,
                                entry_id: eid,
                                lid: e.lid,
                                rid: e.rid,
                                ..Default::default()
                            };
                            if is_kata {
                                kata_pool.push(cand);
                            } else {
                                pool.push(cand);
                            }
                        }
                    }

                    if bn_depth < MAX_DEPTH && (bn_target & TRIE_LEAF_BIT) == 0 {
                        dict.trie_for_each_child(bn_target, |kid, child_target| {
                            if q.len() >= MAX_VISITED {
                                return;
                            }
                            let mut next_read = bn_read.clone();
                            if !append_kana_id(kid, &mut next_read) {
                                return;
                            }
                            q.push(BfsNode {
                                target: child_target,
                                read_utf8: next_read,
                                depth: bn_depth + 1,
                            });
                        });
                    }
                }
            }
        }

        if kata_active {
            if !has_exact_kata_in_pool {
                kata_pool.push(JaCandidate {
                    text: exact_kata.clone(),
                    reading: reading.to_owned(),
                    cost: cost_cap,
                    lid: self.noun_pos,
                    rid: self.noun_pos,
                    ..Default::default()
                });
            }
            let mut exact_kata_cost = cost_cap;
            for c in &kata_pool {
                if c.text == exact_kata && c.cost < exact_kata_cost {
                    exact_kata_cost = c.cost;
                }
            }
            let kata_tier = |c: &JaCandidate| -> i32 {
                if c.reading.len() > reading.len() && c.cost < exact_kata_cost {
                    0
                } else if c.text == exact_kata {
                    1
                } else {
                    2
                }
            };
            kata_pool.sort_by(|a, b| {
                kata_tier(a)
                    .cmp(&kata_tier(b))
                    .then_with(|| a.cost.cmp(&b.cost))
                    .then_with(|| a.reading.len().cmp(&b.reading.len()))
            });
            for c in &mut kata_pool {
                if c.text != exact_kata
                    && c.reading.len() <= reading.len()
                    && c.cost <= exact_kata_cost
                {
                    c.cost = exact_kata_cost + 1;
                }
            }
            for c in kata_pool {
                if !seen.contains(&exact_kata)
                    && !out.is_empty()
                    && (out.len() as i32) + 1 >= max_candidates
                    && c.text != exact_kata
                {
                    continue;
                }
                push_unique(&mut out, &mut seen, c);
            }
            for c in non_kata_user {
                push_unique(&mut out, &mut seen, c);
            }
        }

        pool.sort_by_key(|c| c.cost);

        // 4. Up to 3 exact-reading symbols/brackets/emoji right after top 4 pool candidates
        let mut sym_cands = Vec::new();
        if let Some(dict) = self.valid_dict() {
            for s in dict.lookup_symbols(reading) {
                if sym_cands.len() >= 3 {
                    break;
                }
                sym_cands.push(JaCandidate {
                    text: s.value.to_owned(),
                    reading: reading.to_owned(),
                    description: s.desc.to_owned(),
                    cursor_offset: s.cursor_offset,
                    lid: self.noun_pos,
                    rid: self.noun_pos,
                    ..Default::default()
                });
            }
        }

        let mut pool_emitted = 0usize;
        for c in pool {
            if pool_emitted == 4 && !sym_cands.is_empty() {
                for sc in sym_cands.drain(..) {
                    push_unique(&mut out, &mut seen, sc);
                }
            }
            push_unique(&mut out, &mut seen, c);
            pool_emitted += 1;
        }
        for sc in sym_cands {
            push_unique(&mut out, &mut seen, sc);
        }

        // 5. Fallback hiragana / katakana / raw ASCII
        push_unique(
            &mut out,
            &mut seen,
            JaCandidate {
                text: reading.to_owned(),
                reading: reading.to_owned(),
                lid: self.noun_pos,
                rid: self.noun_pos,
                ..Default::default()
            },
        );
        push_unique(
            &mut out,
            &mut seen,
            JaCandidate {
                text: hiragana_to_katakana(reading),
                reading: reading.to_owned(),
                lid: self.noun_pos,
                rid: self.noun_pos,
                ..Default::default()
            },
        );
        if !raw_ascii.is_empty() {
            push_unique(
                &mut out,
                &mut seen,
                JaCandidate {
                    text: raw_ascii.to_owned(),
                    reading: reading.to_owned(),
                    lid: self.alpha_pos,
                    rid: self.alpha_pos,
                    ..Default::default()
                },
            );
        }

        out
    }

    pub fn next_words(
        &self,
        prev_surface: &str,
        prev_rid: u16,
        store: Option<&JaStore>,
        max_candidates: i32,
        prev_entry_id: u32,
    ) -> Vec<JaCandidate> {
        let mut out = Vec::new();
        if max_candidates <= 0 {
            return out;
        }
        let mut seen: HashSet<String> = HashSet::new();
        let push_unique =
            |out: &mut Vec<JaCandidate>, seen: &mut HashSet<String>, c: JaCandidate| {
                if c.text.is_empty() || out.len() as i32 >= max_candidates {
                    return;
                }
                if seen.insert(c.text.clone()) {
                    out.push(c);
                }
            };

        // 1. User learned transitions
        if let Some(store) = store {
            if !prev_surface.is_empty() {
                for n in store.lookup_next(prev_surface, max_candidates as usize) {
                    push_unique(
                        &mut out,
                        &mut seen,
                        JaCandidate {
                            text: n.surface,
                            learned: true,
                            from_history: true,
                            ..Default::default()
                        },
                    );
                }
            }
        }

        // 2. Corpus word bigrams from ja.dict BIGR section
        if let Some(dict) = self.valid_dict() {
            if prev_entry_id != u32::MAX {
                let bigrs = dict.bigrams_for_entry(prev_entry_id);
                if !bigrs.is_empty() {
                    let mut sb: Vec<(i32, u32)> = Vec::with_capacity(bigrs.len());
                    for bt in bigrs.iter() {
                        if bt.next_entry_id >= dict.entry_count() {
                            continue;
                        }
                        let ne = dict.entry(bt.next_entry_id);
                        if (ne.surf_off & (SURF_EQ_READING | SURF_EQ_KATAKANA)) != 0 {
                            continue;
                        }
                        sb.push((bt.cost_delta as i32, bt.next_entry_id));
                    }
                    sb.sort_by_key(|&(delta, _)| delta);
                    for (delta, nid) in sb.into_iter().take(6) {
                        if out.len() as i32 >= max_candidates {
                            break;
                        }
                        let ne = dict.entry(nid);
                        let surf = dict.entry_surface(nid, "");
                        if surf.is_empty() {
                            continue;
                        }
                        push_unique(
                            &mut out,
                            &mut seen,
                            JaCandidate {
                                text: surf,
                                cost: delta,
                                entry_id: nid,
                                lid: ne.lid,
                                rid: ne.rid,
                                ..Default::default()
                            },
                        );
                    }
                }
            }

            // 3. Compatible suffixes / particles from SUFX scored with connection matrix
            if dict.suffix_count() > 0 {
                let n = dict.suffix_count().min(400);
                let mut scored: Vec<(i32, u32)> = Vec::with_capacity(n as usize);
                for i in 0..n {
                    let Some(sv) = dict.suffix_at(i) else {
                        continue;
                    };
                    if sv.surface.is_empty() {
                        continue;
                    }
                    let cc = if prev_rid > 0 {
                        dict.conn_cost(prev_rid, sv.lid)
                    } else {
                        0
                    };
                    if cc >= CONN_INVALID_COST {
                        continue;
                    }
                    scored.push((cc + sv.cost as i32, i));
                }
                scored.sort_by_key(|&(score, _)| score);
                for (score, idx) in scored {
                    if out.len() as i32 >= max_candidates {
                        break;
                    }
                    let Some(sv) = dict.suffix_at(idx) else {
                        continue;
                    };
                    push_unique(
                        &mut out,
                        &mut seen,
                        JaCandidate {
                            text: sv.surface.to_owned(),
                            reading: sv.reading.to_owned(),
                            cost: score,
                            lid: sv.lid,
                            rid: sv.rid,
                            ..Default::default()
                        },
                    );
                }
            }
        }

        out
    }
}
