//! Head sentence diversity, 1+2 / 2+1 split ranking, and word-head emission.

use std::collections::{HashMap, HashSet};

use super::FullArcSummary;
use crate::dict::PinyinDict;
use crate::lattice::types::{
    desc_f32, push_unique, DecodedCandidate, WordArc, BACKOFF_PENALTY, COMMON_SINGLE_CHAR_FLOOR,
    HEAD_FULL_MULTI_WORDS, MAX_FULL_BEST, ONE_TWO_TAIL_WINDOW, SYNTHETIC_VS_WORD_MARGIN,
    WORD_OVER_SYNTHETIC_MARGIN, WORD_PENALTY,
};
use crate::lattice::PinyinLattice;

fn prefix_no_last_char(c: &DecodedCandidate) -> Option<&str> {
    let lw = c.last_word_bytes as usize;
    if lw == 0 || lw >= c.text.len() || lw > 4 {
        return None;
    }
    let cut = c.text.len() - lw;
    c.text.is_char_boundary(cut).then(|| &c.text[..cut])
}

fn prefix_no_last_word(c: &DecodedCandidate) -> Option<&str> {
    let lw = c.last_word_bytes as usize;
    if lw == 0 || lw >= c.text.len() {
        return None;
    }
    let cut = c.text.len() - lw;
    c.text.is_char_boundary(cut).then(|| &c.text[..cut])
}

fn lead_word(c: &DecodedCandidate) -> Option<&str> {
    let fw = c.first_word_bytes as usize;
    if c.first_word_syls < 2 || fw == 0 || fw >= c.text.len() {
        return None;
    }
    c.text.is_char_boundary(fw).then(|| &c.text[..fw])
}

