//! Lattice construction: dictionary TRIE edges, reading corrections, user store entries, nasal-n
//! disambiguation, typo recovery, ASCII runs, and katakana/hiragana OOV fallbacks.
//! Apache-2.0, SebType.

use crate::dict::{
    append_utf8, char_to_kana_id, hiragana_to_katakana, is_hiragana, UserPosInfo, SURF_EQ_KATAKANA,
    SURF_EQ_READING, TRIE_LEAF_BIT,
};
use crate::store::JaStore;

use super::{JaLattice, LatticeNode, SpanSlice, MAX_POSTINGS_PER_SPAN};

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

impl JaLattice {
    pub(super) fn build_lattice(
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

        let add_node =
            |by_start: &mut [Vec<LatticeNode>], start: usize, end: usize, n: LatticeNode| {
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
                    let is_full_span = i == 0 && len == m;
                    let matches = store.lookup_exact(span_read);
                    let (my_word_base, learned_base) = if is_full_span {
                        let mut my_words = 0i32;
                        let mut learned = 0i32;
                        for um in &matches {
                            if !use_history && um.learned && !um.my_word {
                                continue;
                            }
                            if um.my_word {
                                my_words = my_words.saturating_add(1);
                            } else if um.learned {
                                learned = learned.saturating_add(1);
                            }
                        }
                        let learned_band = learned.max(2500);
                        let my_word_band = my_words.max(2500);
                        let learned_base = -learned_band;
                        let my_word_base = learned_base.saturating_sub(my_word_band);
                        (my_word_base, learned_base)
                    } else {
                        (0, 0)
                    };
                    let mut my_word_rank = 0i32;
                    let mut learned_rank = 0i32;
                    for um in matches {
                        if !use_history && um.learned && !um.my_word {
                            continue;
                        }
                        let up = self
                            .valid_dict()
                            .map_or_else(UserPosInfo::default, |d| d.lookup_user_pos(um.pos_type));
                        let up_conn = if is_full_span {
                            self.valid_dict().map_or(0, |d| {
                                d.conn_cost(0, up.lid)
                                    + d.prefix_penalty(up.lid)
                                    + d.conn_cost(up.rid, 0)
                                    + d.suffix_penalty(up.rid)
                            })
                        } else {
                            0
                        };
                        let mut cost = up.cost as i32;
                        if um.my_word {
                            cost = if is_full_span {
                                my_word_base
                                    .saturating_add(my_word_rank)
                                    .saturating_sub(up_conn)
                            } else {
                                cost.min(1600)
                            };
                            my_word_rank = my_word_rank.saturating_add(1);
                        } else if um.learned {
                            cost = if is_full_span {
                                learned_base
                                    .saturating_add(learned_rank)
                                    .saturating_sub(up_conn)
                            } else {
                                800.max(cost - 1400 - um.commits.min(8) * 150)
                                    + learned_rank.min(16) * 20
                            };
                            learned_rank = learned_rank.saturating_add(1);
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
                        let kid = if e == np + 1 {
                            n_row_id
                        } else {
                            sl.kana_ids[e]
                        };
                        if kid == 0 || (cur & TRIE_LEAF_BIT) != 0 {
                            break;
                        }
                        let Some(nxt) = dict.trie_step(cur, kid) else {
                            break;
                        };
                        cur = nxt;
                        append_utf8(cp, &mut alt_read);
                        if e > np {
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

        // 4. Pass 2 typo / kana-modifier recovery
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
                            const OMIT_KANA: [u32; 5] =
                                ['ん' as u32, 'っ' as u32, 0x30FC, 'い' as u32, 'う' as u32];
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

        // Guaranteed single-char fallback so the lattice is always connected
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
            if matches!(
                cp,
                x if x == 'ぁ' as u32
                    || x == 'ぃ' as u32
                    || x == 'ぇ' as u32
                    || x == 'ぉ' as u32
            ) {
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
}
