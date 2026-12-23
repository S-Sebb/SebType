//! Bunsetsu clause grouping, 1-best and N-best conversion, segment resizing, and per-segment
//! candidate enumeration for [`JaLattice`]. Apache-2.0, SebType.

use std::collections::{BinaryHeap, HashSet};

use crate::dict::{
    has_kana_text, hiragana_to_katakana, is_katakana_text, next_codepoint, to_half_width_katakana,
    BigramSlice, UserPosInfo,
};
use crate::romaji::RomajiBuffer;
use crate::store::JaStore;

use super::{
    ends_with_kanji, AStarItem, BunsetsuSegment, ConversionResult, JaCandidate, JaLattice,
    LatticeNode, PrevContext, SpanSlice, EXACT_KATA_MAX_WORD_COST, INF_COST,
};

impl JaLattice {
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
            let bnd = dict.is_none_or(|d| d.is_bunsetsu_boundary(prev.rid, next.lid));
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
        let mut best = self.run_viterbi(
            &by_start,
            sl.m,
            prev.rid,
            0,
            prev.entry_id,
            Some(&next_bonus),
            true,
        );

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

        let extract_best_stats = |lat: &[Vec<LatticeNode>],
                                  hc: &[Vec<i32>],
                                  want_chain: bool|
         -> (i32, usize, bool, Vec<LatticeNode>) {
            let mut best_cost = INF_COST;
            let mut node_count = 0usize;
            let mut any_fallback = false;
            let mut chain = Vec::new();
            let mut cur_pos = 0usize;
            let mut cur_ni: Option<usize> = None;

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
                    cur_ni = Some(ni);
                }
            }
            while let Some(ni) = cur_ni {
                let node = &lat[cur_pos][ni];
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
                let mut nxt_ni = None;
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
                        nxt_ni = Some(nj);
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
            let fragmented = m >= 3 && best_nodes * 2 >= m && best_cost > (m as i32) * 1400 + 1200;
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
                parent_item: None,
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

            let cur_pool_idx = pool.len();
            pool.push(cur);

            let node = &by_start[cur.pos as usize][cur.node_idx as usize];
            if node.end as usize == m {
                let mut chain: Vec<LatticeNode> = Vec::new();
                let mut p = Some(cur_pool_idx);
                while let Some(idx) = p {
                    let it = pool[idx];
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
                        parent_item: Some(cur_pool_idx),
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
            for cr in kata_results.into_iter().chain(other_results) {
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
}
