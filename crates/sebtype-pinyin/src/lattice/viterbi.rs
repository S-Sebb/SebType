//! Forward Viterbi beam search and bounded backward A* N-best path extraction.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};

use super::types::{
    desc_f32, skip_quotes, DecodedCandidate, WordArc, BACKOFF_PENALTY, BEAM_WIDTH,
    SINGLE_CHAR_BACKOFF_PENALTY, WORD_PENALTY,
};
use super::PinyinLattice;

#[derive(Clone, Copy)]
struct BackLink {
    prev_pos: usize,
    prev_state_idx: usize,
    arc_idx: usize,
}

#[derive(Clone, Copy)]
struct State {
    score: f32,
    prev_word_id: Option<u32>,
    back: Option<BackLink>,
    edits: u8,
    prev_syl_count: u8,
}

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

impl PinyinLattice {
    /// Runs forward Viterbi beam search followed by bounded backward A* to extract up to `k_best`
    /// unique full-span candidates.
    ///
    /// - `max_edits`: `Some(limit)` caps total slip edits along any path; `None` allows unlimited edits.
    /// - `require_edit`: when `true`, only paths with at least one slip edit are returned.
    pub(super) fn run_viterbi_n_best(
        &self,
        input: &str,
        arcs: &[Vec<WordArc>],
        k_best: usize,
        max_edits: Option<u8>,
        require_edit: bool,
        prev_word_id: Option<u32>,
    ) -> Vec<DecodedCandidate> {
        self.run_viterbi_n_best_with_zero_score(
            input,
            arcs,
            k_best,
            max_edits,
            require_edit,
            prev_word_id,
        )
        .0
    }

    /// Same as [`Self::run_viterbi_n_best`], also returning the best 0-edit full-span score in
    /// `dp[n]` (if any) so callers can guard correction margins against clean exact parses.
    pub(super) fn run_viterbi_n_best_with_zero_score(
        &self,
        input: &str,
        arcs: &[Vec<WordArc>],
        k_best: usize,
        max_edits: Option<u8>,
        require_edit: bool,
        prev_word_id: Option<u32>,
    ) -> (Vec<DecodedCandidate>, Option<f32>) {
        let beam_cap = if max_edits.is_none() {
            8
        } else if require_edit && max_edits.is_some_and(|m| m >= 3) {
            16
        } else {
            BEAM_WIDTH
        };
        let max_expansions = (input.len() * 16).clamp(256, 1024);
        self.run_viterbi_n_best_inner(
            input,
            arcs,
            k_best,
            max_edits,
            require_edit,
            prev_word_id,
            beam_cap,
            max_expansions,
            false,
        )
    }

    /// Deep-recall Viterbi + bounded A* search with wider beam & expansion budget (Tier 5 only).
    pub(super) fn run_viterbi_n_best_wide(
        &self,
        input: &str,
        arcs: &[Vec<WordArc>],
        k_best: usize,
        prev_word_id: Option<u32>,
    ) -> Vec<DecodedCandidate> {
        self.run_viterbi_n_best_inner(
            input,
            arcs,
            k_best,
            Some(0),
            false,
            prev_word_id,
            36,
            6144,
            true,
        )
        .0
    }

