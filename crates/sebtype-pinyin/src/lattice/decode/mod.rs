//! Full-keyboard (QWERTY) multi-tier candidate decoding and Pass-2 typo corrections.

mod sentences;
mod tiers;

use std::collections::HashSet;

use super::types::{
    desc_f32, expand_abbr_init, insert_emoji_candidates, push_unique, skip_quotes, strip_quotes,
    ArcKind, DecodedCandidate, SylArc, WordArc, HEAD_FULL_MULTI_WORDS, MAX_FULL_BEST, WORD_PENALTY,
};
use super::PinyinLattice;
use crate::dict::pack_abbr_key;
use crate::store::UserStore;

pub(super) struct FullArcSummary<'a> {
    pub full_arcs: Vec<&'a WordArc>,
    pub has_exact_single_word: bool,
    pub has_slip_single_word: bool,
    pub has_latin_single_word: bool,
    pub best_single_word_score: f32,
    pub best_exact_single_word_score: f32,
    pub best_latin_single_word_score: f32,
    pub best_exact_single_word_arc: Option<&'a WordArc>,
}

pub(super) struct PrefixPartition<'a> {
    pub aligned: Vec<&'a WordArc>,
    pub unaligned: Vec<&'a WordArc>,
    pub top_first_canon: String,
    pub has_canon_slip_prefix: bool,
}

impl PinyinLattice {
    fn is_suspect(top: &DecodedCandidate) -> bool {
        if top.has_passthrough {
            return true;
        }
        let mut lone = false;
        let mut full = false;
        let mut last = "";
        for tok in top.preedit.split([' ', '\'']).filter(|t| !t.is_empty()) {
            if !last.is_empty() {
                if (last.len() == 1 && !matches!(last.as_bytes()[0], b'a' | b'e' | b'o'))
                    || matches!(last, "zh" | "ch" | "sh")
                {
                    lone = true;
                }
                if last.len() > 1 && !matches!(last, "zh" | "ch" | "sh") {
                    full = true;
                }
            }
            last = tok;
        }
        lone && (full || (last.len() > 1 && !matches!(last, "zh" | "ch" | "sh")))
    }

    fn has_trailing_initial_fallback(top: &DecodedCandidate) -> bool {
        if top.exact_full || !top.sentence {
            return false;
        }
        let mut count = 0usize;
        let mut has_full = false;
        let mut last = "";
        for tok in top.preedit.split([' ', '\'']).filter(|t| !t.is_empty()) {
            if !last.is_empty() && last.len() > 1 && !matches!(last, "zh" | "ch" | "sh") {
                has_full = true;
            }
            last = tok;
            count += 1;
        }
        count >= 2
            && has_full
            && ((last.len() == 1 && !matches!(last.as_bytes()[0], b'a' | b'e' | b'o'))
                || matches!(last, "zh" | "ch" | "sh"))
    }

    fn has_ambiguous_edge_tap(&self, active_input: &str, taps: &[Option<(i32, i32)>]) -> bool {
        if !self.touch_layout.valid || taps.len() != active_input.len() {
            return false;
        }
        let letter_count = active_input
            .bytes()
            .filter(|b| b.is_ascii_lowercase())
            .count();
        if letter_count < 3 {
            return false;
        }
        for (&b, &tap) in active_input.as_bytes().iter().zip(taps.iter()) {
            if !b.is_ascii_lowercase() {
                continue;
            }
            if let Some((tx, ty)) = tap {
                if self
                    .touch_layout
                    .is_ambiguous_edge_tap((b - b'a') as usize, tx, ty)
                {
                    return true;
                }
            }
        }
        false
    }

    #[inline]
    pub(super) fn start_arc_eff(&self, a: &WordArc, prev_word_id: Option<u32>) -> f32 {
        a.unigram + self.context_bigram_bonus(prev_word_id, a.word_id, a.unigram) - a.extra_cost
            + a.user_bonus
    }

    /// Full synchronous decode for active raw input (after any locked partial picks).
    pub fn decode(
        &self,
        active_input: &str,
        store: Option<&UserStore>,
        max_candidates: i32,
        include_emoji: bool,
        prev_word_id: u32,
    ) -> Vec<DecodedCandidate> {
        self.decode_with_taps(
            active_input,
            &[],
            store,
            max_candidates,
            include_emoji,
            prev_word_id,
        )
    }

