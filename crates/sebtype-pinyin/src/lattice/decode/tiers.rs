//! Tier 3 deep full-span enumeration and Tier 4 split-aligned prefix emission.

use std::collections::{HashMap, HashSet};

use super::PrefixPartition;
use crate::dict::{
    pack_abbr_key, posting_reading_penalty, posting_word_id, PinyinDict, TRIE_LEAF_BIT,
};
use crate::lattice::types::{
    desc_f32, expand_abbr_init, has_abbrev_token, is_exempt_colloquial_single_reading, push_unique,
    skip_quotes, utf8_cp_count, ArcKind, DecodedCandidate, SylArc, WordArc, ABBR_PENALTY,
    ARCHAIC_SINGLE_READING_EXTRA_MULT, ARCHAIC_SINGLE_READING_THRESHOLD, COMMON_SINGLE_CHAR_FLOOR,
    MAX_WORD_SYLS,
};
use crate::lattice::PinyinLattice;

impl PinyinLattice {
    /// Returns `true` when `out[0]` covers the full active span with 2+ syllables and every
    /// non-final preedit token matches a valid exact or enabled-fuzzy full syllable in `dag1`.
    pub(super) fn has_full_leading_syllables(
        active_input: &str,
        dag1: &[Vec<SylArc>],
        out: &[DecodedCandidate],
        start0: usize,
        n: usize,
    ) -> bool {
        let Some(top) = out.first() else {
            return false;
        };
        if top.raw_end != n || top.has_passthrough {
            return false;
        }
        let toks: Vec<&str> = top
            .preedit
            .split([' ', '\''])
            .filter(|t| !t.is_empty())
            .collect();
        if toks.len() < 2 {
            return false;
        }
        let bytes = active_input.as_bytes();
        let mut pos = start0;
        for &tok in &toks[..toks.len() - 1] {
            let end = pos + tok.len();
            if end > n {
                return false;
            }
            let valid_full = dag1.get(pos).is_some_and(|arcs| {
                arcs.iter().any(|sa| {
                    matches!(sa.kind, ArcKind::Exact | ArcKind::Fuzzy | ArcKind::Erhua)
                        && sa.end as usize == end
                })
            });
            if !valid_full {
                return false;
            }
            pos = skip_quotes(bytes, end);
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn partition_prefix_arcs<'a>(
        active_input: &str,
        lattice1: &'a [Vec<WordArc>],
        lattice2: &'a [Vec<WordArc>],
        out: &[DecodedCandidate],
        start0: usize,
        n: usize,
        pass2_won: bool,
        has_full_leading_syls: bool,
        is_common_single_syl: bool,
    ) -> PrefixPartition<'a> {
        let bytes = active_input.as_bytes();
        let mut aligned: Vec<&'a WordArc> = Vec::new();
        let mut unaligned: Vec<&'a WordArc> = Vec::new();
        let mut top_first_canon = String::new();
        let mut top_ends: HashSet<usize> = HashSet::new();
        let mut end_to_syl_count: HashMap<usize, u8> = HashMap::new();
        let mut pre_end_pairs: Vec<(usize, usize)> = Vec::new();

        if let Some(top) = out.first() {
            let mut cur_pos = start0;
            let mut syl_idx = 0u8;
            for tok in top.preedit.split([' ', '\'']).filter(|t| !t.is_empty()) {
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
        if let Some(top) = out
            .first()
            .filter(|t| pass2_won && t.has_slip && !t.canonical_code.is_empty())
        {
            let code_toks: Vec<&str> = top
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
        }
        let has_canon_slip_prefix = !end_to_canon_prefix.is_empty();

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
        let has_exact_multi_syl_parse = out
            .first()
            .is_some_and(|c| c.exact_full && c.raw_end == n && c.preedit.contains(' '));
        let suppress_abbr_prefixes = has_exact_multi_syl_parse
            || has_full_leading_syls
            || is_common_single_syl
            || (pass2_won && has_canon_slip_prefix);
        let top_fluent_cut_2 = out.first().and_then(|top| {
            let top_syls = pre_end_pairs.len();
            if !top.has_passthrough
                && top.sentence
                && top.raw_end == n
                && top_syls >= 4
                && top.first_word_syls == 1
                && top.second_word_syls >= 2
            {
                top.text.chars().next()
            } else {
                None
            }
        });

        for a in &lattice1[start0] {
            if a.next_pos as usize >= n || a.has_passthrough {
                continue;
            }
            if suppress_abbr_prefixes
                && (a.is_abbr || (!a.exact_full && has_abbrev_token(&a.canonical_code)))
            {
                continue;
            }
            if has_exact_multi_syl_parse
                && a.syl_count == 1
                && !a.learned
                && a.effective_score() < COMMON_SINGLE_CHAR_FLOOR
            {
                continue;
            }
            if let Some(top_first_ch) = top_fluent_cut_2 {
                if a.syl_count == 2
                    && !a.learned
                    && (!a.text.starts_with(top_first_ch) || a.effective_score() <= -12.5)
                {
                    continue;
                }
            }
            if align_all_prefixes
                || top_ends.contains(&(a.end as usize))
                || top_ends.contains(&(a.next_pos as usize))
            {
                if expected_canon_for(a).is_some_and(|exp| a.canonical_code != *exp) {
                    unaligned.push(a);
                    continue;
                }
                if !align_all_prefixes
                    && (has_exact_multi_syl_parse || has_full_leading_syls)
                    && a.syl_count > 1
                {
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

        if pass2_won
            && !lattice2.is_empty()
            && out.first().is_some_and(|t| t.has_slip)
            && !end_to_canon_prefix.is_empty()
        {
            for a in &lattice2[start0] {
                if a.next_pos as usize >= n
                    || a.has_passthrough
                    || a.edits == 0
                    || pass1_aligned_ends.contains(&a.end)
                {
                    continue;
                }
                if !top_ends.contains(&(a.end as usize))
                    && !top_ends.contains(&(a.next_pos as usize))
                {
                    continue;
                }
                if expected_canon_for(a).is_some_and(|exp| a.canonical_code == *exp) {
                    aligned.push(a);
                }
            }
        }

        let by_len_score = |a: &&WordArc, b: &&WordArc| {
            utf8_cp_count(&b.text)
                .cmp(&utf8_cp_count(&a.text))
                .then_with(|| b.end.cmp(&a.end))
                .then_with(|| desc_f32(a.effective_score(), b.effective_score()))
        };
        aligned.sort_by(by_len_score);
        unaligned.sort_by(by_len_score);

        PrefixPartition {
            aligned,
            unaligned,
            top_first_canon,
            has_canon_slip_prefix,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_deep_full(
        &self,
        dict: &PinyinDict,
        active_input: &str,
        dag1: &[Vec<SylArc>],
        dag2: &[Vec<SylArc>],
        start0: usize,
        n: usize,
        pass2_won: bool,
        prev_wid: Option<u32>,
    ) -> Vec<DecodedCandidate> {
        struct DeepFrame {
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
        let mut deep_full = Vec::new();
        let mut walk_dag = |dag: &[Vec<SylArc>], max_edits: u8, require_slip: bool| {
            let mut dstack = vec![DeepFrame {
                trie_target: 0,
                pos: start0,
                depth: 0,
                edits: 0,
                cost: 0.0,
                exact_full: true,
                erhua_mask: 0,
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
                        let text = dict.word_text(wid);
                        if f.erhua_mask != 0
                            && !text.chars().enumerate().all(|(ci, ch)| {
                                ci >= 8 || (f.erhua_mask & (1u8 << ci)) == 0 || ch == '儿'
                            })
                        {
                            continue;
                        }
                        let uni = dict.word_unigram(wid);
                        let rpen = posting_reading_penalty(packed);
                        let archaic_extra = if f.depth == 1
                            && rpen >= ARCHAIC_SINGLE_READING_THRESHOLD
                            && !is_exempt_colloquial_single_reading(&text, &f.code)
                        {
                            rpen * ARCHAIC_SINGLE_READING_EXTRA_MULT
                        } else {
                            0.0
                        };
                        let bg_wid = if f.depth == 1 && rpen > 0.5 {
                            None
                        } else {
                            Some(wid)
                        };
                        let eff = uni + self.context_bigram_bonus(prev_wid, bg_wid, uni)
                            - rpen
                            - archaic_extra
                            - f.cost;
                        deep_full.push(DecodedCandidate {
                            text,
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
                if f.pos >= n || f.depth >= MAX_WORD_SYLS || (f.trie_target & TRIE_LEAF_BIT) != 0 {
                    continue;
                }
                for sa in &dag[f.pos] {
                    if sa.kind != ArcKind::Exact
                        && sa.kind != ArcKind::Fuzzy
                        && !(sa.kind == ArcKind::Erhua && f.depth >= 1)
                        && !(max_edits > 0
                            && sa.kind == ArcKind::Slip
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
                    let next_erhua_mask = if sa.kind == ArcKind::Erhua {
                        f.erhua_mask | (1u8 << f.depth)
                    } else {
                        f.erhua_mask
                    };
                    dstack.push(DeepFrame {
                        trie_target: next_tgt,
                        pos: sa.next_pos as usize,
                        depth: f.depth + 1,
                        edits: f.edits.saturating_add(sa.edits),
                        cost: f.cost + sa.cost,
                        exact_full: f.exact_full && sa.kind == ArcKind::Exact,
                        erhua_mask: next_erhua_mask,
                        preedit: next_pre,
                        code: next_code,
                    });
                }
            }
        };
        walk_dag(dag1, 0, false);
        if pass2_won && !dag2.is_empty() {
            walk_dag(dag2, 1, true);
        }
        deep_full.sort_by(|a, b| desc_f32(a.score, b.score));
        deep_full
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_tier3_full_span(
        &self,
        dict: &PinyinDict,
        active_input: &str,
        dag1: &[Vec<SylArc>],
        dag2: &[Vec<SylArc>],
        full_arcs: &[&WordArc],
        full: &[DecodedCandidate],
        deferred_one_two: Vec<DecodedCandidate>,
        deferred_sent: Vec<DecodedCandidate>,
        start0: usize,
        n: usize,
        top_syls: usize,
        pass2_won: bool,
        has_exact_multi_syl_parse_t3: bool,
        is_common_single_syl: bool,
        pure_sentence_t3: bool,
        prev_wid: Option<u32>,
        max_cands: usize,
        out: &mut Vec<DecodedCandidate>,
        seen: &mut HashSet<String>,
    ) {
        if pure_sentence_t3 {
            for c in deferred_one_two {
                if out.len() >= max_cands {
                    break;
                }
                push_unique(out, seen, max_cands, c);
            }
            if top_syls == 3 && !full.is_empty() {
                const HEAD_PURE_SENT3_GAP: f32 = 10.0;
                for c in full {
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
                    push_unique(out, seen, max_cands, c.clone());
                }
            }
            const MAX_DEFERRED_SENT: usize = 2;
            let mut deferred_sent_emitted = 0usize;
            for c in deferred_sent {
                if deferred_sent_emitted >= MAX_DEFERRED_SENT || out.len() >= max_cands {
                    break;
                }
                let before = out.len();
                push_unique(out, seen, max_cands, c);
                if out.len() > before {
                    deferred_sent_emitted += 1;
                }
            }
        }
        if is_common_single_syl {
            // Keep all common exact/fuzzy 1-char homophones and exact 2-syllable splits grouped
            // ahead of any remaining non-exact 2-char `PartialLast` parses (`侠女`, `夏娜`,
            // `华南`), while suppressing non-exact 2-char abbreviations (`玩偶`, `第二`, `图案`)
            // and short/`-ng` `PartialLast` splits (`河南`, `监管`).
            let deep_full = self.collect_deep_full(
                dict,
                active_input,
                dag1,
                dag2,
                start0,
                n,
                pass2_won,
                prev_wid,
            );
            let mut rare_deep: Vec<DecodedCandidate> = Vec::new();
            for c in deep_full {
                if out.len() >= max_cands {
                    break;
                }
                if c.score >= COMMON_SINGLE_CHAR_FLOOR {
                    push_unique(out, seen, max_cands, c);
                } else {
                    rare_deep.push(c);
                }
            }
            for a in full_arcs {
                if out.len() >= max_cands {
                    break;
                }
                // Suppress non-exact 2-char abbreviations (`玩偶`, `第二`, `零二`, `图案`) and
                // `-ng`/short-syllable `PartialLast` splits (`监管`, `建国`, `河南`) so common
                // single-syllable 1-char homophone lists are never split in half.
                if !a.exact_full
                    && a.syl_count >= 2
                    && (a.is_abbr || n <= 3 || a.preedit.ends_with(" g"))
                {
                    continue;
                }
                push_unique(out, seen, max_cands, a.to_candidate(n, a.effective_score()));
            }
            for c in rare_deep {
                if out.len() >= max_cands {
                    break;
                }
                push_unique(out, seen, max_cands, c);
            }
            // Emit any remaining exact full-span compositional parses BEFORE Tier 4 partial
            // prefixes begin (#848/#760).
            for c in full.iter().filter(|c| c.exact_full) {
                if out.len() >= max_cands {
                    break;
                }
                push_unique(out, seen, max_cands, c.clone());
            }
            return;
        }

        let top_len = out.first().map_or(0, |c| utf8_cp_count(&c.text));
        let mut deferred_single_full: Vec<DecodedCandidate> = Vec::new();
        for a in full_arcs {
            if out.len() >= max_cands {
                break;
            }
            if has_exact_multi_syl_parse_t3
                && (a.is_abbr || (!a.exact_full && has_abbrev_token(&a.canonical_code)))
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
            if top_len >= 2 && a.is_abbr && (a.syl_count as usize) > top_len {
                continue;
            }
            let cand = a.to_candidate(n, a.effective_score());
            if top_len >= 2 && utf8_cp_count(&cand.text) == 1 {
                deferred_single_full.push(cand);
            } else {
                push_unique(out, seen, max_cands, cand);
            }
        }

        let deep_full = self.collect_deep_full(
            dict,
            active_input,
            dag1,
            dag2,
            start0,
            n,
            pass2_won,
            prev_wid,
        );
        for c in deep_full {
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
            if top_len >= 2 && utf8_cp_count(&c.text) == 1 {
                deferred_single_full.push(c);
            } else {
                push_unique(out, seen, max_cands, c);
            }
        }

        if !has_exact_multi_syl_parse_t3
            && !is_common_single_syl
            && deferred_single_full.is_empty()
            && out.len() < max_cands
        {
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
                    // Never jump above `top_len` (e.g. `zher`: 3-char `朱二人` after 2-char `这儿`).
                    if top_len >= 2 && (aw.len as usize) > top_len {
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
                    if sa.kind != ArcKind::Initial {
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
                push_unique(out, seen, max_cands, c);
            }
        }
        for c in deferred_single_full {
            if out.len() >= max_cands {
                break;
            }
            push_unique(out, seen, max_cands, c);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_tier4_prefixes(
        &self,
        dict: &PinyinDict,
        active_input: &str,
        dag1: &[Vec<SylArc>],
        dag2: &[Vec<SylArc>],
        prefixes: &PrefixPartition<'_>,
        start0: usize,
        n: usize,
        pass2_won: bool,
        has_exact_multi_syl_parse_t3: bool,
        has_full_leading_syls: bool,
        is_common_single_syl: bool,
        max_cands: usize,
        out: &mut Vec<DecodedCandidate>,
        seen: &mut HashSet<String>,
    ) {
        let skip_unaligned_multi = has_exact_multi_syl_parse_t3
            || has_full_leading_syls
            || is_common_single_syl
            || (pass2_won && prefixes.has_canon_slip_prefix);
        let max_allowed_prefix_len = if !out.is_empty() && !is_common_single_syl {
            utf8_cp_count(&out[0].text)
        } else {
            usize::MAX
        };

        let top_first_end = out
            .first()
            .and_then(|top| top.preedit.split([' ', '\'']).find(|t| !t.is_empty()))
            .map_or(start0, |tok| (start0 + tok.len()).min(n));
        let mut deep_first_syl: Vec<DecodedCandidate> = Vec::new();
        let mut deep_first_floor = COMMON_SINGLE_CHAR_FLOOR;
        if !out.is_empty() && !is_common_single_syl && out.len() < max_cands {
            if let Some(first_tok) = out[0].preedit.split([' ', '\'']).find(|t| !t.is_empty()) {
                let first_len = first_tok.len();
                if first_len > 0 && start0 + first_len < n {
                    let first_end = start0 + first_len;
                    for sa in &dag1[start0] {
                        if (sa.kind != ArcKind::Exact && sa.kind != ArcKind::Fuzzy)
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
                            let eff =
                                dict.word_unigram(wid) - posting_reading_penalty(packed) - sa.cost;
                            deep_first_syl.push(DecodedCandidate {
                                text: dict.word_text(wid),
                                preedit: raw_span.to_owned(),
                                canonical_code: syl_txt.to_owned(),
                                raw_end: sa.next_pos as usize,
                                score: eff,
                                exact_full: sa.kind == ArcKind::Exact,
                                ..Default::default()
                            });
                        }
                    }
                    if deep_first_syl.is_empty()
                        && pass2_won
                        && !dag2.is_empty()
                        && out[0].has_slip
                        && !prefixes.top_first_canon.is_empty()
                    {
                        let mut min_slip_cost = f32::INFINITY;
                        for sa in &dag2[start0] {
                            if sa.kind != ArcKind::Slip
                                || sa.end as usize != first_end
                                || sa.next_pos as usize >= n
                            {
                                continue;
                            }
                            let syl_txt = dict.syllable_text(sa.syl_id);
                            if syl_txt != prefixes.top_first_canon {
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

        let mut max_prefix_len = prefixes
            .aligned
            .iter()
            .map(|a| utf8_cp_count(&a.text))
            .max()
            .unwrap_or(1)
            .max(1);
        if !skip_unaligned_multi {
            if let Some(u_max) = prefixes
                .unaligned
                .iter()
                .map(|a| utf8_cp_count(&a.text))
                .max()
            {
                max_prefix_len = max_prefix_len.max(u_max);
            }
        }
        max_prefix_len = max_prefix_len.min(max_allowed_prefix_len);

        // Synthesize a natural 2-char compositional prefix from the top full-span sentence ONLY
        // when its word segmentation genuinely starts with two 1-syllable words not stored as a
        // single 2-char dictionary entry (e.g. `woxiangchifan` -> `我`+`想`+`吃饭` offers `我想`,
        // while `qiaokelidangao` -> `巧克力`+`蛋糕` and `aodaliyadaxue` -> `澳大利亚`+`大学` never
        // cut a multi-syllable leading word in half).
        let top_comp_prefix2: Option<DecodedCandidate> = out.first().and_then(|top| {
            if is_common_single_syl
                || !top.exact_full
                || top.raw_end != n
                || top.first_word_syls != 1
                || top.second_word_syls != 1
            {
                return None;
            }
            let mut chars = top.text.chars();
            let c0 = chars.next()?;
            let c1 = chars.next()?;
            if chars.clone().count() < 2 {
                return None;
            }
            let pre_toks: Vec<&str> = top
                .preedit
                .split([' ', '\''])
                .filter(|t| !t.is_empty())
                .collect();
            let code_toks: Vec<&str> = top
                .canonical_code
                .split(' ')
                .filter(|t| !t.is_empty())
                .collect();
            if pre_toks.len() < 4 || code_toks.len() < 4 {
                return None;
            }
            let bytes = active_input.as_bytes();
            let p1 = skip_quotes(bytes, start0 + pre_toks[0].len());
            let p2 = skip_quotes(bytes, p1 + pre_toks[1].len());
            if p2 >= n {
                return None;
            }
            let mut text = String::with_capacity(c0.len_utf8() + c1.len_utf8());
            text.push(c0);
            text.push(c1);
            Some(DecodedCandidate {
                text,
                preedit: format!("{} {}", pre_toks[0], pre_toks[1]),
                canonical_code: format!("{} {}", code_toks[0], code_toks[1]),
                raw_end: p2,
                score: top.score,
                exact_full: true,
                ..Default::default()
            })
        });
        if top_comp_prefix2.is_some() {
            max_prefix_len = max_prefix_len.max(2).min(max_allowed_prefix_len);
        }

        for len in (2..=max_prefix_len).rev() {
            if out.len() >= max_cands {
                break;
            }
            if len == 2 {
                if let Some(ref p2) = top_comp_prefix2 {
                    if !prefixes.aligned.iter().any(|a| a.text == p2.text) {
                        push_unique(out, seen, max_cands, p2.clone());
                    }
                }
            }
            for a in prefixes
                .aligned
                .iter()
                .filter(|a| utf8_cp_count(&a.text) == len)
            {
                if out.len() >= max_cands {
                    break;
                }
                push_unique(
                    out,
                    seen,
                    max_cands,
                    a.to_candidate(a.next_pos as usize, a.effective_score()),
                );
            }
            if !skip_unaligned_multi {
                for a in prefixes
                    .unaligned
                    .iter()
                    .filter(|a| utf8_cp_count(&a.text) == len)
                {
                    if out.len() >= max_cands {
                        break;
                    }
                    let mut cand = a.to_candidate(a.next_pos as usize, a.effective_score());
                    cand.has_slip = false;
                    push_unique(out, seen, max_cands, cand);
                }
            }
        }

        // 1-char prefixes: aligned, ALL aligned first-syllable deep chars (never split behind
        // unaligned shorter-syllable fallbacks), then valid unaligned 1-char fallbacks.
        for a in prefixes
            .aligned
            .iter()
            .filter(|a| utf8_cp_count(&a.text) == 1)
        {
            if out.len() >= max_cands {
                break;
            }
            push_unique(
                out,
                seen,
                max_cands,
                a.to_candidate(a.next_pos as usize, a.effective_score()),
            );
        }
        let has_full = has_exact_multi_syl_parse_t3 || has_full_leading_syls;
        for c in deep_first_syl {
            if out.len() >= max_cands {
                break;
            }
            if has_full && c.score < deep_first_floor {
                break;
            }
            push_unique(out, seen, max_cands, c);
        }
        let has_exact_at_start0 = dag1
            .get(start0)
            .is_some_and(|arcs| arcs.iter().any(|sa| sa.kind == ArcKind::Exact));
        let bytes = active_input.as_bytes();
        for a in prefixes
            .unaligned
            .iter()
            .filter(|a| utf8_cp_count(&a.text) == 1)
        {
            if out.len() >= max_cands {
                break;
            }
            if has_exact_at_start0 {
                let nxt = a.next_pos as usize;
                let rem_starts_exact = dag1.get(nxt).is_some_and(|arcs| {
                    arcs.iter().any(|sa| {
                        let nasal_interj = sa.syl_id != 0
                            && matches!(
                                dict.syllable_text(sa.syl_id),
                                "m" | "n" | "ng" | "hm" | "hng"
                            );
                        (sa.kind == ArcKind::Exact && !nasal_interj)
                            || (is_common_single_syl
                                && sa.kind == ArcKind::PartialLast
                                && !nasal_interj)
                    })
                });
                if !rem_starts_exact {
                    continue;
                }
                // Keep vowel-boundary surname splits whose remainder forms a clean exact vowel
                // syllable up to `top_first_end` (e.g. `xu|an` on `xuanlan`, `li|an` on `lianjie`)
                // after `deep_first_syl`, while still blocking `ang` splits (`ji|ang` on
                // `jiangdaoli`).
                if a.end == a.next_pos
                    && nxt < top_first_end
                    && matches!(bytes.get(nxt).copied(), Some(b'a' | b'e' | b'o'))
                {
                    let valid_vowel_tail = dag1.get(nxt).is_some_and(|arcs| {
                        arcs.iter().any(|sa| {
                            sa.kind == ArcKind::Exact
                                && sa.end as usize == top_first_end
                                && matches!(
                                    dict.syllable_text(sa.syl_id),
                                    "a" | "ai" | "an" | "ao" | "e" | "er" | "o" | "ou"
                                )
                        })
                    });
                    if !valid_vowel_tail {
                        continue;
                    }
                }
            }
            let mut cand = a.to_candidate(a.next_pos as usize, a.effective_score());
            cand.has_slip = false;
            push_unique(out, seen, max_cands, cand);
        }
    }
}
