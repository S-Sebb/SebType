//! 9-key (T9 / 九宫格) Pinyin lattice decoder entry point and deep enumeration.

mod segment;
mod sidebar;

use std::collections::{HashMap, HashSet, VecDeque};

use crate::dict::{
    pack_abbr_key, posting_reading_penalty, posting_word_id, PinyinDict, TRIE_LEAF_BIT,
};
use crate::lattice::types::{
    desc_f32, expand_abbr_init, has_abbrev_token, initial_text_of, insert_emoji_candidates,
    join_preedit, push_unique, skip_quotes, utf8_cp_count, ArcKind, DecodedCandidate,
    LockedSyllable, NineKeyDecodeResult, SylArc, WordArc, MAX_NINE_KEY_ABBR_EXPANSIONS,
    MAX_NINE_KEY_ABBR_LOOKUPS, MAX_NINE_KEY_FULL_BEST, MAX_NINE_KEY_TRIE_EXPANSIONS, MAX_WORD_SYLS,
    NINE_KEY_ABBR2_PENALTY, NINE_KEY_ABBR3_PENALTY, NINE_KEY_ABBR4_PENALTY,
};
use crate::lattice::PinyinLattice;
use crate::store::UserStore;

fn push_nine_key(
    out: &mut Vec<DecodedCandidate>,
    seen: &mut HashSet<String>,
    max_cands: usize,
    ge_split_texts: &[String],
    emitted_single_char: &mut bool,
    mut c: DecodedCandidate,
) {
    let cp_len = utf8_cp_count(&c.text);
    if *emitted_single_char && cp_len > 1 {
        return;
    }
    if !c.learned && ge_split_texts.iter().any(|t| t == &c.text) {
        c.sentence = true;
    }
    let before = out.len();
    push_unique(out, seen, max_cands, c);
    if out.len() > before && cp_len == 1 {
        *emitted_single_char = true;
    }
}

impl PinyinLattice {
    /// 9-key (T9 / 九宫格) lattice decode + ranked syllable-prefix sidebar.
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
        let prev_wid = (prev_word_id != u32::MAX).then_some(prev_word_id);

        let (unlocked_start, locked_complete_count) = match locked_syls.last() {
            Some(last) if last.is_prefix && last.next_pos == last.raw_end => {
                (last.raw_start, locked_syls.len() - 1)
            }
            Some(last) => (skip_quotes(bytes, last.next_pos.min(n)), locked_syls.len()),
            None => (start0, 0),
        };

        let dag = self.parse_nine_key_syllables(active_input, locked_syls);
        let (lattice, ge_split_texts) = self.build_nine_key_word_lattice(
            active_input,
            &dag,
            locked_syls,
            store,
            unlocked_start,
        );
        let mut full = self.run_viterbi_n_best(
            active_input,
            &lattice,
            MAX_NINE_KEY_FULL_BEST,
            Some(0),
            false,
            prev_wid,
        );
        if !ge_split_texts.is_empty() {
            for c in &mut full {
                if !c.learned && ge_split_texts.iter().any(|t| t == &c.text) {
                    c.sentence = true;
                }
            }
        }

        let out = &mut res.candidates;
        let mut seen: HashSet<String> = HashSet::new();
        let mut emitted_single_char = false;