    /// Full synchronous decode with optional per-keystroke touch `(x, y)` coordinates.
    pub fn decode_with_taps(
        &self,
        active_input: &str,
        taps: &[Option<(i32, i32)>],
        store: Option<&UserStore>,
        max_candidates: i32,
        include_emoji: bool,
        prev_word_id: u32,
    ) -> Vec<DecodedCandidate> {
        let mut out: Vec<DecodedCandidate> = Vec::new();
        let Some(dict) = self.dict() else {
            return out;
        };
        if active_input.is_empty() || !active_input.is_ascii() || max_candidates <= 0 {
            return out;
        }
        let max_cands = max_candidates as usize;
        let bytes = active_input.as_bytes();
        let n = bytes.len();
        let start0 = skip_quotes(bytes, 0);
        if start0 >= n {
            return out;
        }
        let prev_wid = (prev_word_id != u32::MAX).then_some(prev_word_id);

        // --- Pass 1 ---
        let dag1 = self.parse_syllables(active_input, taps, false);
        let lattice1 =
            self.build_word_lattice(active_input, &dag1, store, false, 2, false, prev_wid);
        let mut full = self.run_viterbi_n_best(
            active_input,
            &lattice1,
            MAX_FULL_BEST,
            Some(0),
            false,
            prev_wid,
        );

        // --- Pass 2 ---
        let mut dag2: Vec<Vec<SylArc>> = Vec::new();
        let mut lattice2: Vec<Vec<WordArc>> = Vec::new();
        let hard_suspect = full.is_empty() || Self::is_suspect(&full[0]);
        let soft_trigger = !hard_suspect
            && (Self::has_trailing_initial_fallback(&full[0])
                || self.has_ambiguous_edge_tap(active_input, taps));
        if hard_suspect || soft_trigger {
            dag2 = self.parse_syllables(active_input, taps, true);
            lattice2 =
                self.build_word_lattice(active_input, &dag2, store, true, 1, false, prev_wid);
            let corr = self.run_viterbi_n_best(active_input, &lattice2, 4, Some(2), true, prev_wid);
            if !corr.is_empty() {
                let p1_exact = full
                    .first()
                    .is_some_and(|f| f.exact_full && !f.sentence && !f.has_passthrough);
                if soft_trigger {
                    // On a clean Pass 1 triggered only by an ambiguous edge tap or trailing
                    // initial, promote at most one clearly stronger correction and never dump
                    // losing speculative guesses onto page 1.
                    let margin = if p1_exact { 1.5 } else { 0.0 };
                    if let Some(best_corr) = corr.into_iter().next() {
                        if best_corr.score > full[0].score + margin {
                            full.insert(0, best_corr);
                        }
                    }
                } else {
                    let mut merged = Vec::with_capacity(full.len() + corr.len());
                    if p1_exact {
                        merged.extend(full);
                        merged.extend(corr);
                    } else {
                        let mut used = vec![false; corr.len()];
                        for (i, c) in corr.iter().enumerate() {
                            if full.is_empty() || c.score > full[0].score {
                                merged.push(c.clone());
                                used[i] = true;
                            }
                        }
                        merged.extend(full);
                        for (i, c) in corr.into_iter().enumerate() {
                            if !used[i] {
                                merged.push(c);
                            }
                        }
                    }
                    full = merged;
                }
            }
        }
        full.retain(|c| !c.has_passthrough);
        let pass2_won = !lattice2.is_empty() && full.first().is_some_and(|c| c.has_slip);

        let mut seen: HashSet<String> = HashSet::new();

        // Pin exact full-span learned / My words at rank 0.
        Self::emit_pinned_learned(&lattice1[start0], n, max_cands, &mut out, &mut seen);

        let compact = strip_quotes(active_input);
        let is_common_single_syl = self.is_common_exact_single_syllable(&dag1, start0, n);
        let summary =
            self.summarize_full_arcs(&lattice1[start0], &lattice2, start0, n, pass2_won, prev_wid);

        let top_syls = full.first().map_or(0, |f| {
            f.preedit
                .split([' ', '\''])
                .filter(|t| !t.is_empty())
                .count()
        });

        let mut deferred_one_two: Vec<DecodedCandidate> = Vec::new();
        let mut deferred_sent: Vec<DecodedCandidate> = Vec::new();

        if is_common_single_syl {
            self.emit_common_single_syllable(
                &summary.full_arcs,
                &full,
                n,
                prev_wid,
                max_cands,
                &mut out,
                &mut seen,
            );
        } else {
            let has_full_single_word =
                summary.has_exact_single_word || summary.has_slip_single_word;
            let pure_sentence = full.first().is_some_and(|f| f.sentence) && !has_full_single_word;
            if pure_sentence {
                if top_syls == 3 {
                    self.emit_pure_sentence_3syl(
                        dict,
                        &lattice1,
                        &full,
                        start0,
                        n,
                        prev_wid,
                        max_cands,
                        &mut out,
                        &mut seen,
                        &mut deferred_one_two,
                    );
                } else {
                    self.emit_pure_sentence_long(
                        active_input,
                        &lattice1,
                        &full,
                        top_syls,
                        prev_wid,
                        max_cands,
                        &mut out,
                        &mut seen,
                        &mut deferred_sent,
                    );
                }
                if !summary.has_exact_single_word || self.fuzzy_mask != 0 {
                    for a in &summary.full_arcs {
                        if out.len() >= HEAD_FULL_MULTI_WORDS {
                            break;
                        }
                        push_unique(
                            &mut out,
                            &mut seen,
                            max_cands,
                            a.to_candidate(n, self.start_arc_eff(a, prev_wid)),
                        );
                    }
                }
            } else {
                self.emit_word_head(&summary, &full, n, prev_wid, max_cands, &mut out, &mut seen);
            }
        }

        // Compute split-aligned prefix candidates for Tier 4.
        let prefixes = Self::partition_prefix_arcs(
            active_input,
            &lattice1,
            &lattice2,
            &out,
            start0,
            n,
            pass2_won,
        );

        // Tier 3: Remaining full-span candidates before any shorter prefixes.
        let has_exact_multi_syl_parse_t3 = out
            .first()
            .is_some_and(|c| c.exact_full && c.raw_end == n && c.preedit.contains(' '));
        let pure_sentence_t3 = out.first().is_some_and(|c| c.sentence) && !is_common_single_syl;
        if out.len() < max_cands {
            self.emit_tier3_full_span(
                dict,
                active_input,
                &dag1,
                &dag2,
                &summary.full_arcs,
                &full,
                deferred_one_two,
                deferred_sent,
                start0,
                n,
                top_syls,
                pass2_won,
                has_exact_multi_syl_parse_t3,
                pure_sentence_t3,
                prev_wid,
                max_cands,
                &mut out,
                &mut seen,
            );
        }

        // Tier 4: Prefix candidates in strictly descending character length.
        if out.len() < max_cands {
            Self::emit_tier4_prefixes(
                dict,
                active_input,
                &dag1,
                &dag2,
                &prefixes,
                full,
                start0,
                n,
                pass2_won,
                has_exact_multi_syl_parse_t3,
                is_common_single_syl,
                max_cands,
                &mut out,
                &mut seen,
            );
        }

        // --- English & CN-EN auxiliary candidates ---
        if !compact.is_empty() && out.len() < max_cands {
            for lm in dict.lookup_latin(&compact) {
                if lm.kind == 2 {
                    continue;
                }
                push_unique(
                    &mut out,
                    &mut seen,
                    max_cands,
                    DecodedCandidate {
                        text: lm.text.to_owned(),
                        preedit: compact.clone(),
                        raw_end: n,
                        score: lm.score,
                        ..Default::default()
                    },
                );
            }
        }

        // Guaranteed non-empty fallback.
        if out.is_empty() && !compact.is_empty() {
            push_unique(
                &mut out,
                &mut seen,
                max_cands,
                DecodedCandidate {
                    text: compact.clone(),
                    preedit: compact,
                    raw_end: n,
                    score: -100.0,
                    sentence: true,
                    has_passthrough: true,
                    ..Default::default()
                },
            );
        }

        if include_emoji {
            insert_emoji_candidates(dict, &mut out, &mut seen, max_cands);
        }

        out
    }

