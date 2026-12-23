//! Viterbi 1-best, backward heuristic pass, and A* N-best path search over the Japanese lattice.
//! Apache-2.0, SebType.

use std::collections::{BinaryHeap, HashMap, HashSet};

use crate::dict::{BigramSlice, CONN_INVALID_COST};
use crate::store::JaStore;

use super::{
    ends_with_kanji, AStarItem, JaCandidate, JaLattice, LatticeNode, ViterbiPath, BEAM_PER_POS,
    INF_COST,
};

impl JaLattice {
    pub(super) fn build_next_bonus_map(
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
    pub(super) fn start_edge_cost(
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
    pub(super) fn run_viterbi(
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
            prev: Option<(usize, usize)>,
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
                    inc.select_nth_unstable_by(BEAM_PER_POS, |a, b| {
                        a.best_cost.cmp(&b.best_cost)
                    });
                    inc.truncate(BEAM_PER_POS);
                }
            }

            let outs = &by_start[pos];
            for (ni, node) in outs.iter().enumerate() {
                let mut best = INF_COST;
                let mut best_prev = None;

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
                            best_prev = Some((pos, pi));
                        }
                    }
                }

                if best < INF_COST {
                    states_by_end[node.end as usize].push(State {
                        start_pos: pos as u16,
                        node_idx: ni as u16,
                        best_cost: best,
                        prev: best_prev,
                    });
                }
            }
        }

        let mut best_final = INF_COST;
        let mut best_idx = None;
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
                best_idx = Some(i);
            }
        }

        let Some(start_idx) = best_idx else {
            return res;
        };
        res.total_cost = best_final;
        let mut cursor = Some((m, start_idx));
        while let Some((cur_end, cur_idx)) = cursor {
            if cur_end == 0 {
                break;
            }
            let s = states_by_end[cur_end][cur_idx];
            res.nodes
                .push(by_start[s.start_pos as usize][s.node_idx as usize].clone());
            cursor = s.prev;
        }
        res.nodes.reverse();
        res
    }

    pub(super) fn compute_backward(
        &self,
        by_start: &[Vec<LatticeNode>],
        m: usize,
        right_lid: u16,
    ) -> Vec<Vec<i32>> {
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
    pub(super) fn run_a_star_n_best(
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
                parent_item: None,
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

            let cur_pool_idx = pool.len();
            pool.push(cur);

            let node = &by_start[cur.pos as usize][cur.node_idx as usize];
            if node.end as usize == m {
                let mut chain: Vec<&LatticeNode> = Vec::new();
                let mut p = Some(cur_pool_idx);
                while let Some(idx) = p {
                    let it = pool[idx];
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
                        parent_item: Some(cur_pool_idx),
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
}
