//! Full-keyboard (QWERTY) syllable DAG parsing and word lattice construction.

use std::collections::HashMap;

use super::nine_key::is_separable_vo;
use super::types::{
    desc_f32, expand_abbr_init, is_exempt_colloquial_single_reading, skip_quotes, strip_quotes,
    ArcKind, SylArc, WordArc, ABBR_PENALTY, ARCHAIC_SINGLE_READING_EXTRA_MULT,
    ARCHAIC_SINGLE_READING_THRESHOLD, BRUSH_INSERT_EXTRA, CN_EN_ASCII_COST, CN_EN_HYBRID_COST,
    CONTEXT_BIGRAM_MAX_BONUS, CONTEXT_BIGRAM_WEIGHT, CURATED_LATN_MIN_SCORE, ERHUA_COST,
    LEARNED_BONUS, MAX_MULTI_POSTINGS, MAX_SINGLE_POSTINGS, MAX_WORD_SYLS, MID_ABBR_SPLIT_EXTRA,
    MY_WORD_BONUS, PARTIAL_LAST_COST, PASSTHROUGH_PENALTY, SUB_SPAN_LEARNED_BASE,
    SUB_SPAN_MY_WORD_BONUS, SUB_SPAN_USER_WORD_BONUS, TOUCH_AMBIG_NEIGHBOR_D2,
    TOUCH_AMBIG_TYPED_D2, TOUCH_NEIGHBOR_MAX_D2, TOUCH_OPPOSITE_MAX_D2, USER_WORD_BONUS,
};
use super::PinyinLattice;
use crate::dict::{
    initial_id_of, is_han, pack_abbr_key, posting_reading_penalty, posting_word_id, PinyinDict,
    TRIE_LEAF_BIT,
};
use crate::store::UserStore;

fn add_word_arc(lattice: &mut [Vec<WordArc>], pos: usize, arc: WordArc) {
    let vec = &mut lattice[pos];
    if let Some(ex) = vec
        .iter_mut()
        .find(|ex| ex.end == arc.end && ex.text == arc.text)
    {
        if arc.effective_score() > ex.effective_score()
            || (arc.learned && !ex.learned)
            || (arc.my_word && !ex.my_word)
        {
            *ex = arc;
        }
        return;
    }
    vec.push(arc);
}

#[inline]
fn bigram_word_id(wid: u32, depth: u8, reading_penalty: f32) -> Option<u32> {
    if depth == 1 && reading_penalty > 0.5 {
        None
    } else {
        Some(wid)
    }
}

impl PinyinLattice {
    pub(super) fn context_bigram_bonus(
        &self,
        prev_word_id: Option<u32>,
        word_id: Option<u32>,
        unigram: f32,
    ) -> f32 {
        let (Some(dict), Some(pwid), Some(wid)) = (self.dict(), prev_word_id, word_id) else {
            return 0.0;
        };
        dict.bigram_log_prob(pwid, wid)
            .map(|bg| bg - unigram)
            .filter(|&gain| gain > 0.0)
            .map_or(0.0, |gain| {
                CONTEXT_BIGRAM_MAX_BONUS.min(CONTEXT_BIGRAM_WEIGHT * gain)
            })
    }

    pub(super) fn is_common_exact_single_syllable(
        &self,
        dag: &[Vec<SylArc>],
        start0: usize,
        n: usize,
    ) -> bool {
        dag.get(start0).is_some_and(|arcs| {
            arcs.iter().any(|sa| {
                sa.kind == ArcKind::Exact
                    && sa.next_pos as usize == n
                    && self
                        .syl_best_unigram
                        .get(sa.syl_id as usize)
                        .is_some_and(|&u| u > -12.0)
            })
        })
    }