    fn emit_pinned_learned(
        start_arcs: &[WordArc],
        n: usize,
        max_cands: usize,
        out: &mut Vec<DecodedCandidate>,
        seen: &mut HashSet<String>,
    ) {
        let mut pinned: Vec<&WordArc> = start_arcs
            .iter()
            .filter(|a| a.next_pos as usize == n && a.learned)
            .collect();
        pinned.sort_by(|a, b| {
            desc_f32(a.user_bonus - a.extra_cost, b.user_bonus - b.extra_cost)
                .then_with(|| a.text.cmp(&b.text))
        });
        for a in pinned {
            push_unique(
                out,
                seen,
                max_cands,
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

    fn summarize_full_arcs<'a>(
        &self,
        lat1_start: &'a [WordArc],
        lattice2: &'a [Vec<WordArc>],
        start0: usize,
        n: usize,
        pass2_won: bool,
        prev_wid: Option<u32>,
    ) -> FullArcSummary<'a> {
        let mut s = FullArcSummary {
            full_arcs: Vec::new(),
            has_exact_single_word: false,
            has_slip_single_word: false,
            has_latin_single_word: false,
            best_single_word_score: f32::NEG_INFINITY,
            best_exact_single_word_score: f32::NEG_INFINITY,
            best_latin_single_word_score: f32::NEG_INFINITY,
            best_exact_single_word_arc: None,
        };
        for a in lat1_start {
            if a.next_pos as usize == n && !a.has_passthrough {
                s.full_arcs.push(a);
                let arc_score = self.start_arc_eff(a, prev_wid) - WORD_PENALTY;
                s.best_single_word_score = s.best_single_word_score.max(arc_score);
                if a.is_latin {
                    s.has_latin_single_word = true;
                    s.best_latin_single_word_score = s.best_latin_single_word_score.max(arc_score);
                }
                if a.exact_full {
                    s.has_exact_single_word = true;
                    if s.best_exact_single_word_arc.is_none()
                        || arc_score > s.best_exact_single_word_score
                    {
                        s.best_exact_single_word_score = arc_score;
                        s.best_exact_single_word_arc = Some(a);
                    }
                }
            }
        }
        if pass2_won {
            for a in &lattice2[start0] {
                if a.next_pos as usize == n && !a.has_passthrough && a.edits > 0 {
                    s.full_arcs.push(a);
                    s.has_slip_single_word = true;
                    s.best_single_word_score = s
                        .best_single_word_score
                        .max(self.start_arc_eff(a, prev_wid) - WORD_PENALTY);
                }
            }
        }
        s.full_arcs.sort_by(|a, b| {
            desc_f32(
                self.start_arc_eff(a, prev_wid),
                self.start_arc_eff(b, prev_wid),
            )
        });
        s
    }

    /// Typo/slip corrections (Pass 2 forced, requiring `>= 1` edit) for `Engine::corrections()`.
    pub fn decode_corrections(
        &self,
        active_input: &str,
        max_candidates: i32,
    ) -> Vec<DecodedCandidate> {
        self.decode_corrections_with_context(active_input, &[], None, u32::MAX, max_candidates)
    }

    /// Typo/slip corrections with optional touch coordinates, `UserStore`, and preceding word ID.
    pub fn decode_corrections_with_context(
        &self,
        active_input: &str,
        taps: &[Option<(i32, i32)>],
        store: Option<&UserStore>,
        prev_word_id: u32,
        max_candidates: i32,
    ) -> Vec<DecodedCandidate> {
        let Some(dict) = self.dict() else {
            return Vec::new();
        };
        if active_input.is_empty() || !active_input.is_ascii() || max_candidates <= 0 {
            return Vec::new();
        }
        let compact = strip_quotes(active_input);
        if compact.len() < 3 {
            return Vec::new();
        }
        let (p_lo, p_hi) = dict.syllable_prefix_range(&compact);
        if p_lo > p_hi {
            let dag1 = self.parse_syllables(active_input, taps, false);
            let bytes = active_input.as_bytes();
            let n = bytes.len();
            let start0 = skip_quotes(bytes, 0);
            struct AbbrWalk {
                pos: usize,
                len: u8,
                inits: [u8; 2],
            }
            let mut astack = vec![AbbrWalk {
                pos: start0,
                len: 0,
                inits: [0; 2],
            }];
            while let Some(aw) = astack.pop() {
                if aw.pos == n && aw.len == 2 {
                    let (o0, c0) = expand_abbr_init(aw.inits[0]);
                    let (o1, c1) = expand_abbr_init(aw.inits[1]);
                    for &i0 in &o0[..c0] {
                        for &i1 in &o1[..c1] {
                            let (_, acount) = dict.abbr_lookup_range(pack_abbr_key(&[i0, i1]));
                            if acount > 0 {
                                return Vec::new();
                            }
                        }
                    }
                    continue;
                }
                if aw.pos >= n || aw.len >= 2 {
                    continue;
                }
                for sa in &dag1[aw.pos] {
                    if sa.kind != ArcKind::Initial {
                        continue;
                    }
                    let mut nxt_inits = aw.inits;
                    nxt_inits[aw.len as usize] = sa.init_id;
                    astack.push(AbbrWalk {
                        pos: sa.next_pos as usize,
                        len: aw.len + 1,
                        inits: nxt_inits,
                    });
                }
            }
        }
        let prev_wid = (prev_word_id != u32::MAX).then_some(prev_word_id);
        let max_edits = if compact.len() >= 14 { 3 } else { 2 };
        let dag2 = self.parse_syllables(active_input, taps, true);
        let lattice2 =
            self.build_word_lattice(active_input, &dag2, store, true, max_edits, true, prev_wid);
        let (mut best, best_zero) = self.run_viterbi_n_best_with_zero_score(
            active_input,
            &lattice2,
            max_candidates as usize,
            Some(max_edits),
            true,
            prev_wid,
        );
        best.retain(|c| c.has_slip && !c.has_passthrough);
        if let Some(zero_score) = best_zero {
            let margin = if compact.len() >= 14 { 9.5 } else { 7.5 };
            best.retain(|c| c.score >= zero_score - margin);
        }
        if let Some(top_score) = best.first().map(|c| c.score) {
            best.retain(|c| c.score >= top_score - 5.0);
        }
        best
    }
}
