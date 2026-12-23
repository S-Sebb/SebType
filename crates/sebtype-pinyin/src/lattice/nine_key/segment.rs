//! 9-key (T9 / 九宫格) syllable DAG parsing and word lattice construction.

use std::collections::{HashMap, VecDeque};

use crate::dict::{pack_abbr_key, posting_reading_penalty, posting_word_id, PinyinDict, TRIE_LEAF_BIT};
use crate::lattice::types::{
    desc_f32, expand_abbr_init, initial_text_of, join_preedit, nine_key_digraph_initial,
    nine_key_single_initials, skip_quotes, ArcKind, LockedSyllable, SylArc, WordArc, LEARNED_BONUS,
    MAX_NINE_KEY_ABBR_EXPANSIONS, MAX_NINE_KEY_ABBR_LOOKUPS, MAX_NINE_KEY_ARCS_PER_END,
    MAX_NINE_KEY_ARCS_PER_POS, MAX_NINE_KEY_TRIE_EXPANSIONS, MAX_NINE_KEY_USER_EXPANSIONS,
    MAX_SINGLE_POSTINGS, MAX_WORD_SYLS, MY_WORD_BONUS, NINE_KEY_ABBR2_PENALTY,
    NINE_KEY_ABBR3_PENALTY, NINE_KEY_ABBR4_PENALTY, NINE_KEY_MULTI_POSTINGS,
    NINE_KEY_SINGLE_POSTINGS, NON_VERB_START, PARTIAL_LAST_COST, PASSTHROUGH_PENALTY,
    SUB_SPAN_LEARNED_BASE, SUB_SPAN_MY_WORD_BONUS, SUB_SPAN_USER_WORD_BONUS, USER_WORD_BONUS,
};
use crate::lattice::PinyinLattice;
use crate::store::UserStore;

fn learned_outranks(a: &WordArc, b: &WordArc) -> bool {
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
}