    pub(super) fn parse_syllables(
        &self,
        input: &str,
        taps: &[Option<(i32, i32)>],
        allow_slips: bool,
        only_ambiguous_taps: bool,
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

        let er_sid = dict.find_syllable("er");
        let mut after_full_syl = vec![false; n + 1];

        for pos in 0..n {
            if bytes[pos] == b'\'' {
                continue;
            }
            let max_len = bytes[pos..]
                .iter()
                .take(7)
                .take_while(|&&b| b != b'\'')
                .count();

            // 1. Exact & fuzzy syllable arcs (len 1..=6).
            for len in 1..=max_len.min(6) {
                let sub = &input[pos..pos + len];
                let end = (pos + len) as u16;
                let next_p = skip_quotes(bytes, pos + len) as u16;
                let sid = dict.find_syllable(sub);
                if sid != 0 {
                    if len >= 2 && sid != er_sid && (next_p as usize) <= n {
                        after_full_syl[next_p as usize] = true;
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
                        kind: ArcKind::Exact,
                        edits: 0,
                        locked: false,
                    });
                }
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
                            kind: ArcKind::Fuzzy,
                            edits: 0,
                            locked: false,
                        });
                    }
                }
            }

            // 1b. Erhua (`儿化音`) trailing-`r` -> `er` arc immediately following a 2+-letter
            //     exact syllable (e.g. `zhe+r` -> `这儿`, `na+r` -> `哪儿`/`那儿`, `wan+r` ->
            //     `玩儿`, `hui+r` -> `会儿`, `shi+r` -> `事儿`, `bian+r` -> `边儿`, and mid-clause
            //     `wanshangqunarwanr` -> `晚上去哪儿玩儿`), when `r` does not start an `r+vowel`
            //     syllable.
            if er_sid != 0
                && after_full_syl[pos]
                && bytes[pos] == b'r'
                && (pos + 1 == n || !matches!(bytes[pos + 1], b'a' | b'e' | b'i' | b'o' | b'u'))
            {
                let end = (pos + 1) as u16;
                let next_p = skip_quotes(bytes, pos + 1) as u16;
                dag[pos].push(SylArc {
                    start: pos as u16,
                    end,
                    next_pos: next_p,
                    syl_id: er_sid,
                    lo_syl: 1,
                    hi_syl: 0,
                    init_id: dict.syllable(er_sid).init_id,
                    cost: ERHUA_COST,
                    kind: ArcKind::Erhua,
                    edits: 0,
                    locked: false,
                });
            }

            // 2. Partial-last-syllable arc.
            if pos + max_len == n && (1..=5).contains(&max_len) {
                let sub = &input[pos..pos + max_len];
                let exact_id = dict.find_syllable(sub);
                let can_split_exact = exact_id == 0
                    && max_len >= 2
                    && (1..max_len).any(|k| {
                        dict.find_syllable(&sub[..k]) != 0 && dict.find_syllable(&sub[k..]) != 0
                    });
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
                            kind: ArcKind::PartialLast,
                            edits: 0,
                            locked: false,
                        });
                    }
                }
            }

            // 3. Initial arcs (greedy zh/ch/sh digraph or single consonant/vowel).
            let is_digraph =
                max_len >= 2 && bytes[pos + 1] == b'h' && matches!(bytes[pos], b'z' | b'c' | b's');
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
                    kind: ArcKind::Initial,
                    edits: 0,
                    locked: false,
                });
            }

            // 4. Pass 2 slip arcs.
            if allow_slips {
                for len in 1..=max_len {
                    let sub = &input[pos..pos + len];
                    if len == 1 && dict.find_syllable(sub) != 0 {
                        continue;
                    }
                    let end = (pos + len) as u16;
                    let next_p = skip_quotes(bytes, pos + len) as u16;
                    let mut best_slip: HashMap<u16, f32> = HashMap::new();

                    if !only_ambiguous_taps {
                        if let Some(slips) = self.slip_map.get(sub) {
                            for &st in slips {
                                best_slip
                                    .entry(st.syl_id)
                                    .and_modify(|c| *c = c.min(st.cost))
                                    .or_insert(st.cost);
                            }
                        }
                    }

                    if (2..=6).contains(&len) {
                        let mut cand = [0u8; 6];
                        cand[..len].copy_from_slice(sub.as_bytes());
                        for k in 0..len {
                            let orig = cand[k];
                            if !orig.is_ascii_lowercase() {
                                continue;
                            }
                            let typed_idx = (orig - b'a') as usize;
                            let tap_xy = taps.get(pos + k).copied().flatten();
                            let use_touch = tap_xy.is_some() && self.touch_layout.valid;
                            if only_ambiguous_taps {
                                let Some((tx, ty)) = tap_xy.filter(|_| use_touch) else {
                                    continue;
                                };
                                if !self.touch_layout.is_ambiguous_edge_tap(typed_idx, tx, ty) {
                                    continue;
                                }
                            }

                            // Build candidate neighbor indices: static near_keys plus any nearby
                            // key in the live TouchLayout when real coordinates are present.
                            let mut tried_mask = 1u32 << typed_idx;
                            let mut candidates = [0u8; 26];
                            let mut cand_cnt = 0usize;
                            if !only_ambiguous_taps {
                                for &aimed_idx in &self.near_keys[typed_idx] {
                                    let ai = aimed_idx as usize;
                                    if ai < 26 && (tried_mask & (1u32 << ai)) == 0 {
                                        tried_mask |= 1u32 << ai;
                                        candidates[cand_cnt] = aimed_idx;
                                        cand_cnt += 1;
                                    }
                                }
                            }
                            if use_touch {
                                if let Some((tx, ty)) = tap_xy {
                                    let max_d2 = if only_ambiguous_taps {
                                        TOUCH_AMBIG_NEIGHBOR_D2
                                    } else {
                                        TOUCH_NEIGHBOR_MAX_D2
                                    };
                                    for aimed_idx in 0..26usize {
                                        if (tried_mask & (1u32 << aimed_idx)) == 0
                                            && self
                                                .touch_layout
                                                .dist_sq(aimed_idx, tx, ty)
                                                .is_some_and(|d2| d2 < max_d2)
                                        {
                                            tried_mask |= 1u32 << aimed_idx;
                                            candidates[cand_cnt] = aimed_idx as u8;
                                            cand_cnt += 1;
                                        }
                                    }
                                }
                            }
                            for &aimed_u8 in &candidates[..cand_cnt] {
                                let aimed_idx = aimed_u8 as usize;
                                if let Some((tx, ty)) = tap_xy.filter(|_| use_touch) {
                                    if self
                                        .touch_layout
                                        .dist_sq(typed_idx, tx, ty)
                                        .is_some_and(|d2t| d2t > TOUCH_AMBIG_TYPED_D2)
                                        && self
                                            .touch_layout
                                            .dist_sq(aimed_idx, tx, ty)
                                            .is_some_and(|d2a| d2a > TOUCH_OPPOSITE_MAX_D2)
                                    {
                                        continue;
                                    }
                                }
                                cand[k] = b'a' + aimed_u8;
                                if let Ok(cand_str) = std::str::from_utf8(&cand[..len]) {
                                    let tid = dict.find_syllable(cand_str);
                                    if tid != 0 && dict.syllable_text(tid) != sub {
                                        let cost = tap_xy
                                            .and_then(|(tx, ty)| {
                                                self.touch_layout
                                                    .spatial_sub_cost(typed_idx, aimed_idx, tx, ty)
                                            })
                                            .unwrap_or(self.sub_cost[aimed_idx][typed_idx]);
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

                    // Accidental adjacent-key brush insertion slips (e.g. `nihsao` -> `nihao`,
                    // `mingtyian` -> `mingtian`), excluding disabled fuzzy `h`/`g` deletions.
                    if !only_ambiguous_taps && (3..=7).contains(&len) {
                        let sb = sub.as_bytes();
                        let mut del = [0u8; 6];
                        for k in 0..len {
                            let ch = sb[k];
                            if !ch.is_ascii_lowercase() {
                                continue;
                            }
                            // Never turn zh/ch/sh into z/c/s or -ng into -n via brush deletion.
                            if k == 1 && ch == b'h' && matches!(sb[0], b'z' | b'c' | b's') {
                                continue;
                            }
                            if k + 1 == len && ch == b'g' && sb[k - 1] == b'n' {
                                continue;
                            }
                            let ch_idx = ch - b'a';
                            let near_left = k > 0
                                && sb[k - 1].is_ascii_lowercase()
                                && sb[k - 1] != ch
                                && self.near_keys[(sb[k - 1] - b'a') as usize].contains(&ch_idx);
                            let near_right = k + 1 < len
                                && sb[k + 1].is_ascii_lowercase()
                                && sb[k + 1] != ch
                                && self.near_keys[(sb[k + 1] - b'a') as usize].contains(&ch_idx);
                            if !near_left && !near_right {
                                continue;
                            }
                            del[..k].copy_from_slice(&sb[..k]);
                            del[k..len - 1].copy_from_slice(&sb[k + 1..len]);
                            if let Ok(cand_str) = std::str::from_utf8(&del[..len - 1]) {
                                let tid = dict.find_syllable(cand_str);
                                if tid != 0 && dict.syllable_text(tid) != sub {
                                    let cost = self.c_swap.max(self.c_insert) + BRUSH_INSERT_EXTRA;
                                    best_slip
                                        .entry(tid)
                                        .and_modify(|c| *c = c.min(cost))
                                        .or_insert(cost);
                                }
                            }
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
                            kind: ArcKind::Slip,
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
    pub(super) fn build_word_lattice(
        &self,
        input: &str,
        syl_dag: &[Vec<SylArc>],
        store: Option<&UserStore>,
        allow_slips: bool,
        max_word_edits: u8,
        corrections_only: bool,
        prev_word_id: Option<u32>,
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
            if pos < n && syl_dag[pos].is_empty() {
                reachable[skip_quotes(bytes, pos + 1)] = true;
            }
        }

        let mut inside_exact_syl = vec![false; n + 1];
        for (pos, arcs) in syl_dag[..n].iter().enumerate().skip(start0) {
            for sa in arcs {
                if sa.kind == ArcKind::Exact && (sa.end as usize) > pos + 1 {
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
        let has_exact_single_syl = syl_dag[start0]
            .iter()
            .any(|sa| sa.kind == ArcKind::Exact && sa.next_pos as usize == n);
        let is_common_single_syl = self.is_common_exact_single_syllable(syl_dag, start0, n);
        let has_full_exact_path = if corrections_only {
            true
        } else {
            let mut exact_reach = vec![false; n + 1];
            exact_reach[start0] = true;
            for pos in start0..n {
                if !exact_reach[pos] {
                    continue;
                }
                for sa in &syl_dag[pos] {
                    if sa.kind == ArcKind::Exact && (sa.next_pos as usize) <= n {
                        exact_reach[sa.next_pos as usize] = true;
                    }
                }
            }
            exact_reach[n]
        };

        for start_pos in start0..n {
            if !reachable[start_pos] || bytes[start_pos] == b'\'' {
                continue;
            }
            self.walk_trie_arcs(
                dict,
                input,
                syl_dag,
                &inside_exact_syl,
                has_exact_single_syl,
                start0,
                start_pos,
                allow_slips,
                max_word_edits,
                corrections_only,
                prev_word_id,
                &mut lattice,
            );
            if let Some(store) = store {
                self.walk_user_store_arcs(
                    dict,
                    input,
                    syl_dag,
                    store,
                    start0,
                    start_pos,
                    allow_slips,
                    max_word_edits,
                    &mut lattice,
                );
            }
            self.walk_abbr_arcs(
                dict,
                input,
                syl_dag,
                store,
                &inside_exact_syl,
                start0,
                start_pos,
                is_common_single_syl,
                has_full_exact_path,
                !has_full_exact_path && !corrections_only && n >= 6,
                &mut lattice,
            );
            Self::add_fallback_and_passthrough_arcs(dict, input, syl_dag, start_pos, &mut lattice);
        }

        if !corrections_only
            && !has_full_exact_path
            && !is_common_single_syl
            && (6..=20).contains(&n)
        {
            Self::walk_mixed_trie_arcs(dict, input, syl_dag, start0, n, &mut lattice);
        }

        if !corrections_only && !compact.is_empty() {
            Self::add_custom_and_latin_arcs(dict, store, &compact, start0, n, &mut lattice);
        }

        if !corrections_only && (6..=24).contains(&n) {
            Self::add_ge_split_arcs(dict, input, syl_dag, start0, n, &mut lattice);
        }

        lattice
    }

    /// Walks mixed full-syllable + initial-abbreviation dictionary entries (e.g. `yifanfs` ->
    /// `一帆风顺`, `wsruyi` -> `万事如意`, `xinxiangsc` -> `心想事成`) when the input has no pure
    /// exact full-syllable parse.
    fn walk_mixed_trie_arcs(
        dict: &PinyinDict,
        input: &str,
        syl_dag: &[Vec<SylArc>],
        start0: usize,
        n: usize,
        lattice: &mut [Vec<WordArc>],
    ) {
        struct MixedFrame {
            trie_target: u32,
            pos: usize,
            depth: u8,
            has_exact: bool,
            has_init: bool,
            cost: f32,
            preedit: String,
            code: String,
        }
        let mut stack = vec![MixedFrame {
            trie_target: 0,
            pos: start0,
            depth: 0,
            has_exact: false,
            has_init: false,
            cost: 0.0,
            preedit: String::new(),
            code: String::new(),
        }];
        let mut visits = 0usize;
        const MAX_VISITS: usize = 384;
        while let Some(f) = stack.pop() {
            if f.pos == n {
                if f.depth >= 3 && f.has_exact && f.has_init {
                    let (pstart, pcount) = dict.postings_range(f.trie_target);
                    for i in 0..pcount.min(6) {
                        let packed = dict.posting_at(pstart + i);
                        let wid = posting_word_id(packed);
                        let uni = dict.word_unigram(wid);
                        let rpen = posting_reading_penalty(packed);
                        add_word_arc(
                            lattice,
                            start0,
                            WordArc {
                                end: n as u16,
                                next_pos: n as u16,
                                word_id: Some(wid),
                                text: dict.word_text(wid),
                                preedit: f.preedit.clone(),
                                canonical_code: f.code.clone(),
                                unigram: uni,
                                extra_cost: f.cost + rpen,
                                syl_count: f.depth,
                                ..Default::default()
                            },
                        );
                    }
                }
                continue;
            }
            if f.pos >= n
                || f.depth >= 4
                || (f.trie_target & TRIE_LEAF_BIT) != 0
                || visits >= MAX_VISITS
            {
                continue;
            }
            for sa in &syl_dag[f.pos] {
                if visits >= MAX_VISITS {
                    break;
                }
                if sa.kind == ArcKind::Exact {
                    let Some(next_tgt) = dict.trie_step(f.trie_target, sa.syl_id) else {
                        continue;
                    };
                    visits += 1;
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
                    stack.push(MixedFrame {
                        trie_target: next_tgt,
                        pos: sa.next_pos as usize,
                        depth: f.depth + 1,
                        has_exact: true,
                        has_init: f.has_init,
                        cost: f.cost,
                        preedit: next_pre,
                        code: next_code,
                    });
                } else if sa.kind == ArcKind::Initial {
                    let raw_span = &input[sa.start as usize..sa.end as usize];
                    let (lo, hi) = dict.syllable_prefix_range(raw_span);
                    if lo > hi {
                        continue;
                    }
                    let next_pre = if f.preedit.is_empty() {
                        raw_span.to_owned()
                    } else {
                        format!("{} {}", f.preedit, raw_span)
                    };
                    dict.trie_range(f.trie_target, lo, hi, |sid, next_tgt| {
                        if visits >= MAX_VISITS {
                            return;
                        }
                        visits += 1;
                        let syl_txt = dict.syllable_text(sid);
                        let next_code = if f.code.is_empty() {
                            syl_txt.to_owned()
                        } else {
                            format!("{} {}", f.code, syl_txt)
                        };
                        stack.push(MixedFrame {
                            trie_target: next_tgt,
                            pos: sa.next_pos as usize,
                            depth: f.depth + 1,
                            has_exact: f.has_exact,
                            has_init: true,
                            cost: f.cost + 0.95,
                            preedit: next_pre.clone(),
                            code: next_code,
                        });
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_trie_arcs(
        &self,
        dict: &PinyinDict,
        input: &str,
        syl_dag: &[Vec<SylArc>],
        inside_exact_syl: &[bool],
        has_exact_single_syl: bool,
        start0: usize,
        start_pos: usize,
        allow_slips: bool,
        max_word_edits: u8,
        corrections_only: bool,
        prev_word_id: Option<u32>,
        lattice: &mut [Vec<WordArc>],
    ) {
        let n = input.len();
        struct WalkFrame {
            trie_target: u32,
            pos: usize,
            depth: u8,
            edits: u8,
            cost: f32,
            exact_full: bool,
            erhua_mask: u8,
            preedit: String,
            code: String,
        }
        let mut stack = Vec::with_capacity(64);
        stack.push(WalkFrame {
            trie_target: 0,
            pos: start_pos,
            depth: 0,
            edits: 0,
            cost: 0.0,
            exact_full: true,
            erhua_mask: 0,
            preedit: String::new(),
            code: String::new(),
        });

        while let Some(f) = stack.pop() {
            if f.pos >= n || f.depth >= MAX_WORD_SYLS || (f.trie_target & TRIE_LEAF_BIT) != 0 {
                continue;
            }
            for sa in &syl_dag[f.pos] {
                if sa.kind == ArcKind::Initial {
                    continue;
                }
                if sa.kind == ArcKind::Erhua && (f.depth == 0 || corrections_only) {
                    continue;
                }
                if sa.kind == ArcKind::Slip
                    && (!allow_slips || f.edits.saturating_add(sa.edits) > max_word_edits)
                {
                    continue;
                }
                let next_edits = f.edits.saturating_add(sa.edits);
                let next_depth = f.depth + 1;
                let next_erhua_mask = if sa.kind == ArcKind::Erhua {
                    f.erhua_mask | (1u8 << f.depth)
                } else {
                    f.erhua_mask
                };

                if sa.kind == ArcKind::PartialLast {
                    if (corrections_only && f.edits > 0) || (sa.syl_id != 0 && next_depth == 1) {
                        continue;
                    }
                    struct PartialHit {
                        uni: f32,
                        pen: f32,
                        word_id: u32,
                        syl_id: u16,
                        text: String,
                    }
                    let mut hits: Vec<PartialHit> = Vec::new();
                    let cap = if next_depth == 1 { 4 } else { 3 };
                    dict.trie_range(f.trie_target, sa.lo_syl, sa.hi_syl, |sid, tgt| {
                        if sid == sa.syl_id {
                            return;
                        }
                        let (pstart, pcount) = dict.postings_range(tgt);
                        let mut taken = 0usize;
                        for i in 0..pcount {
                            if taken >= cap {
                                break;
                            }
                            let packed = dict.posting_at(pstart + i);
                            let wid = posting_word_id(packed);
                            let text = dict.word_text(wid);
                            if next_erhua_mask != 0
                                && !text.chars().enumerate().all(|(ci, ch)| {
                                    ci >= 8 || (next_erhua_mask & (1u8 << ci)) == 0 || ch == '儿'
                                })
                            {
                                continue;
                            }
                            taken += 1;
                            hits.push(PartialHit {
                                uni: dict.word_unigram(wid),
                                pen: posting_reading_penalty(packed),
                                word_id: wid,
                                syl_id: sid,
                                text,
                            });
                        }
                    });
                    if !hits.is_empty() {
                        hits.sort_by(|a, b| {
                            desc_f32(a.uni - a.pen, b.uni - b.pen)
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
                        let partial_extra =
                            if next_depth == 1 && start_pos > start0 && raw_span.len() == 1 {
                                5.0
                            } else if (start_pos > start0 || has_exact_single_syl)
                                && raw_span.len() == 1
                                && inside_exact_syl[sa.start as usize]
                            {
                                4.5
                            } else {
                                0.0
                            };
                        for hit in hits.into_iter().take(keep) {
                            let syl_txt = dict.syllable_text(hit.syl_id);
                            let code = if f.code.is_empty() {
                                syl_txt.to_owned()
                            } else {
                                format!("{} {}", f.code, syl_txt)
                            };
                            add_word_arc(
                                lattice,
                                start_pos,
                                WordArc {
                                    end: sa.end,
                                    next_pos: sa.next_pos,
                                    word_id: bigram_word_id(hit.word_id, next_depth, hit.pen),
                                    text: hit.text,
                                    preedit: pre.clone(),
                                    canonical_code: code,
                                    unigram: hit.uni,
                                    extra_cost: f.cost + sa.cost + hit.pen + partial_extra,
                                    syl_count: next_depth,
                                    edits: next_edits,
                                    ..Default::default()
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
                let next_exact = f.exact_full && sa.kind == ArcKind::Exact;
                let next_cost = f.cost + sa.cost;

                let (pstart, pcount) = dict.postings_range(next_target);
                let cap = if corrections_only {
                    6
                } else if next_depth == 1 {
                    MAX_SINGLE_POSTINGS
                } else {
                    MAX_MULTI_POSTINGS
                };
                for i in 0..pcount.min(cap) {
                    let packed = dict.posting_at(pstart + i);
                    let wid = posting_word_id(packed);
                    let text = dict.word_text(wid);
                    if next_erhua_mask != 0
                        && !text.chars().enumerate().all(|(ci, ch)| {
                            ci >= 8 || (next_erhua_mask & (1u8 << ci)) == 0 || ch == '儿'
                        })
                    {
                        continue;
                    }
                    let uni = dict.word_unigram(wid);
                    let rpen = posting_reading_penalty(packed);
                    let archaic_extra = if next_depth == 1
                        && rpen >= ARCHAIC_SINGLE_READING_THRESHOLD
                        && !is_exempt_colloquial_single_reading(&text, syl_txt)
                    {
                        rpen * ARCHAIC_SINGLE_READING_EXTRA_MULT
                    } else {
                        0.0
                    };
                    add_word_arc(
                        lattice,
                        start_pos,
                        WordArc {
                            end: sa.end,
                            next_pos: sa.next_pos,
                            word_id: bigram_word_id(wid, next_depth, rpen),
                            text,
                            preedit: next_pre.clone(),
                            canonical_code: next_code.clone(),
                            unigram: uni,
                            extra_cost: next_cost + rpen + archaic_extra,
                            syl_count: next_depth,
                            edits: next_edits,
                            exact_full: next_exact,
                            ..Default::default()
                        },
                    );
                }
                if start_pos == start0 && prev_word_id.is_some() && pcount > cap {
                    let scan_end = pcount.min(cap + 32);
                    let mut added_bg = 0usize;
                    for i in cap..scan_end {
                        if added_bg >= 4 {
                            break;
                        }
                        let packed = dict.posting_at(pstart + i);
                        let wid = posting_word_id(packed);
                        let text = dict.word_text(wid);
                        if next_erhua_mask != 0
                            && !text.chars().enumerate().all(|(ci, ch)| {
                                ci >= 8 || (next_erhua_mask & (1u8 << ci)) == 0 || ch == '儿'
                            })
                        {
                            continue;
                        }
                        let rpen = posting_reading_penalty(packed);
                        let Some(bg_wid) = bigram_word_id(wid, next_depth, rpen) else {
                            continue;
                        };
                        let uni = dict.word_unigram(wid);
                        if self.context_bigram_bonus(prev_word_id, Some(bg_wid), uni) <= 0.0 {
                            continue;
                        }
                        let archaic_extra = if next_depth == 1
                            && rpen >= ARCHAIC_SINGLE_READING_THRESHOLD
                            && !is_exempt_colloquial_single_reading(&text, syl_txt)
                        {
                            rpen * ARCHAIC_SINGLE_READING_EXTRA_MULT
                        } else {
                            0.0
                        };
                        add_word_arc(
                            lattice,
                            start_pos,
                            WordArc {
                                end: sa.end,
                                next_pos: sa.next_pos,
                                word_id: Some(bg_wid),
                                text,
                                preedit: next_pre.clone(),
                                canonical_code: next_code.clone(),
                                unigram: uni,
                                extra_cost: next_cost + rpen + archaic_extra,
                                syl_count: next_depth,
                                edits: next_edits,
                                exact_full: next_exact,
                                ..Default::default()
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
                        erhua_mask: next_erhua_mask,
                        preedit: next_pre,
                        code: next_code,
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_user_store_arcs(
        &self,
        dict: &PinyinDict,
        input: &str,
        syl_dag: &[Vec<SylArc>],
        store: &UserStore,
        start0: usize,
        start_pos: usize,
        allow_slips: bool,
        max_word_edits: u8,
        lattice: &mut [Vec<WordArc>],
    ) {
        let n = input.len();
        struct UserFrame {
            pos: usize,
            trie_target: Option<u32>,
            depth: u8,
            edits: u8,
            cost: f32,
            min_syl_uni: f32,
            exact_full: bool,
            erhua_mask: u32,
            preedit: String,
            code: String,
        }
        let mut ustack = vec![UserFrame {
            pos: start_pos,
            trie_target: Some(0),
            depth: 0,
            edits: 0,
            cost: 0.0,
            min_syl_uni: 0.0,
            exact_full: true,
            erhua_mask: 0,
            preedit: String::new(),
            code: String::new(),
        }];
        while let Some(uf) = ustack.pop() {
            if uf.pos >= n || uf.depth >= 32 {
                continue;
            }
            for sa in &syl_dag[uf.pos] {
                if sa.kind != ArcKind::Exact
                    && sa.kind != ArcKind::Fuzzy
                    && !(sa.kind == ArcKind::Erhua && uf.depth >= 1)
                    && !(allow_slips
                        && sa.kind == ArcKind::Slip
                        && uf.edits.saturating_add(sa.edits) <= max_word_edits)
                {
                    continue;
                }
                let next_edits = uf.edits.saturating_add(sa.edits);
                let next_erhua_mask = if sa.kind == ArcKind::Erhua {
                    uf.erhua_mask | (1u32 << uf.depth)
                } else {
                    uf.erhua_mask
                };
                let syl_txt = dict.syllable_text(sa.syl_id);
                let next_code = if uf.code.is_empty() {
                    syl_txt.to_owned()
                } else {
                    format!("{} {}", uf.code, syl_txt)
                };
                if !store.has_code_prefix(&next_code) {
                    continue;
                }
                let next_trie = uf
                    .trie_target
                    .filter(|&t| (t & TRIE_LEAF_BIT) == 0)
                    .and_then(|t| dict.trie_step(t, sa.syl_id));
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
                let next_exact = uf.exact_full && sa.kind == ArcKind::Exact;
                let is_full_span = start_pos == start0 && sa.next_pos as usize == n;
                for (mi, um) in store.lookup_exact(&next_code).iter().enumerate() {
                    if next_erhua_mask != 0
                        && !um.text.chars().enumerate().all(|(ci, ch)| {
                            ci >= 32 || (next_erhua_mask & (1u32 << ci)) == 0 || ch == '儿'
                        })
                    {
                        continue;
                    }
                    let rank_tie = -(mi as f32) * 0.01;
                    let mut dict_wid = None;
                    let mut dict_uni = 0.0f32;
                    let mut in_dict = false;
                    if let Some(nt) = next_trie {
                        let (pstart, pcount) = dict.postings_range(nt);
                        for i in 0..pcount {
                            let packed = dict.posting_at(pstart + i);
                            let wid = posting_word_id(packed);
                            if dict.word_text(wid) == um.text {
                                let rpen = posting_reading_penalty(packed);
                                dict_uni = dict.word_unigram(wid) - rpen;
                                dict_wid = bigram_word_id(wid, next_depth, rpen);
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
                    add_word_arc(
                        lattice,
                        start_pos,
                        WordArc {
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
                            learned: um.learned,
                            my_word: um.my_word,
                            exact_full: next_exact,
                            ..Default::default()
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
                        erhua_mask: next_erhua_mask,
                        preedit: next_pre,
                        code: next_code,
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_abbr_arcs(
        &self,
        dict: &PinyinDict,
        input: &str,
        syl_dag: &[Vec<SylArc>],
        store: Option<&UserStore>,
        inside_exact_syl: &[bool],
        start0: usize,
        start_pos: usize,
        is_common_single_syl: bool,
        has_full_exact_path: bool,
        wide_mixed_abbr: bool,
        lattice: &mut [Vec<WordArc>],
    ) {
        let n = input.len();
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
                if sa.kind != ArcKind::Initial {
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

                // Never split a sub-span exact 2-letter syllable (`ne`, `ka`, `fa`, `he`, `ha`,
                // `me`, `wo`, `ge`) into a 2-char initial abbreviation inside a longer input, and
                // never emit 2-letter abbr arcs inside multi-syllable exact parses.
                let is_subspan = start_pos > start0 || nxt_pos < n;
                let skip_subspan_abbr = nxt_len == 2
                    && is_subspan
                    && ((has_full_exact_path && !is_common_single_syl)
                        || ({
                            let pair = &input[start_pos..sa.end as usize];
                            !pair.contains('\'') && dict.find_syllable(pair) != 0
                        }));

                if nxt_len >= 2 && !skip_subspan_abbr {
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
                        let split_extra = if start_pos > start0 && inside_exact_syl[start_pos] {
                            MID_ABBR_SPLIT_EXTRA
                        } else {
                            0.0
                        };
                        let base_abbr_cost = if nxt_len >= 3 {
                            2.0
                        } else if wide_mixed_abbr && split_extra == 0.0 {
                            2.2
                        } else {
                            ABBR_PENALTY
                        };
                        let abbr_cost = base_abbr_cost + split_extra;
                        let abbr_cap = if wide_mixed_abbr && split_extra == 0.0 {
                            28
                        } else {
                            6
                        };
                        for i in 0..acount.min(abbr_cap) {
                            let wid = dict.abbr_word_at(astart + i);
                            add_word_arc(
                                lattice,
                                start_pos,
                                WordArc {
                                    end: sa.end,
                                    next_pos: sa.next_pos,
                                    word_id: Some(wid),
                                    text: dict.word_text(wid),
                                    preedit: nxt_pre.clone(),
                                    canonical_code: nxt_pre.clone(),
                                    unigram: dict.word_unigram(wid),
                                    extra_cost: abbr_cost,
                                    syl_count: nxt_len,
                                    is_abbr: true,
                                    ..Default::default()
                                },
                            );
                        }
                        if let Some(store) = store {
                            if start_pos == start0 && sa.next_pos as usize == n {
                                for (mi, um) in store.lookup_abbr(key).iter().enumerate() {
                                    let rank_tie = -(mi as f32) * 0.01;
                                    let (unigram, extra_cost, user_bonus, learned) =
                                        if is_common_single_syl && !um.my_word {
                                            let bonus = if um.learned {
                                                SUB_SPAN_LEARNED_BASE
                                            } else {
                                                SUB_SPAN_USER_WORD_BONUS
                                            } + rank_tie;
                                            (-11.0, abbr_cost, bonus, false)
                                        } else {
                                            let bonus = if um.my_word {
                                                MY_WORD_BONUS
                                            } else if um.learned {
                                                LEARNED_BONUS
                                            } else {
                                                USER_WORD_BONUS
                                            } + rank_tie;
                                            (-2.0, 0.2, bonus, um.learned)
                                        };
                                    add_word_arc(
                                        lattice,
                                        start_pos,
                                        WordArc {
                                            end: sa.end,
                                            next_pos: sa.next_pos,
                                            text: um.text.clone(),
                                            preedit: nxt_pre.clone(),
                                            canonical_code: um.code.clone(),
                                            unigram,
                                            extra_cost,
                                            user_bonus,
                                            syl_count: nxt_len,
                                            learned,
                                            my_word: um.my_word,
                                            is_abbr: true,
                                            ..Default::default()
                                        },
                                    );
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

    fn add_fallback_and_passthrough_arcs(
        dict: &PinyinDict,
        input: &str,
        syl_dag: &[Vec<SylArc>],
        start_pos: usize,
        lattice: &mut [Vec<WordArc>],
    ) {
        if lattice[start_pos].is_empty() {
            for sa in &syl_dag[start_pos] {
                if sa.kind != ArcKind::Initial {
                    continue;
                }
                let raw_span = &input[sa.start as usize..sa.end as usize];
                let (lo, hi) = dict.syllable_prefix_range(raw_span);
                if lo <= hi {
                    let mut best: Option<(f32, u32, u16)> = None;
                    dict.trie_range(0, lo, hi, |sid, tgt| {
                        let (pstart, pcount) = dict.postings_range(tgt);
                        if pcount > 0 {
                            let packed = dict.posting_at(pstart);
                            let wid = posting_word_id(packed);
                            let eff = dict.word_unigram(wid) - posting_reading_penalty(packed);
                            if best.is_none_or(|(b_eff, _, _)| eff > b_eff) {
                                best = Some((eff, wid, sid));
                            }
                        }
                    });
                    if let Some((best_eff, best_wid, best_sid)) = best {
                        add_word_arc(
                            lattice,
                            start_pos,
                            WordArc {
                                end: sa.end,
                                next_pos: sa.next_pos,
                                word_id: Some(best_wid),
                                text: dict.word_text(best_wid),
                                preedit: raw_span.to_owned(),
                                canonical_code: dict.syllable_text(best_sid).to_owned(),
                                unigram: best_eff,
                                extra_cost: 7.5,
                                syl_count: 1,
                                ..Default::default()
                            },
                        );
                    }
                }
            }
        }

        // Guaranteed full-span coverage: raw ASCII passthrough.
        if lattice[start_pos].is_empty() {
            let bytes = input.as_bytes();
            let end = (start_pos + 1) as u16;
            let next_p = skip_quotes(bytes, start_pos + 1) as u16;
            let ch = (bytes[start_pos] as char).to_string();
            add_word_arc(
                lattice,
                start_pos,
                WordArc {
                    end,
                    next_pos: next_p,
                    text: ch.clone(),
                    preedit: ch.clone(),
                    canonical_code: ch,
                    unigram: -15.0,
                    extra_cost: PASSTHROUGH_PENALTY,
                    syl_count: 1,
                    has_passthrough: true,
                    ..Default::default()
                },
            );
        }
    }

    fn add_custom_and_latin_arcs(
        dict: &PinyinDict,
        store: Option<&UserStore>,
        compact: &str,
        start0: usize,
        n: usize,
        lattice: &mut [Vec<WordArc>],
    ) {
        if let Some(store) = store {
            for (mi, um) in store.lookup_custom_code(compact).iter().enumerate() {
                let rank_tie = -(mi as f32) * 0.01;
                let bonus = if um.my_word {
                    MY_WORD_BONUS
                } else {
                    USER_WORD_BONUS
                } + rank_tie;
                add_word_arc(
                    lattice,
                    start0,
                    WordArc {
                        end: n as u16,
                        next_pos: n as u16,
                        text: um.text.clone(),
                        preedit: compact.to_owned(),
                        canonical_code: um.code.clone(),
                        unigram: -2.0,
                        user_bonus: bonus,
                        syl_count: 1,
                        learned: um.learned,
                        my_word: um.my_word,
                        exact_full: true,
                        ..Default::default()
                    },
                );
            }
        }
        for lm in dict.lookup_latin(compact) {
            if lm.kind == 2 {
                add_word_arc(
                    lattice,
                    start0,
                    WordArc {
                        end: n as u16,
                        next_pos: n as u16,
                        text: lm.text.to_owned(),
                        preedit: compact.to_owned(),
                        canonical_code: compact.to_owned(),
                        unigram: lm.score,
                        user_bonus: 6.0,
                        syl_count: 1,
                        exact_full: true,
                        ..Default::default()
                    },
                );
            } else if lm.kind == 1 && lm.score >= CURATED_LATN_MIN_SCORE {
                let has_han = lm.text.chars().any(is_han);
                add_word_arc(
                    lattice,
                    start0,
                    WordArc {
                        end: n as u16,
                        next_pos: n as u16,
                        text: lm.text.to_owned(),
                        preedit: compact.to_owned(),
                        unigram: lm.score,
                        extra_cost: if has_han {
                            CN_EN_HYBRID_COST
                        } else {
                            CN_EN_ASCII_COST
                        },
                        syl_count: 1,
                        is_latin: true,
                        ..Default::default()
                    },
                );
            }
        }
    }

    fn add_ge_split_arcs(
        dict: &PinyinDict,
        input: &str,
        syl_dag: &[Vec<SylArc>],
        start0: usize,
        n: usize,
        lattice: &mut [Vec<WordArc>],
    ) {
        let ge_id = dict.find_syllable("ge");
        if ge_id == 0 {
            return;
        }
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
                if sa.kind != ArcKind::Exact {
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
        let mut best_splits: HashMap<String, WordArc> = HashMap::new();
        for seq in &full34 {
            if seq.sids.len() < 3 || seq.sids[1] != ge_id {
                continue;
            }
            let mut target = 0u32;
            let mut ok = true;
            for (j, &sid) in seq.sids.iter().enumerate() {
                if j == 1 {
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
                if !is_separable_vo(&base_text) {
                    continue;
                }
                let mut chars = base_text.chars();
                let Some(first_ch) = chars.next() else {
                    continue;
                };
                let mut split_text = String::with_capacity(base_text.len() + 3);
                split_text.push(first_ch);
                split_text.push('个');
                split_text.extend(chars);
                let code: String = seq
                    .sids
                    .iter()
                    .map(|&sid| dict.syllable_text(sid))
                    .collect::<Vec<_>>()
                    .join(" ");
                let arc = WordArc {
                    end: n as u16,
                    next_pos: n as u16,
                    text: split_text.clone(),
                    preedit: seq.preedit.clone(),
                    canonical_code: code,
                    unigram: dict.word_unigram(wid),
                    extra_cost: posting_reading_penalty(packed) + 0.85,
                    syl_count: seq.sids.len() as u8,
                    exact_full: true,
                    ..Default::default()
                };
                match best_splits.get_mut(&split_text) {
                    Some(existing) if arc.effective_score() > existing.effective_score() => {
                        *existing = arc;
                    }
                    None => {
                        best_splits.insert(split_text, arc);
                    }
                    _ => {}
                }
            }
        }
        let mut ranked: Vec<WordArc> = best_splits.into_values().collect();
        ranked.sort_by(|a, b| {
            desc_f32(a.effective_score(), b.effective_score()).then_with(|| a.text.cmp(&b.text))
        });
        for arc in ranked.into_iter().take(2) {
            add_word_arc(lattice, start0, arc);
        }
    }
}