        // 1. Pin exact full-span learned / My words at rank 0.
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
                push_nine_key(
                    out,
                    &mut seen,
                    max_cands,
                    &ge_split_texts,
                    &mut emitted_single_char,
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

        // 2. Emit full-span Viterbi/A* paths.
        let top_syls = full.first().filter(|f| f.sentence).map_or(0, |f| {
            f.preedit
                .split([' ', '\''])
                .filter(|t| !t.is_empty())
                .count()
        });
        let interleave_prefix = full.first().is_some_and(|f| f.sentence) && top_syls >= 5;
        let head_full = if interleave_prefix {
            full.len().min(4)
        } else {
            full.len()
        };
        for c in full.iter().take(head_full) {
            push_nine_key(
                out,
                &mut seen,
                max_cands,
                &ge_split_texts,
                &mut emitted_single_char,
                c.clone(),
            );
        }

        let top_leading_token = out
            .first()
            .and_then(|c| {
                c.preedit
                    .split([' ', '\''])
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

        let top_cp_len = out
            .first()
            .map_or(usize::MAX, |c| utf8_cp_count(&c.text).max(1));
        let has_exact_multi_syl_parse = out
            .first()
            .is_some_and(|c| c.exact_full && c.raw_end == n && c.preedit.contains(' '));

        // 3. Emit additional full-span word arcs (multi-char before 1-char).
        {
            let mut full_arcs: Vec<&WordArc> = lattice[start0]
                .iter()
                .filter(|a| a.next_pos as usize == n && !a.has_passthrough)
                .collect();
            full_arcs.sort_by(|a, b| {
                let a_multi = utf8_cp_count(&a.text) > 1;
                let b_multi = utf8_cp_count(&b.text) > 1;
                b_multi
                    .cmp(&a_multi)
                    .then_with(|| desc_f32(a.effective_score(), b.effective_score()))
            });
            for a in full_arcs {
                if has_exact_multi_syl_parse && !a.exact_full && has_abbrev_token(&a.canonical_code)
                {
                    continue;
                }
                push_nine_key(
                    out,
                    &mut seen,
                    max_cands,
                    &ge_split_texts,
                    &mut emitted_single_char,
                    a.to_candidate(n, a.effective_score()),
                );
            }
        }

        // 4. Bounded deep full-span trie & abbr enumeration.
        if out.len() < max_cands {
            self.emit_nine_key_deep_full(
                dict,
                active_input,
                &dag,
                start0,
                n,
                max_cands,
                top_cp_len,
                has_exact_multi_syl_parse,
                &mut emitted_single_char,
                out,
                &mut seen,
            );
        }

        // 5. Split-aligned prefix candidates, strictly ordered by character length descending
        //    (all multi-char prefixes before any 1-char prefix).
        if !out.is_empty() && out.len() < max_cands {
            let mut top_ends: HashSet<usize> = HashSet::new();
            let mut end_to_syl_count: HashMap<usize, u8> = HashMap::new();
            let mut cur_pos = start0;
            let mut syl_idx = 0u8;
            for tok in out[0].preedit.split([' ', '\'']).filter(|t| !t.is_empty()) {
                syl_idx = syl_idx.saturating_add(1);
                cur_pos += tok.len();
                if cur_pos < n {
                    top_ends.insert(cur_pos);
                    end_to_syl_count.insert(cur_pos, syl_idx);
                }
                cur_pos = skip_quotes(bytes, cur_pos);
                if cur_pos < n {
                    top_ends.insert(cur_pos);
                    end_to_syl_count.insert(cur_pos, syl_idx);
                }
            }
            let (mut aligned, mut unaligned): (Vec<&WordArc>, Vec<&WordArc>) = lattice[start0]
                .iter()
                .filter(|a| {
                    if (a.next_pos as usize) >= n || a.has_passthrough {
                        return false;
                    }
                    if has_exact_multi_syl_parse
                        && !a.exact_full
                        && (has_abbrev_token(&a.canonical_code) || self.fuzzy_mask == 0)
                    {
                        return false;
                    }
                    utf8_cp_count(&a.text) <= top_cp_len
                })
                .partition(|a| {
                    let matches_end = top_ends.contains(&(a.end as usize))
                        || top_ends.contains(&(a.next_pos as usize));
                    if !matches_end {
                        return false;
                    }
                    if a.syl_count > 1 {
                        let exp_syls = end_to_syl_count
                            .get(&(a.end as usize))
                            .or_else(|| end_to_syl_count.get(&(a.next_pos as usize)))
                            .copied()
                            .unwrap_or(0);
                        if exp_syls > 0 && a.syl_count != exp_syls {
                            return false;
                        }
                    }
                    true
                });
            let has_aligned_multi = aligned.iter().any(|a| utf8_cp_count(&a.text) >= 2);
            if has_aligned_multi {
                unaligned.retain(|a| utf8_cp_count(&a.text) < 3 || a.effective_score() >= -14.0);
            }
            let by_len_score = |a: &&WordArc, b: &&WordArc| {
                utf8_cp_count(&b.text)
                    .cmp(&utf8_cp_count(&a.text))
                    .then_with(|| b.end.cmp(&a.end))
                    .then_with(|| desc_f32(a.effective_score(), b.effective_score()))
            };
            aligned.sort_by(by_len_score);
            unaligned.sort_by(by_len_score);

            let max_prefix_len = aligned
                .iter()
                .chain(unaligned.iter())
                .map(|a| utf8_cp_count(&a.text))
                .max()
                .unwrap_or(0);
            if !emitted_single_char {
                for len in (2..=max_prefix_len).rev() {
                    if out.len() >= max_cands {
                        break;
                    }
                    for a in aligned.iter().filter(|a| utf8_cp_count(&a.text) == len) {
                        push_nine_key(
                            out,
                            &mut seen,
                            max_cands,
                            &ge_split_texts,
                            &mut emitted_single_char,
                            a.to_candidate(a.next_pos as usize, a.effective_score()),
                        );
                    }
                    for a in unaligned.iter().filter(|a| utf8_cp_count(&a.text) == len) {
                        push_nine_key(
                            out,
                            &mut seen,
                            max_cands,
                            &ge_split_texts,
                            &mut emitted_single_char,
                            a.to_candidate(a.next_pos as usize, a.effective_score()),
                        );
                    }
                }
            }
            for a in aligned
                .into_iter()
                .filter(|a| utf8_cp_count(&a.text) == 1)
                .chain(
                    unaligned
                        .into_iter()
                        .filter(|a| utf8_cp_count(&a.text) == 1),
                )
            {
                if out.len() >= max_cands {
                    break;
                }
                push_nine_key(
                    out,
                    &mut seen,
                    max_cands,
                    &ge_split_texts,
                    &mut emitted_single_char,
                    a.to_candidate(a.next_pos as usize, a.effective_score()),
                );
            }
        }

        // 6. Emoji candidates for top Han candidate.
        if include_emoji {
            insert_emoji_candidates(dict, out, &mut seen, max_cands);
        }

        res
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_nine_key_deep_full(
        &self,
        dict: &PinyinDict,
        active_input: &str,
        dag: &[Vec<SylArc>],
        start0: usize,
        n: usize,
        max_cands: usize,
        top_cp_len: usize,
        has_exact_multi_syl_parse: bool,
        emitted_single_char: &mut bool,
        out: &mut Vec<DecodedCandidate>,
        seen: &mut HashSet<String>,
    ) {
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
                if sa.kind == ArcKind::PartialLast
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
                            let eff =
                                dict.word_unigram(wid) - posting_reading_penalty(packed) - sa.cost;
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
                if sa.kind != ArcKind::Exact && sa.kind != ArcKind::Fuzzy {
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
                    exact_full: f.exact_full && sa.kind == ArcKind::Exact,
                    prev_sep: cur_sep,
                    preedit: next_pre,
                    code: next_code,
                });
            }
        }
        deep_full.sort_by(|a, b| {
            let a_multi = utf8_cp_count(&a.text) > 1;
            let b_multi = utf8_cp_count(&b.text) > 1;
            b_multi
                .cmp(&a_multi)
                .then_with(|| desc_f32(a.score, b.score))
        });
        for c in deep_full {
            if out.len() >= max_cands {
                break;
            }
            let cp_len = utf8_cp_count(&c.text);
            if *emitted_single_char && cp_len > 1 {
                continue;
            }
            let before = out.len();
            push_unique(out, seen, max_cands, c);
            if out.len() > before && cp_len == 1 {
                *emitted_single_char = true;
            }
        }

        if n <= 6 && !*emitted_single_char && !has_exact_multi_syl_parse && out.len() < max_cands {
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
                if a_exp >= MAX_NINE_KEY_ABBR_EXPANSIONS || a_look >= MAX_NINE_KEY_ABBR_LOOKUPS {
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
                        let abbr_cost = match aw.len {
                            4.. => NINE_KEY_ABBR4_PENALTY,
                            3 => NINE_KEY_ABBR3_PENALTY,
                            _ => NINE_KEY_ABBR2_PENALTY,
                        };
                        let (astart, acount) = dict.abbr_lookup_range(key);
                        for i in 0..acount {
                            let wid = dict.abbr_word_at(astart + i);
                            let txt = dict.word_text(wid);
                            if utf8_cp_count(&txt) > top_cp_len {
                                continue;
                            }
                            deep_abbr.push(DecodedCandidate {
                                text: txt,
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
                    if sa.kind != ArcKind::Initial {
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
            deep_abbr.sort_by(|a, b| {
                utf8_cp_count(&b.text)
                    .cmp(&utf8_cp_count(&a.text))
                    .then_with(|| desc_f32(a.score, b.score))
            });
            for c in deep_abbr {
                if out.len() >= max_cands {
                    break;
                }
                push_unique(out, seen, max_cands, c);
            }
        }
    }
}