fn add_nine_key_arc(
    lattice: &mut [Vec<WordArc>],
    pos_dedup: &mut HashMap<(u16, String), usize>,
    pos: usize,
    arc: WordArc,
) {
    let key = (arc.end, arc.text.clone());
    let vec = &mut lattice[pos];
    if let Some(&idx) = pos_dedup.get(&key) {
        let ex = &mut vec[idx];
        if (arc.learned && !ex.learned)
            || (arc.learned && ex.learned && learned_outranks(&arc, ex))
            || (!ex.learned && arc.effective_score() > ex.effective_score())
        {
            *ex = arc;
        }
        return;
    }
    pos_dedup.insert(key, vec.len());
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
    pub(super) fn parse_nine_key_syllables(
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
        let mut next_l = n;
        for p in (0..n).rev() {
            next_lock_start[p] = next_l;
            if locked_at[p].is_some() {
                next_l = p;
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
                self.parse_locked_nine_key_pos(
                    dict,
                    input,
                    pos,
                    ls,
                    next_lock_start[pos],
                    &mut dag[pos],
                );
                continue;
            }
            if inside_locked[pos] {
                continue;
            }

            let limit = n.min(next_lock_start[pos]);
            let max_len = bytes[pos..limit]
                .iter()
                .take(6)
                .take_while(|&&b| b != b'\'')
                .count();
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
                            kind: ArcKind::Exact,
                            edits: 0,
                            locked: false,
                        });
                    }
                }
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
                            kind: ArcKind::Fuzzy,
                            edits: 0,
                            locked: false,
                        });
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
                let can_split_exact = !has_exact
                    && max_len >= 2
                    && (1..max_len)
                        .any(|k| has_exact_trie_match(&sub[..k]) && has_exact_trie_match(&sub[k..]));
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
                    let skip_standalone_flag = u16::from(max_len == 1 && has_exact);
                    dag[pos].push(SylArc {
                        start: pos as u16,
                        end: n as u16,
                        next_pos: n as u16,
                        syl_id: skip_standalone_flag,
                        lo_syl: 1,
                        hi_syl: dict.syllable_count(),
                        init_id: 0,
                        cost,
                        kind: ArcKind::PartialLast,
                        edits: 0,
                        locked: false,
                    });
                }
            }

            if n <= 8 || !any_exact_at_pos {
                let end1 = (pos + 1) as u16;
                let next1 = skip_quotes(bytes, pos + 1) as u16;
                for &iid in nine_key_single_initials(bytes[pos]) {
                    dag[pos].push(SylArc {
                        start: pos as u16,
                        end: end1,
                        next_pos: next1,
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
                if n <= 8 && max_len >= 2 {
                    if let Some(dig) = nine_key_digraph_initial(bytes[pos], bytes[pos + 1]) {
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
                            kind: ArcKind::Initial,
                            edits: 0,
                            locked: false,
                        });
                    }
                }
            }
        }
        dag
    }

    fn parse_locked_nine_key_pos(
        &self,
        dict: &PinyinDict,
        input: &str,
        pos: usize,
        ls: &LockedSyllable,
        next_lock: usize,
        out: &mut Vec<SylArc>,
    ) {
        let bytes = input.as_bytes();
        let n = bytes.len();
        let start = ls.raw_start as u16;
        let end = ls.raw_end as u16;
        let next_p = ls.next_pos.min(n) as u16;
        if !ls.is_prefix && ls.syl_id != 0 {
            out.push(SylArc {
                start,
                end,
                next_pos: next_p,
                syl_id: ls.syl_id,
                lo_syl: 1,
                hi_syl: 0,
                init_id: ls.init_id,
                cost: 0.0,
                kind: ArcKind::Exact,
                edits: 0,
                locked: true,
            });
            return;
        }
        let (p_lo, p_hi) = dict.syllable_prefix_range(&ls.text);
        let min_len = ls.raw_end - ls.raw_start;
        let explicit_sep_after = ls.next_pos > ls.raw_end;
        let limit = if explicit_sep_after {
            ls.raw_end
        } else {
            n.min(next_lock)
        };
        let max_len = bytes[pos..limit]
            .iter()
            .take(6)
            .take_while(|&&b| b != b'\'')
            .count();

        let mut any_exact_match = false;
        if p_lo <= p_hi {
            for len in min_len..=max_len {
                let sub = &input[pos..pos + len];
                let e_pos = (pos + len) as u16;
                let n_pos = skip_quotes(bytes, pos + len) as u16;
                if let Some(sids) = self.nine_key_exact_map.get(sub) {
                    for &sid in sids.iter().filter(|&&sid| sid >= p_lo && sid <= p_hi) {
                        if self.syl_trie_exists[sid as usize] {
                            any_exact_match = true;
                        }
                        out.push(SylArc {
                            start,
                            end: e_pos,
                            next_pos: n_pos,
                            syl_id: sid,
                            lo_syl: 1,
                            hi_syl: 0,
                            init_id: dict.syllable(sid).init_id,
                            cost: 0.0,
                            kind: ArcKind::Exact,
                            edits: 0,
                            locked: explicit_sep_after,
                        });
                    }
                }
                if let Some(fts) = self.nine_key_fuzzy_map.get(sub) {
                    for &ft in fts
                        .iter()
                        .filter(|ft| ft.syl_id >= p_lo && ft.syl_id <= p_hi)
                        .take(4)
                    {
                        out.push(SylArc {
                            start,
                            end: e_pos,
                            next_pos: n_pos,
                            syl_id: ft.syl_id,
                            lo_syl: 1,
                            hi_syl: 0,
                            init_id: dict.syllable(ft.syl_id).init_id,
                            cost: ft.cost,
                            kind: ArcKind::Fuzzy,
                            edits: 0,
                            locked: explicit_sep_after,
                        });
                    }
                }
            }
            if pos + max_len == n && max_len >= min_len && max_len <= 5 {
                let p_cost = if any_exact_match {
                    PARTIAL_LAST_COST + 0.5
                } else {
                    PARTIAL_LAST_COST
                };
                out.push(SylArc {
                    start,
                    end: n as u16,
                    next_pos: n as u16,
                    syl_id: 0,
                    lo_syl: p_lo,
                    hi_syl: p_hi,
                    init_id: ls.init_id,
                    cost: p_cost,
                    kind: ArcKind::PartialLast,
                    edits: 0,
                    locked: false,
                });
            }
        }
        if ls.init_id != 0
            && ls.text == initial_text_of(ls.init_id)
            && (n <= 8 || explicit_sep_after || !any_exact_match)
        {
            out.push(SylArc {
                start,
                end,
                next_pos: next_p,
                syl_id: 0,
                lo_syl: 1,
                hi_syl: 0,
                init_id: ls.init_id,
                cost: 0.0,
                kind: ArcKind::Initial,
                edits: 0,
                locked: explicit_sep_after,
            });
        }
    }

    pub(super) fn build_nine_key_word_lattice(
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

        let mut pos_dedup: HashMap<(u16, String), usize> = HashMap::with_capacity(128);

        for start_pos in start0..n {
            if !reachable[start_pos] || bytes[start_pos] == b'\'' {
                continue;
            }
            pos_dedup.clear();

            self.walk_nine_key_trie(
                dict,
                input,
                syl_dag,
                start0,
                start_pos,
                unlocked_start,
                &mut lattice,
                &mut pos_dedup,
            );
            if let Some(store) = store {
                self.walk_nine_key_user(
                    dict,
                    syl_dag,
                    store,
                    start0,
                    start_pos,
                    n,
                    unlocked_start,
                    &mut lattice,
                    &mut pos_dedup,
                );
            }
            if n <= 8 {
                Self::walk_nine_key_abbr(
                    dict,
                    syl_dag,
                    store,
                    start0,
                    start_pos,
                    n,
                    &mut lattice,
                    &mut pos_dedup,
                );
            }
            Self::add_nine_key_fallback_and_prune(
                dict,
                bytes,
                syl_dag,
                start_pos,
                &mut lattice,
                &mut pos_dedup,
            );
        }

        // 6. Full-span custom My words / user words.
        if locked_syls.is_empty() {
            if let Some(store) = store {
                let trimmed = input[start0..].trim_end_matches('\'');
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
                            add_nine_key_arc(
                                &mut lattice,
                                &mut pos_dedup,
                                start0,
                                WordArc {
                                    end: n as u16,
                                    next_pos: n as u16,
                                    text: um.text.clone(),
                                    preedit: if um.code.is_empty() {
                                        trimmed.to_owned()
                                    } else {
                                        um.code.clone()
                                    },
                                    canonical_code: um.code.clone(),
                                    unigram: -2.0,
                                    user_bonus: bonus,
                                    syl_count: 1,
                                    learned: um.learned,
                                    exact_full: true,
                                    my_word: um.my_word,
                                    user_commits: um.commits,
                                    user_last_time: um.last_time,
                                    user_weight: um.weight,
                                    ..Default::default()
                                },
                            );
                        }
                    }
                }
            }
        }

        // 7. Bounded synthetic `个`-split verb-object arc.
        if (6..=20).contains(&n) {
            self.add_nine_key_ge_split_arcs(
                dict,
                syl_dag,
                start0,
                n,
                &mut lattice,
                &mut pos_dedup,
            );
        }

        lattice
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_nine_key_trie(
        &self,
        dict: &PinyinDict,
        input: &str,
        syl_dag: &[Vec<SylArc>],
        start0: usize,
        start_pos: usize,
        unlocked_start: usize,
        lattice: &mut [Vec<WordArc>],
        pos_dedup: &mut HashMap<(u16, String), usize>,
    ) {
        let n = input.len();
        struct WalkFrame {
            trie_target: u32,
            pos: usize,
            depth: u8,
            cost: f32,
            exact_full: bool,
            prev_sep: bool,
            u_syl_id: u16,
            preedit: String,
            code: String,
        }
        let mut queue = VecDeque::new();
        queue.push_back(WalkFrame {
            trie_target: 0,
            pos: start_pos,
            depth: 0,
            cost: 0.0,
            exact_full: true,
            prev_sep: false,
            u_syl_id: 0,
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
                if sa.kind == ArcKind::Initial || sa.kind == ArcKind::Slip {
                    continue;
                }
                let next_depth = f.depth + 1;
                let cur_sep = sa.locked || (sa.next_pos > sa.end);

                if sa.kind == ArcKind::PartialLast {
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
                    let (lo_syl, hi_syl) = if sa.lo_syl <= sa.hi_syl {
                        (sa.lo_syl, sa.hi_syl)
                    } else {
                        (1, n_syl)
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
                            add_nine_key_arc(
                                lattice,
                                pos_dedup,
                                start_pos,
                                WordArc {
                                    end: sa.end,
                                    next_pos: sa.next_pos,
                                    word_id: bigram_word_id(hit.word_id, next_depth, hit.pen),
                                    text: dict.word_text(hit.word_id),
                                    preedit: pre,
                                    canonical_code: code,
                                    unigram: hit.uni,
                                    extra_cost: f.cost + sa.cost + hit.pen + partial_extra,
                                    syl_count: next_depth,
                                    ends_with_sep: cur_sep,
                                    unlocked_syl_id: f.u_syl_id,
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
                let syl_txt = dict.syllable_text(sa.syl_id);
                let next_pre = join_preedit(&f.preedit, f.prev_sep, syl_txt);
                let next_code = if f.code.is_empty() {
                    syl_txt.to_owned()
                } else {
                    format!("{} {}", f.code, syl_txt)
                };
                let next_exact = f.exact_full && sa.kind == ArcKind::Exact;
                let next_cost = f.cost + sa.cost;
                let u_syl_id =
                    if sa.start as usize == unlocked_start && sa.kind == ArcKind::Exact {
                        sa.syl_id
                    } else {
                        f.u_syl_id
                    };

                let (pstart, pcount) = dict.postings_range(next_target);
                let cap = if start_pos == start0 && sa.next_pos as usize == n && next_depth == 1 {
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
                    add_nine_key_arc(
                        lattice,
                        pos_dedup,
                        start_pos,
                        WordArc {
                            end: sa.end,
                            next_pos: sa.next_pos,
                            word_id: bigram_word_id(wid, next_depth, rpen),
                            text: dict.word_text(wid),
                            preedit: next_pre.clone(),
                            canonical_code: next_code.clone(),
                            unigram: uni,
                            extra_cost: next_cost + rpen,
                            syl_count: next_depth,
                            exact_full: next_exact,
                            ends_with_sep: cur_sep,
                            unlocked_syl_id: u_syl_id,
                            ..Default::default()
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
                        preedit: next_pre,
                        code: next_code,
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_nine_key_user(
        &self,
        dict: &PinyinDict,
        syl_dag: &[Vec<SylArc>],
        store: &UserStore,
        start0: usize,
        start_pos: usize,
        n: usize,
        unlocked_start: usize,
        lattice: &mut [Vec<WordArc>],
        pos_dedup: &mut HashMap<(u16, String), usize>,
    ) {
        struct UserFrame {
            pos: usize,
            trie_target: Option<u32>,
            depth: u8,
            cost: f32,
            min_syl_uni: f32,
            exact_full: bool,
            prev_sep: bool,
            u_syl_id: u16,
            preedit: String,
            code: String,
        }
        let mut ustack = vec![UserFrame {
            pos: start_pos,
            trie_target: Some(0),
            depth: 0,
            cost: 0.0,
            min_syl_uni: 0.0,
            exact_full: true,
            prev_sep: false,
            u_syl_id: 0,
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
                if sa.kind != ArcKind::Exact && sa.kind != ArcKind::Fuzzy {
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
                let cur_sep = sa.locked || (sa.next_pos > sa.end);
                let next_pre = join_preedit(&uf.preedit, uf.prev_sep, syl_txt);
                let next_exact = uf.exact_full && sa.kind == ArcKind::Exact;
                let is_full_span = start_pos == start0 && sa.next_pos as usize == n;
                let u_syl_id =
                    if sa.start as usize == unlocked_start && sa.kind == ArcKind::Exact {
                        sa.syl_id
                    } else {
                        uf.u_syl_id
                    };
                for (mi, um) in store.lookup_exact(&next_code).iter().enumerate() {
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
                    add_nine_key_arc(
                        lattice,
                        pos_dedup,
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
                            learned: um.learned,
                            exact_full: next_exact,
                            ends_with_sep: cur_sep,
                            unlocked_syl_id: u_syl_id,
                            my_word: um.my_word,
                            user_commits: um.commits,
                            user_last_time: um.last_time,
                            user_weight: um.weight,
                            ..Default::default()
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
                        preedit: next_pre,
                        code: next_code,
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_nine_key_abbr(
        dict: &PinyinDict,
        syl_dag: &[Vec<SylArc>],
        store: Option<&UserStore>,
        start0: usize,
        start_pos: usize,
        n: usize,
        lattice: &mut [Vec<WordArc>],
        pos_dedup: &mut HashMap<(u16, String), usize>,
    ) {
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
            if a_exp >= MAX_NINE_KEY_ABBR_EXPANSIONS || a_lookups >= MAX_NINE_KEY_ABBR_LOOKUPS {
                break;
            }
            a_exp += 1;
            if af.pos >= n || af.len >= max_abbr_len {
                continue;
            }
            for sa in &syl_dag[af.pos] {
                if sa.kind != ArcKind::Initial {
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
                        let abbr_cost = match nxt_len {
                            4.. => NINE_KEY_ABBR4_PENALTY,
                            3 => NINE_KEY_ABBR3_PENALTY,
                            _ => NINE_KEY_ABBR2_PENALTY,
                        };
                        for i in 0..acount.min(6) {
                            let wid = dict.abbr_word_at(astart + i);
                            add_nine_key_arc(
                                lattice,
                                pos_dedup,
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
                                    ends_with_sep: cur_sep,
                                    ..Default::default()
                                },
                            );
                        }
                        if let Some(store) = store {
                            if start_pos == start0 && sa.next_pos as usize == n {
                                for (mi, um) in store.lookup_abbr(key).iter().enumerate() {
                                    let rank_tie = -(mi as f32) * 0.01;
                                    let bonus =
                                        if um.my_word { MY_WORD_BONUS } else { 1.5 } + rank_tie;
                                    add_nine_key_arc(
                                        lattice,
                                        pos_dedup,
                                        start_pos,
                                        WordArc {
                                            end: sa.end,
                                            next_pos: sa.next_pos,
                                            text: um.text.clone(),
                                            preedit: nxt_pre.clone(),
                                            canonical_code: um.code.clone(),
                                            unigram: -2.0,
                                            extra_cost: abbr_cost,
                                            user_bonus: bonus,
                                            syl_count: nxt_len,
                                            learned: um.my_word,
                                            ends_with_sep: cur_sep,
                                            my_word: um.my_word,
                                            user_commits: um.commits,
                                            user_last_time: um.last_time,
                                            user_weight: um.weight,
                                            ..Default::default()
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

    fn add_nine_key_fallback_and_prune(
        dict: &PinyinDict,
        bytes: &[u8],
        syl_dag: &[Vec<SylArc>],
        start_pos: usize,
        lattice: &mut [Vec<WordArc>],
        pos_dedup: &mut HashMap<(u16, String), usize>,
    ) {
        if lattice[start_pos].is_empty() {
            for sa in &syl_dag[start_pos] {
                if sa.kind != ArcKind::Initial {
                    continue;
                }
                let init_txt = initial_text_of(sa.init_id);
                let (lo, hi) = dict.syllable_prefix_range(init_txt);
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
                        add_nine_key_arc(
                            lattice,
                            pos_dedup,
                            start_pos,
                            WordArc {
                                end: sa.end,
                                next_pos: sa.next_pos,
                                word_id: Some(best_wid),
                                text: dict.word_text(best_wid),
                                preedit: init_txt.to_owned(),
                                canonical_code: dict.syllable_text(best_sid).to_owned(),
                                unigram: best_eff,
                                extra_cost: 7.5,
                                syl_count: 1,
                                ends_with_sep: sa.locked || (sa.next_pos > sa.end),
                                ..Default::default()
                            },
                        );
                    }
                }
            }
        }

        if lattice[start_pos].is_empty() {
            let end = (start_pos + 1) as u16;
            let next_p = skip_quotes(bytes, start_pos + 1) as u16;
            let ch = (bytes[start_pos] as char).to_string();
            add_nine_key_arc(
                lattice,
                pos_dedup,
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
                    ends_with_sep: next_p > end,
                    ..Default::default()
                },
            );
        }

        if lattice[start_pos].len() > MAX_NINE_KEY_ARCS_PER_POS {
            let vec = &mut lattice[start_pos];
            vec.sort_by(|a, b| {
                b.learned
                    .cmp(&a.learned)
                    .then_with(|| desc_f32(a.effective_score(), b.effective_score()))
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

    fn add_nine_key_ge_split_arcs(
        &self,
        dict: &PinyinDict,
        syl_dag: &[Vec<SylArc>],
        start0: usize,
        n: usize,
        lattice: &mut [Vec<WordArc>],
        pos_dedup: &mut HashMap<(u16, String), usize>,
    ) {
        let ge_id = dict.find_syllable("ge");
        if ge_id == 0 {
            return;
        }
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
                if sa.kind != ArcKind::Exact || !self.syl_trie_exists[sa.syl_id as usize] {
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
        if full34.is_empty() {
            return;
        }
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
                    let code: String = seq
                        .sids
                        .iter()
                        .map(|&sid| dict.syllable_text(sid))
                        .collect::<Vec<_>>()
                        .join(" ");
                    add_nine_key_arc(
                        lattice,
                        pos_dedup,
                        start0,
                        WordArc {
                            end: n as u16,
                            next_pos: n as u16,
                            text: split_text,
                            preedit: seq.preedit.clone(),
                            canonical_code: code,
                            unigram: dict.word_unigram(wid),
                            extra_cost: posting_reading_penalty(packed) + 0.35,
                            syl_count: seq.sids.len() as u8,
                            exact_full: true,
                            ..Default::default()
                        },
                    );
                }
            }
        }
    }

}