impl PinyinLattice {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_common_single_syllable(
        &self,
        full_arcs: &[&WordArc],
        full: &[DecodedCandidate],
        deferred_texts: &HashSet<&str>,
        n: usize,
        prev_wid: Option<u32>,
        max_cands: usize,
        out: &mut Vec<DecodedCandidate>,
        seen: &mut HashSet<String>,
    ) {
        // When preceding context bigram strongly favors a competing exact multi-syllable split
        // (e.g. `账户` + `yue` -> `余额`) over all 1-char homophones, emit it ahead of the
        // 1-char list while keeping neutral/no-context behavior unchanged.
        if prev_wid.is_some() {
            let best_single_eff = full_arcs
                .iter()
                .filter(|a| {
                    a.exact_full && a.syl_count == 1 && !deferred_texts.contains(a.text.as_str())
                })
                .map(|a| self.start_arc_eff(a, prev_wid))
                .fold(f32::NEG_INFINITY, f32::max);
            for a in full_arcs.iter().filter(|a| {
                a.exact_full && a.syl_count >= 2 && !deferred_texts.contains(a.text.as_str())
            }) {
                let bg = self.context_bigram_bonus(prev_wid, a.word_id, a.unigram);
                let eff = self.start_arc_eff(a, prev_wid);
                if bg >= 1.5 && eff > best_single_eff {
                    push_unique(out, seen, max_cands, a.to_candidate(n, eff));
                }
            }
        }
        // Group top common exact 1-char homophones first, then genuine exact multi-syllable
        // splits (e.g. `xi'an` -> `西安`), then remaining exact/fuzzy 1-char homophones.
        // Non-exact 2-char `Abbr`/`PartialLast` parses (`监管`, `建国`, `侠女`, `夏娜`, `第二`,
        // `点儿`) are left for Tier 3 after all common exact 1-char homophones.
        let mut exact_emitted = 0usize;
        for a in full_arcs
            .iter()
            .filter(|a| a.exact_full && a.syl_count == 1)
        {
            if deferred_texts.contains(a.text.as_str()) {
                continue;
            }
            let eff = self.start_arc_eff(a, prev_wid);
            if exact_emitted >= 6 || eff < COMMON_SINGLE_CHAR_FLOOR {
                break;
            }
            let before = out.len();
            push_unique(out, seen, max_cands, a.to_candidate(n, eff));
            if out.len() > before {
                exact_emitted += 1;
            }
        }
        for a in full_arcs
            .iter()
            .filter(|a| a.exact_full && a.syl_count >= 2)
        {
            if deferred_texts.contains(a.text.as_str()) {
                continue;
            }
            push_unique(
                out,
                seen,
                max_cands,
                a.to_candidate(n, self.start_arc_eff(a, prev_wid)),
            );
        }
        for a in full_arcs.iter().filter(|a| a.syl_count == 1) {
            if deferred_texts.contains(a.text.as_str()) {
                continue;
            }
            let eff = self.start_arc_eff(a, prev_wid);
            if eff < COMMON_SINGLE_CHAR_FLOOR {
                continue;
            }
            push_unique(out, seen, max_cands, a.to_candidate(n, eff));
        }
        for c in full.iter().filter(|c| !c.sentence && c.exact_full) {
            if deferred_texts.contains(c.text.as_str()) {
                continue;
            }
            push_unique(out, seen, max_cands, c.clone());
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_pure_sentence_3syl(
        &self,
        dict: &PinyinDict,
        lattice1: &[Vec<WordArc>],
        full: &[DecodedCandidate],
        start0: usize,
        n: usize,
        prev_wid: Option<u32>,
        max_cands: usize,
        out: &mut Vec<DecodedCandidate>,
        seen: &mut HashSet<String>,
        deferred_one_two: &mut Vec<DecodedCandidate>,
    ) {
        const ONE_TWO_HEAD_FLOOR: f32 = 4.5;
        let mut best_by_word2: HashMap<String, DecodedCandidate> = HashMap::new();
        let mut best_by_word1: HashMap<String, DecodedCandidate> = HashMap::new();

        for a1 in &lattice1[start0] {
            if !a1.exact_full || a1.has_passthrough || a1.next_pos as usize >= n {
                continue;
            }
            let (want_a2_syls, key_is_a2) = match a1.syl_count {
                1 => (2u8, true),
                2 => (1u8, false),
                _ => continue,
            };
            let dst = if key_is_a2 {
                &mut best_by_word2
            } else {
                &mut best_by_word1
            };
            for a2 in &lattice1[a1.next_pos as usize] {
                if a2.syl_count != want_a2_syls
                    || !a2.exact_full
                    || a2.has_passthrough
                    || a2.next_pos as usize != n
                {
                    continue;
                }
                let lm2 = match (a1.word_id, a2.word_id) {
                    (Some(w1), Some(w2)) => dict
                        .bigram_log_prob(w1, w2)
                        .unwrap_or(a2.unigram - BACKOFF_PENALTY),
                    _ => a2.unigram - BACKOFF_PENALTY,
                };
                let sc = (self.start_arc_eff(a1, prev_wid) - WORD_PENALTY)
                    + (lm2 - WORD_PENALTY - a2.extra_cost + a2.user_bonus);
                let key = if key_is_a2 { &a2.text } else { &a1.text };
                if dst.get(key).is_none_or(|cur| sc > cur.score) {
                    dst.insert(
                        key.clone(),
                        DecodedCandidate {
                            text: format!("{}{}", a1.text, a2.text),
                            preedit: format!("{} {}", a1.preedit, a2.preedit),
                            canonical_code: format!("{} {}", a1.canonical_code, a2.canonical_code),
                            raw_end: n,
                            score: sc,
                            sentence: true,
                            exact_full: true,
                            ..Default::default()
                        },
                    );
                }
            }
        }

        let best_struct_score = |m: &HashMap<String, DecodedCandidate>, txt: &str| -> f32 {
            m.values()
                .filter(|c| c.text == txt)
                .map(|c| c.score)
                .fold(f32::NEG_INFINITY, f32::max)
        };
        let sort_pool = |m: HashMap<String, DecodedCandidate>| -> Vec<DecodedCandidate> {
            let mut v: Vec<DecodedCandidate> = m.into_values().collect();
            v.sort_by(|a, b| desc_f32(a.score, b.score).then_with(|| a.text.cmp(&b.text)));
            v
        };
        let top_one_two_sc = best_struct_score(&best_by_word2, &full[0].text);
        let top_two_one_sc = best_struct_score(&best_by_word1, &full[0].text);
        let top_is_one_two = top_one_two_sc.is_finite()
            && (!top_two_one_sc.is_finite() || top_one_two_sc >= top_two_one_sc);
        let one_two = sort_pool(best_by_word2);
        let two_one = sort_pool(best_by_word1);
        let opposite = if top_is_one_two { &two_one } else { &one_two };

        push_unique(out, seen, max_cands, full[0].clone());
        let mut emitted_opposite_head = false;
        let mut opp_idx = 0usize;
        let head_floor = full[0].score - ONE_TWO_HEAD_FLOOR;
        while opp_idx < opposite.len() {
            if opposite[opp_idx].text == full[0].text {
                opp_idx += 1;
                continue;
            }
            if opposite[opp_idx].score < head_floor {
                break;
            }
            push_unique(out, seen, max_cands, opposite[opp_idx].clone());
            emitted_opposite_head = true;
            opp_idx += 1;
            break;
        }
        if !emitted_opposite_head && full.len() > 1 {
            push_unique(out, seen, max_cands, full[1].clone());
        }
        if top_is_one_two {
            let same_floor = full[0].score - ONE_TWO_TAIL_WINDOW;
            if let Some(c) = one_two
                .iter()
                .filter(|c| c.text != full[0].text)
                .take_while(|c| c.score >= same_floor)
                .next()
            {
                deferred_one_two.push(c.clone());
            }
        }
        if emitted_opposite_head && !opposite.is_empty() {
            let opp_floor = (opposite[0].score - ONE_TWO_TAIL_WINDOW)
                .max(full[0].score - (ONE_TWO_HEAD_FLOOR + ONE_TWO_TAIL_WINDOW));
            while opp_idx < opposite.len() && deferred_one_two.len() < 2 {
                if opposite[opp_idx].score < opp_floor {
                    break;
                }
                if opposite[opp_idx].text != full[0].text {
                    deferred_one_two.push(opposite[opp_idx].clone());
                }
                opp_idx += 1;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_pure_sentence_long(
        &self,
        active_input: &str,
        lattice1: &[Vec<WordArc>],
        full: &[DecodedCandidate],
        top_syls: usize,
        prev_wid: Option<u32>,
        max_cands: usize,
        out: &mut Vec<DecodedCandidate>,
        seen: &mut HashSet<String>,
        deferred_sent: &mut Vec<DecodedCandidate>,
    ) {
        const HEAD_SENTENCE_FLOOR: f32 = 3.5;
        const HEAD_MAX_SCORE_GAP: f32 = 10.0;
        let head_sent: usize = if top_syls >= 4 { 4 } else { 1 };
        let mut sent_emitted = 0usize;
        let mut emitted_backed_off_tail_char = false;
        let mut seen_single_prev_tail_words: HashSet<u32> = HashSet::new();
        let mut seen_prefix_no_last_char: HashMap<String, i32> = HashMap::new();
        let mut deferred_dup_tail: Vec<DecodedCandidate> = Vec::new();
        let mut deferred_weak_backoff: Vec<DecodedCandidate> = Vec::new();

        for item in full {
            if item.sentence {
                if sent_emitted >= head_sent {
                    deferred_sent.push(item.clone());
                    continue;
                }
                if sent_emitted > 0 && item.score < full[0].score - HEAD_MAX_SCORE_GAP {
                    deferred_weak_backoff.push(item.clone());
                    continue;
                }
                if sent_emitted > 0
                    && !full[0].has_single_char_backoff
                    && item.has_single_char_backoff
                    && item.score < full[0].score - HEAD_SENTENCE_FLOOR
                {
                    deferred_weak_backoff.push(item.clone());
                    continue;
                }
                if head_sent > 1 && item.backed_off_tail_char_id != u32::MAX {
                    if emitted_backed_off_tail_char {
                        deferred_dup_tail.push(item.clone());
                        continue;
                    }
                    emitted_backed_off_tail_char = true;
                } else if head_sent > 1
                    && item.single_prev_tail_word_id != u32::MAX
                    && !seen_single_prev_tail_words.insert(item.single_prev_tail_word_id)
                {
                    deferred_dup_tail.push(item.clone());
                    continue;
                }
                if head_sent > 1 {
                    if let Some(pfx) = prefix_no_last_char(item) {
                        let cnt = seen_prefix_no_last_char.entry(pfx.to_owned()).or_insert(0);
                        if *cnt >= 2 {
                            deferred_dup_tail.push(item.clone());
                            continue;
                        }
                        *cnt += 1;
                    }
                }
                sent_emitted += 1;
            }
            push_unique(out, seen, max_cands, item.clone());
        }
        let mut dup_idx = 0usize;
        while sent_emitted < head_sent && dup_idx < deferred_dup_tail.len() {
            push_unique(out, seen, max_cands, deferred_dup_tail[dup_idx].clone());
            dup_idx += 1;
            sent_emitted += 1;
        }

        if head_sent >= 4 && out.len() >= 4 {
            let p0 = prefix_no_last_word(&out[0]).map(str::to_owned);
            let lw0 = (top_syls == 4)
                .then(|| lead_word(&out[0]).map(str::to_owned))
                .flatten();
            let all_same_prefix = p0.as_deref().is_some_and(|p| {
                prefix_no_last_word(&out[1]) == Some(p)
                    && prefix_no_last_word(&out[2]) == Some(p)
                    && prefix_no_last_word(&out[3]) == Some(p)
            });
            let all_same_lead = lw0.as_deref().is_some_and(|lw| {
                out[1].text.starts_with(lw)
                    && out[2].text.starts_with(lw)
                    && out[3].text.starts_with(lw)
            });
            if all_same_prefix || all_same_lead {
                const DISTINCT_PREFIX_GAP: f32 = 8.5;
                for c in full {
                    if !c.sentence || seen.contains(&c.text) {
                        continue;
                    }
                    if c.score < full[0].score - DISTINCT_PREFIX_GAP {
                        break;
                    }
                    let distinct = if all_same_lead {
                        lw0.as_deref().is_some_and(|lw| !c.text.starts_with(lw))
                    } else {
                        matches!((prefix_no_last_word(c), p0.as_deref()), (Some(pc), Some(p)) if pc != p)
                    };
                    if distinct {
                        let old = std::mem::replace(&mut out[3], c.clone());
                        seen.remove(&old.text);
                        deferred_sent.push(old);
                        seen.insert(out[3].text.clone());
                        break;
                    }
                }
            }
        }

        // Under fuzzy pinyin, ensure exact-spelling candidates retain head representation.
        if self.fuzzy_mask != 0 && head_sent > 1 && !out.is_empty() {
            let head_check = out.len().min(head_sent);
            let mut exact_count = 0usize;
            let mut exact_seen_prefix: HashSet<String> = HashSet::new();
            for hi in out.iter().take(head_check) {
                if hi.exact_full {
                    exact_count += 1;
                    if let Some(pfx) = prefix_no_last_char(hi) {
                        exact_seen_prefix.insert(pfx.to_owned());
                    }
                }
            }
            let target_exact = 2usize.min(head_sent - 1);
            if exact_count < target_exact {
                let need = target_exact - exact_count;
                let mut exact_cands: Vec<DecodedCandidate> = Vec::new();
                let mut ex_fallback: Vec<DecodedCandidate> = Vec::new();
                let mut ex_single_tail: HashSet<u32> = HashSet::new();
                let mut pick_exact_from = |src: &[DecodedCandidate]| -> bool {
                    for c in src {
                        if !c.exact_full
                            || seen.contains(&c.text)
                            || exact_cands.iter().any(|e| e.text == c.text)
                        {
                            continue;
                        }
                        if c.backed_off_tail_char_id != u32::MAX {
                            if ex_fallback.len() < need {
                                ex_fallback.push(c.clone());
                            }
                            continue;
                        }
                        if c.single_prev_tail_word_id != u32::MAX
                            && !ex_single_tail.insert(c.single_prev_tail_word_id)
                        {
                            continue;
                        }
                        if let Some(pfx) = prefix_no_last_char(c) {
                            if !exact_seen_prefix.insert(pfx.to_owned()) {
                                if ex_fallback.len() < need {
                                    ex_fallback.push(c.clone());
                                }
                                continue;
                            }
                        }
                        exact_cands.push(c.clone());
                        if exact_cands.len() >= need {
                            return true;
                        }
                    }
                    exact_cands.len() >= need
                };
                if !pick_exact_from(full) {
                    let exact_lat: Vec<Vec<WordArc>> = lattice1
                        .iter()
                        .map(|v| v.iter().filter(|a| a.exact_full).cloned().collect())
                        .collect();
                    let exact_full = self.run_viterbi_n_best(
                        active_input,
                        &exact_lat,
                        MAX_FULL_BEST,
                        Some(0),
                        false,
                        prev_wid,
                    );
                    let _ = pick_exact_from(&exact_full);
                }
                for fb in ex_fallback {
                    if exact_cands.len() >= need {
                        break;
                    }
                    if !exact_cands.iter().any(|e| e.text == fb.text) {
                        exact_cands.push(fb);
                    }
                }
                let mut ei = 0usize;
                while ei < exact_cands.len() && out.len() < head_sent {
                    push_unique(out, seen, max_cands, exact_cands[ei].clone());
                    ei += 1;
                }
                for slot in (2..=head_check).rev() {
                    if ei >= exact_cands.len() {
                        break;
                    }
                    let idx = slot - 1;
                    if idx < out.len() && !out[idx].exact_full {
                        let old = std::mem::replace(&mut out[idx], exact_cands[ei].clone());
                        seen.remove(&old.text);
                        deferred_sent.push(old);
                        seen.insert(out[idx].text.clone());
                        ei += 1;
                    }
                }
            }
        }

        deferred_sent.extend(deferred_dup_tail.into_iter().skip(dup_idx));
        deferred_sent.extend(deferred_weak_backoff);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_word_head(
        &self,
        summary: &FullArcSummary<'_>,
        full: &[DecodedCandidate],
        deferred_texts: &HashSet<&str>,
        n: usize,
        prev_wid: Option<u32>,
        max_cands: usize,
        out: &mut Vec<DecodedCandidate>,
        seen: &mut HashSet<String>,
    ) {
        let has_full_single_word = summary.has_exact_single_word || summary.has_slip_single_word;
        if let Some(a) = summary
            .best_exact_single_word_arc
            .filter(|a| !deferred_texts.contains(a.text.as_str()))
        {
            if self.fuzzy_mask == 0
                && full.first().is_some_and(|f| {
                    f.sentence
                        && f.score
                            < summary.best_exact_single_word_score + WORD_OVER_SYNTHETIC_MARGIN
                })
            {
                push_unique(
                    out,
                    seen,
                    max_cands,
                    a.to_candidate(n, self.start_arc_eff(a, prev_wid)),
                );
            }
        }
        let has_exact_multi_syl_word = summary.has_exact_single_word
            && summary
                .best_exact_single_word_arc
                .is_some_and(|a| a.preedit.contains(' '));
        let mut emitted_synthetic = false;
        for c in full {
            if out.len() >= HEAD_FULL_MULTI_WORDS {
                break;
            }
            if deferred_texts.contains(c.text.as_str()) {
                continue;
            }
            if has_exact_multi_syl_word
                && self.fuzzy_mask == 0
                && !c.exact_full
                && !c.has_slip
                && !c.canonical_code.is_empty()
            {
                continue;
            }
            if c.sentence {
                if emitted_synthetic {
                    continue;
                }
                if has_full_single_word {
                    let matches_mode = if summary.has_exact_single_word {
                        c.exact_full
                    } else {
                        c.has_slip
                    };
                    if !matches_mode
                        || c.score < summary.best_single_word_score - SYNTHETIC_VS_WORD_MARGIN
                    {
                        continue;
                    }
                } else if summary.has_latin_single_word
                    && c.score < summary.best_latin_single_word_score - SYNTHETIC_VS_WORD_MARGIN
                {
                    continue;
                }
                emitted_synthetic = true;
            }
            push_unique(out, seen, max_cands, c.clone());
        }
        for a in &summary.full_arcs {
            if out.len() >= HEAD_FULL_MULTI_WORDS {
                break;
            }
            if deferred_texts.contains(a.text.as_str()) {
                continue;
            }
            if summary.has_exact_single_word && !a.exact_full {
                continue;
            }
            push_unique(
                out,
                seen,
                max_cands,
                a.to_candidate(n, self.start_arc_eff(a, prev_wid)),
            );
        }
        if !summary.has_exact_single_word || self.fuzzy_mask != 0 {
            for a in &summary.full_arcs {
                if out.len() >= HEAD_FULL_MULTI_WORDS {
                    break;
                }
                if deferred_texts.contains(a.text.as_str()) {
                    continue;
                }
                push_unique(
                    out,
                    seen,
                    max_cands,
                    a.to_candidate(n, self.start_arc_eff(a, prev_wid)),
                );
            }
        }
        if summary.has_exact_single_word && self.fuzzy_mask != 0 && !out.is_empty() {
            let has_exact_top = out
                .iter()
                .take(out.len().min(3))
                .any(|c| c.exact_full && !c.sentence);
            if !has_exact_top {
                if let Some(a) = summary.full_arcs.iter().find(|a| a.exact_full) {
                    let exact_cand = DecodedCandidate {
                        exact_full: true,
                        ..a.to_candidate(n, self.start_arc_eff(a, prev_wid))
                    };
                    let insert_at = 2usize.min(out.len());
                    if let Some(pos) = out.iter().position(|c| c.text == exact_cand.text) {
                        if pos >= 3 {
                            let moved = out.remove(pos);
                            out.insert(insert_at.min(out.len()), moved);
                        }
                    } else {
                        seen.insert(exact_cand.text.clone());
                        out.insert(insert_at, exact_cand);
                        if out.len() > max_cands {
                            out.truncate(max_cands);
                        }
                    }
                }
            }
        }
    }
}