    #[allow(clippy::too_many_arguments)]
    fn run_viterbi_n_best_inner(
        &self,
        input: &str,
        arcs: &[Vec<WordArc>],
        k_best: usize,
        max_edits: Option<u8>,
        require_edit: bool,
        prev_word_id: Option<u32>,
        beam_cap: usize,
        max_expansions: usize,
        deep_recall: bool,
    ) -> (Vec<DecodedCandidate>, Option<f32>) {
        let bytes = input.as_bytes();
        let n = bytes.len();
        let start0 = skip_quotes(bytes, 0);
        let Some(dict) = self.dict() else {
            return (Vec::new(), None);
        };

        let mut dp: Vec<Vec<State>> = vec![Vec::new(); n + 1];
        dp[start0].push(State {
            score: 0.0,
            prev_word_id,
            back: None,
            edits: 0,
            prev_syl_count: 0,
        });

        let word_pen = if deep_recall { 0.45 } else { WORD_PENALTY };
        let backoff_pen = if deep_recall { 0.7 } else { BACKOFF_PENALTY };
        let single_backoff_pen = if deep_recall {
            0.35
        } else {
            SINGLE_CHAR_BACKOFF_PENALTY
        };
        let arc_transition_score = |st: &State, arc: &WordArc| -> f32 {
            let mut lm = arc.unigram;
            let mut backed_off = false;
            if st.back.is_some() {
                if let (Some(pwid), Some(awid)) = (st.prev_word_id, arc.word_id) {
                    if let Some(bg) = dict.bigram_log_prob(pwid, awid) {
                        lm = bg;
                    } else {
                        lm = arc.unigram - backoff_pen;
                        backed_off = true;
                    }
                } else {
                    lm = arc.unigram - backoff_pen;
                    backed_off = true;
                }
            } else if let (Some(pwid), Some(awid)) = (st.prev_word_id, arc.word_id) {
                lm += self.context_bigram_bonus(Some(pwid), Some(awid), arc.unigram);
            }
            if backed_off && st.prev_syl_count == 1 && arc.syl_count == 1 {
                lm -= single_backoff_pen;
            }
            lm - word_pen - arc.extra_cost + arc.user_bonus
        };

        for pos in start0..n {
            if dp[pos].is_empty() {
                continue;
            }
            if dp[pos].len() > beam_cap {
                dp[pos].sort_by(|a, b| desc_f32(a.score, b.score));
                let mut pruned: Vec<State> = Vec::with_capacity(beam_cap);
                let has_edited = require_edit && dp[pos].iter().any(|s| s.edits > 0);
                let max_zero = if has_edited {
                    beam_cap.saturating_sub(4)
                } else {
                    beam_cap
                };
                let mut zero_count = 0usize;
                for &s in &dp[pos] {
                    if s.edits == 0 && zero_count >= max_zero {
                        continue;
                    }
                    let dup = pruned.iter().any(|p| {
                        p.prev_word_id == s.prev_word_id
                            && (p.prev_word_id.is_some()
                                || (p.prev_syl_count == 1) == (s.prev_syl_count == 1))
                            && (max_edits.is_none() || p.edits == s.edits)
                    });
                    if !dup {
                        if s.edits == 0 {
                            zero_count += 1;
                        }
                        pruned.push(s);
                        if pruned.len() >= beam_cap {
                            break;
                        }
                    }
                }
                if pruned.len() < beam_cap && has_edited {
                    for &s in &dp[pos] {
                        if s.edits != 0 {
                            continue;
                        }
                        let dup = pruned.iter().any(|p| {
                            p.prev_word_id == s.prev_word_id
                                && (p.prev_word_id.is_some()
                                    || (p.prev_syl_count == 1) == (s.prev_syl_count == 1))
                                && (max_edits.is_none() || p.edits == s.edits)
                        });
                        if !dup {
                            pruned.push(s);
                            if pruned.len() >= beam_cap {
                                break;
                            }
                        }
                    }
                }
                dp[pos] = pruned;
            }

            let cur_len = dp[pos].len();
            for si in 0..cur_len {
                let st = dp[pos][si];
                for (ai, arc) in arcs[pos].iter().enumerate() {
                    if let Some(limit) = max_edits {
                        if (st.edits as u16 + arc.edits as u16) > limit as u16 {
                            continue;
                        }
                    }
                    let next_score = st.score + arc_transition_score(&st, arc);
                    dp[arc.next_pos as usize].push(State {
                        score: next_score,
                        prev_word_id: arc.word_id,
                        back: Some(BackLink {
                            prev_pos: pos,
                            prev_state_idx: si,
                            arc_idx: ai,
                        }),
                        edits: st.edits.saturating_add(arc.edits),
                        prev_syl_count: arc.syl_count,
                    });
                }
            }
        }

        if dp[n].is_empty() {
            return (Vec::new(), None);
        }
        dp[n].sort_by(|a, b| desc_f32(a.score, b.score));
        let best_zero_score = dp[n].iter().find(|s| s.edits == 0).map(|s| s.score);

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
            let mut p_wid: Option<u32> = None;
            let mut p_syl_count = 0u8;
            let total = rev_arcs.len();
            for (step, &(pos, ai)) in rev_arcs.iter().rev().enumerate() {
                let a = &arcs[pos][ai];
                let has_bg = matches!((p_wid, a.word_id), (Some(pw), Some(aw)) if dict.bigram_log_prob(pw, aw).is_some());
                if p_syl_count == 1 && a.syl_count == 1 && !has_bg {
                    cand.has_single_char_backoff = true;
                }
                if total >= 2 && step + 1 == total {
                    if a.syl_count == 1 && !has_bg {
                        cand.backed_off_tail_char_id = a.word_id.unwrap_or(u32::MAX);
                    }
                    if a.syl_count >= 2 && p_syl_count == 1 {
                        if let Some(wid) = a.word_id {
                            cand.single_prev_tail_word_id = wid;
                        }
                    }
                }
                p_wid = a.word_id;
                p_syl_count = a.syl_count;
                if step == 0 {
                    cand.first_word_bytes = a.text.len().min(255) as u8;
                    cand.first_word_syls = a.syl_count;
                } else if step == 1 {
                    cand.second_word_syls = a.syl_count;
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

        // 1. Direct forward Viterbi paths.
        let forward_cap = k_best.min(16);
        let reconstruct_direct =
            |i: usize, results: &mut Vec<DecodedCandidate>, seen_texts: &mut HashSet<String>| {
                if require_edit && dp[n][i].edits == 0 {
                    return;
                }
                let mut rev: Vec<(usize, usize)> = Vec::new();
                let mut pos = n;
                let mut si = i;
                while pos > start0 {
                    let Some(link) = dp[pos][si].back else {
                        rev.clear();
                        break;
                    };
                    rev.push((link.prev_pos, link.arc_idx));
                    pos = link.prev_pos;
                    si = link.prev_state_idx;
                }
                if pos == start0 && !rev.is_empty() {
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

        // 2. Bounded backward A* N-Best search.
        if results.len() < k_best {
            let mut pq: BinaryHeap<BackNode> = BinaryHeap::new();
            let mut next_order = 0u64;
            let mut seeded_term_arcs: HashSet<u64> = HashSet::new();
            let max_seeds = (k_best * 2).max(32);
            let mut seed_state = |i: usize, st: &State, cap: usize| -> bool {
                if seeded_term_arcs.len() >= cap {
                    return false;
                }
                let Some(link) = st.back else {
                    return true;
                };
                let key = ((link.prev_pos as u32 as u64) << 32) | (link.arc_idx as u32 as u64);
                if !seeded_term_arcs.insert(key) {
                    return true;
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
                seeded_term_arcs.len() < cap
            };
            if require_edit {
                let edit_cap = max_seeds / 2;
                for (i, st) in dp[n].iter().enumerate() {
                    if st.edits > 0 && !seed_state(i, st, edit_cap) {
                        break;
                    }
                }
            }
            for (i, st) in dp[n].iter().enumerate() {
                if !seed_state(i, st, max_seeds) {
                    break;
                }
            }

            let mut expansions = 0usize;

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

                let Some(link) = dp[cur.pos][cur.state_idx].back else {
                    continue;
                };
                let ppos = link.prev_pos;
                let a = &arcs[ppos][link.arc_idx];
                for (psi, pst) in dp[ppos].iter().enumerate().take(beam_cap) {
                    if let Some(limit) = max_edits {
                        if (pst.edits as u16 + a.edits as u16 + cur.suffix_edits as u16)
                            > limit as u16
                        {
                            continue;
                        }
                    }
                    let step_score = arc_transition_score(pst, a);
                    let new_suffix = cur.suffix_score + step_score;
                    let new_f = pst.score + new_suffix;
                    let mut rev = cur.rev_arcs.clone();
                    rev.push((ppos, link.arc_idx));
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
        (results, best_zero_score)
    }
}
