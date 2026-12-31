//! 9-key (T9 / 九宫格) Pinyin lattice decoder entry point and deep enumeration.

mod segment;
mod sidebar;

pub(super) use segment::is_separable_vo;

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
    input_len: usize,
    ge_split_texts: &[String],
    emitted_single_char_prefix: &mut bool,
    mut c: DecodedCandidate,
) {
    let cp_len = utf8_cp_count(&c.text);
    let is_prefix = c.raw_end < input_len;
    if *emitted_single_char_prefix && cp_len > 1 {
        return;
    }
    if !c.learned && ge_split_texts.iter().any(|t| t == &c.text) {
        c.sentence = true;
    }
    let before = out.len();
    push_unique(out, seen, max_cands, c);
    if out.len() > before && is_prefix && cp_len == 1 {
        *emitted_single_char_prefix = true;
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
        if active_input.is_empty()
            || active_input.len() > u16::MAX as usize
            || !active_input.is_ascii()
            || max_candidates <= 0
        {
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
        let mut emitted_single_char_prefix = false;

        // 1. Pin exact full-span learned / My words at rank 0 unless preceding context bigram
        //    strongly favors a competing exact full-span parse of a different syllable count.
        let mut deferred_learned: Vec<DecodedCandidate> = Vec::new();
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
                let cand = DecodedCandidate {
                    text: a.text.clone(),
                    preedit: a.preedit.clone(),
                    canonical_code: a.canonical_code.clone(),
                    raw_end: n,
                    score: a.unigram + a.user_bonus,
                    learned: true,
                    exact_full: a.exact_full,
                    ..Default::default()
                };
                if prev_wid.is_some() && !a.my_word && a.exact_full {
                    let a_dict_uni = a.word_id.map_or(-12.0, |wid| dict.word_unigram(wid));
                    let a_bg = a.word_id.map_or(0.0, |wid| {
                        self.context_bigram_bonus(prev_wid, Some(wid), a_dict_uni)
                    });
                    let rival_has_strong_bigram = lattice[start0].iter().any(|b| {
                        if b.next_pos as usize != n || !b.exact_full || b.syl_count == a.syl_count {
                            return false;
                        }
                        let b_dict_uni = if b.learned {
                            b.word_id.map_or(-12.0, |wid| dict.word_unigram(wid))
                        } else {
                            b.unigram
                        };
                        let b_bg = self.context_bigram_bonus(prev_wid, b.word_id, b_dict_uni);
                        (b_bg >= 1.5 && b_bg >= a_bg + 1.5)
                            || (b_bg >= 0.5 && b_bg >= a_bg + 0.5 && b_dict_uni >= a_dict_uni + 2.0)
                    });
                    if rival_has_strong_bigram {
                        deferred_learned.push(cand);
                        continue;
                    }
                }
                push_nine_key(
                    out,
                    &mut seen,
                    max_cands,
                    n,
                    &ge_split_texts,
                    &mut emitted_single_char_prefix,
                    cand,
                );
            }
        }

        let deferred_texts: HashSet<&str> =
            deferred_learned.iter().map(|c| c.text.as_str()).collect();

        // 2. Emit full-span Viterbi/A* paths BEFORE any partial prefix.
        let has_exact_single_syl = dag[start0].iter().any(|sa| {
            sa.kind == ArcKind::Exact
                && sa.next_pos as usize == n
                && self
                    .syl_best_unigram
                    .get(sa.syl_id as usize)
                    .is_some_and(|&u| u > -12.0)
        });
        let top_non_deferred = full
            .iter()
            .find(|f| !deferred_texts.contains(f.text.as_str()));
        let top_full_cp_len =
            top_non_deferred.map_or(usize::MAX, |f| utf8_cp_count(&f.text).max(1));
        let top_is_long_sent = top_non_deferred.is_some_and(|f| f.sentence) && top_full_cp_len >= 3;
        let head_full = if !top_is_long_sent && has_exact_single_syl {
            6
        } else {
            full.len()
        };
        let mut emitted_head = 0usize;
        for c in &full {
            if emitted_head >= head_full {
                break;
            }
            if deferred_texts.contains(c.text.as_str()) {
                continue;
            }
            let c_len = utf8_cp_count(&c.text);
            if top_is_long_sent && c_len > top_full_cp_len {
                continue;
            }
            if has_exact_single_syl && c_len >= 3 && !c.exact_full {
                continue;
            }
            let before = out.len();
            push_nine_key(
                out,
                &mut seen,
                max_cands,
                n,
                &ge_split_texts,
                &mut emitted_single_char_prefix,
                c.clone(),
            );
            if out.len() > before {
                emitted_head += 1;
            }
        }
        if !deferred_learned.is_empty() {
            let mut ins = 1usize.min(out.len());
            for c in deferred_learned {
                if let Some(pos) = out.iter().position(|ex| ex.text == c.text) {
                    if pos > ins {
                        let moved = out.remove(pos);
                        out.insert(ins, moved);
                        ins += 1;
                    } else if pos == ins {
                        ins += 1;
                    }
                } else if seen.insert(c.text.clone()) {
                    out.insert(ins, c);
                    ins += 1;
                    if out.len() > max_cands {
                        if let Some(removed) = out.pop() {
                            seen.remove(&removed.text);
                        }
                    }
                }
            }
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

        // 3 & 4. Unified post-head full-span pool (`full[head_full..]`, `full_arcs`, deep trie,
        //        and bounded deep abbrs) emitted cleanly BEFORE any partial prefixes, avoiding
        //        late 1-char -> 3/4-char oscillations after rare glyphs.
        if out.len() < max_cands {
            let mut rest_full: Vec<DecodedCandidate> = Vec::new();
            rest_full.extend(full.iter().skip(head_full).cloned());
            for a in lattice[start0]
                .iter()
                .filter(|a| a.next_pos as usize == n && !a.has_passthrough)
            {
                rest_full.push(a.to_candidate(n, a.effective_score()));
            }
            self.collect_nine_key_deep_full(
                dict,
                active_input,
                &dag,
                start0,
                n,
                has_exact_single_syl,
                &mut rest_full,
            );
            // Deduplicate `rest_full` keeping the highest-scored instance per surface text.
            rest_full.sort_by(|a, b| desc_f32(a.score, b.score));
            let mut pool_seen: HashSet<String> = HashSet::with_capacity(rest_full.len());
            rest_full.retain(|c| !seen.contains(&c.text) && pool_seen.insert(c.text.clone()));
            if top_is_long_sent {
                rest_full.retain(|c| utf8_cp_count(&c.text) <= top_cp_len);
            }

            if has_exact_single_syl {
                const COMMON_NINE_KEY_SINGLE_FLOOR: f32 = -11.5;
                let mut common_single: Vec<DecodedCandidate> = Vec::new();
                let mut multi_full: Vec<DecodedCandidate> = Vec::new();
                let mut rare_single: Vec<DecodedCandidate> = Vec::new();
                for c in rest_full {
                    let cp_len = utf8_cp_count(&c.text);
                    if cp_len == 1 {
                        if c.exact_full && c.score >= COMMON_NINE_KEY_SINGLE_FLOOR {
                            common_single.push(c);
                        } else {
                            rare_single.push(c);
                        }
                    } else if cp_len == 2 || c.exact_full {
                        multi_full.push(c);
                    }
                }
                common_single.sort_by(|a, b| desc_f32(a.score, b.score));
                if common_single.len() > 24 {
                    rare_single.extend(common_single.drain(24..));
                }
                multi_full.sort_by(|a, b| {
                    utf8_cp_count(&b.text)
                        .cmp(&utf8_cp_count(&a.text))
                        .then_with(|| desc_f32(a.score, b.score))
                });
                rare_single.sort_by(|a, b| desc_f32(a.score, b.score));
                for c in common_single
                    .into_iter()
                    .chain(multi_full)
                    .chain(rare_single)
                {
                    if out.len() >= max_cands {
                        break;
                    }
                    push_nine_key(
                        out,
                        &mut seen,
                        max_cands,
                        n,
                        &ge_split_texts,
                        &mut emitted_single_char_prefix,
                        c,
                    );
                }
            } else {
                rest_full.sort_by(|a, b| {
                    utf8_cp_count(&b.text)
                        .cmp(&utf8_cp_count(&a.text))
                        .then_with(|| desc_f32(a.score, b.score))
                });
                for c in rest_full {
                    if out.len() >= max_cands {
                        break;
                    }
                    push_nine_key(
                        out,
                        &mut seen,
                        max_cands,
                        n,
                        &ge_split_texts,
                        &mut emitted_single_char_prefix,
                        c,
                    );
                }
            }
        }

        // 5. Split-aligned prefix candidates, strictly ordered by character length descending
        //    (all multi-char prefixes before any 1-char prefix; zero full-span sentences after
        //    shorter prefixes).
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
            for len in (2..=max_prefix_len).rev() {
                if out.len() >= max_cands {
                    break;
                }
                for a in aligned.iter().filter(|a| utf8_cp_count(&a.text) == len) {
                    push_nine_key(
                        out,
                        &mut seen,
                        max_cands,
                        n,
                        &ge_split_texts,
                        &mut emitted_single_char_prefix,
                        a.to_candidate(a.next_pos as usize, a.effective_score()),
                    );
                }
                for a in unaligned.iter().filter(|a| utf8_cp_count(&a.text) == len) {
                    push_nine_key(
                        out,
                        &mut seen,
                        max_cands,
                        n,
                        &ge_split_texts,
                        &mut emitted_single_char_prefix,
                        a.to_candidate(a.next_pos as usize, a.effective_score()),
                    );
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
                    n,
                    &ge_split_texts,
                    &mut emitted_single_char_prefix,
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
    fn collect_nine_key_deep_full(
        &self,
        dict: &PinyinDict,
        active_input: &str,
        dag: &[Vec<SylArc>],
        start0: usize,
        n: usize,
        has_exact_single_syl: bool,
        dst: &mut Vec<DecodedCandidate>,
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
        dst.extend(deep_full);

        if n <= 6 {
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
                    if has_exact_single_syl && aw.len >= 3 {
                        continue;
                    }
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
            dst.extend(deep_abbr);
        }
    }
}
