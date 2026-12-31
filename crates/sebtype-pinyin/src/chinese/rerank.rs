//! Neural LM scoring, beam generation, plain-LM promotion, fuzzy/edit guards, and clone deferral.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering as AtomicOrdering;

use sebtype_core::Candidate;
use sebtype_lm::zh_lm::{ZhLm, MAX_LETTERS};

use super::readings::{normalize_jqxy_v, Readings};
use super::types::{
    desc_f32, han, max_typos_for_len, whole_input_mask, ChineseRankDump, DumpFixCandidate,
    DumpGenCandidate, Item, Job, MatchResult, Shared, WorkerConfig, ALONE_OWN_PENALTY,
    ALONE_RANK_WEIGHT, ARCHAIC_SINGLE_READING_THRESHOLD, ARCHAIC_SINGLE_READING_WEIGHT, BEAM,
    BLOWOUT_DIFF_LEN_COND_SLACK, BLOWOUT_DIFF_LEN_PARTIAL_COND_GAIN,
    BLOWOUT_DIFF_LEN_PARTIAL_PLAIN_GAIN, BLOWOUT_DIFF_LEN_PLAIN_GAIN,
    BLOWOUT_DIFF_LEN_STRONG_COND_GAIN, BLOWOUT_DIFF_LEN_STRONG_PLAIN_GAIN,
    BLOWOUT_FIX_PLAIN_PER_CHAR, BLOWOUT_SAME_LEN_COND_FLOOR, BLOWOUT_SAME_LEN_COND_GAIN,
    BLOWOUT_SAME_LEN_PLAIN_GAIN, DISABLED_DOUBLE_FUZZY_CLAUSE_EXTRA, DISABLED_FUZZY_CLAUSE_PENALTY,
    DISABLED_FUZZY_LONG_RESCUE_COND_GAP, DISABLED_FUZZY_LONG_RESCUE_PLAIN_GAP,
    DISABLED_FUZZY_RESCUE_COND_GAP, DISABLED_FUZZY_RESCUE_PLAIN_GAP, EDIT_BLOWOUT_PLAIN_GAIN,
    EDIT_BLOWOUT_PLAIN_PER_CHAR, EDIT_BLOWOUT_TWO_EDIT_PLAIN_GAIN, EDIT_COND_FLOOR, EDIT_COND_GAP,
    EDIT_COND_PER_CHAR, EDIT_EXACT_PLAIN_PER_CHAR, EDIT_WEAK_PLAIN_GAIN, EXTRA_TAIL_MAX_RANK,
    FIX_FLOOR, LEARNED_ALT_SPLIT_BOOST, LEARNED_FIX_BOOST, LEARNED_NINE_KEY_BOOST,
    LM_DOUBLE_FUZZY_CLAUSE_EXTRA, LM_EDIT_PENALTY, LM_FUZZY_CLAUSE_PENALTY, LM_FUZZY_PENALTY,
    NINE_KEY_PLAIN_SCALE_EXP, OBSCURE_EXACT_COND, OBSCURE_EXACT_PLAIN_PER_CHAR, OWN_PLAIN_WEIGHT,
    OWN_RANK, PLAIN_TOP, PLAIN_WEIGHT, RANK_WEIGHT, RARE_READING_PENALTY_THRESHOLD,
    RARE_READING_PENALTY_WEIGHT, REAL_WORD_GEN_PLAIN_MARGIN, REAL_WORD_GEN_PLAIN_PER_CHAR,
    SENTENCE_CLONE_COND_MARGIN, SENTENCE_CLONE_LM_MARGIN, SENTENCE_CLONE_PLAIN_MARGIN,
    SENTENCE_CLONE_PLAIN_PER_CHAR, SENTENCE_CLONE_SECONDARY_COND_MARGIN,
    SENTENCE_CLONE_SECONDARY_PLAIN_PER_CHAR, SESSION_BOOST, SYNTHETIC_SENTENCE_PENALTY,
    TWO_EDIT_COND_GAP, WORD_TOP_CLONE_SCORE_MARGIN,
};
use super::worker::make_own;

struct ScoredItem {
    item: Item,
    cond: f32,
    score: f32,
    is_real_word: bool,
    is_fix: bool,
    is_fix_sentence: bool,
    is_learned_fix: bool,
    is_spatial_fix: bool,
    spatial_boosted: bool,
    also_generated: bool,
    is_extra_tail: bool,
    matched: MatchResult,
    plain: Option<f32>,
    plain_scale: f32,
    plain_applied: bool,
}

impl ScoredItem {
    #[inline]
    fn is_own_gen(&self) -> bool {
        self.item.rime.is_none() && !self.is_fix
    }

    #[inline]
    fn is_exempt_multi_word(&self) -> bool {
        self.is_real_word && self.item.simplified.chars().count() >= 2
    }

    #[inline]
    fn plain_weight(&self) -> f32 {
        if self.is_own_gen() {
            OWN_PLAIN_WEIGHT
        } else {
            PLAIN_WEIGHT
        }
    }

    #[inline]
    fn combined_score(&self) -> f32 {
        match self.plain {
            Some(ps) if !self.plain_applied => {
                self.score + self.plain_weight() * self.plain_scale * ps
            }
            _ => self.score,
        }
    }

    #[inline]
    fn apply_plain_now(&mut self) {
        if !self.plain_applied {
            if let Some(ps) = self.plain {
                self.score += self.plain_weight() * self.plain_scale * ps;
                self.plain_applied = true;
            }
        }
    }
}

/// Stable partition of `order`: non-misread indices first, misread indices second.
fn stable_partition_clean(order: &mut Vec<usize>, pool: &[ScoredItem]) -> usize {
    let mut clean = Vec::with_capacity(order.len());
    let mut dirty = Vec::new();
    for &idx in order.iter() {
        if !pool[idx].item.misread {
            clean.push(idx);
        } else {
            dirty.push(idx);
        }
    }
    let cnt = clean.len();
    clean.extend(dirty);
    *order = clean;
    cnt
}

fn prefix2(s: &str) -> &str {
    let mut it = s.char_indices();
    let _ = it.next();
    let _ = it.next();
    match it.next() {
        Some((byte_idx, _)) => &s[..byte_idx],
        None => "",
    }
}

fn stem_except_last(s: &str) -> &str {
    if s.chars().count() < 3 {
        return "";
    }
    match s.char_indices().next_back() {
        Some((byte_idx, _)) => &s[..byte_idx],
        None => "",
    }
}

fn score_nine_key_candidates(
    job: &Job,
    texts: &[String],
    raw_plain: &[f32],
    alone: bool,
) -> Vec<(f32, Item)> {
    let has_real_word = job.rime_sentence.iter().any(|&s| !s);
    let plain_weight = if alone { PLAIN_WEIGHT } else { 0.75 };
    // When competing verified non-sentence exact full-span words of different character lengths
    // are scored together under Han context (e.g. 1-char `月` vs 2-char `余额` on `983`), apply
    // damped length normalization strictly to those exact words (preserving synthetic sentences
    // and abbreviations like `中国`/`以后` on `94` untouched).
    let mut min_word_len = usize::MAX;
    let mut max_word_len = 0usize;
    if !alone {
        for (i, t) in texts.iter().enumerate() {
            if job.rime_exact_word.get(i).copied().unwrap_or(false) {
                let len = t.chars().count();
                if len > 0 {
                    min_word_len = min_word_len.min(len);
                    max_word_len = max_word_len.max(len);
                }
            }
        }
    }
    let norm_len = (!alone && min_word_len < max_word_len && min_word_len < usize::MAX)
        .then_some(min_word_len as f32);
    let mut alt_split_ranks: HashMap<usize, i32> = HashMap::new();
    let mut scored = Vec::with_capacity(texts.len());
    for i in 0..texts.len() {
        let is_exact_word = job.rime_exact_word.get(i).copied().unwrap_or(false);
        let is_sentence = job.rime_sentence.get(i).copied().unwrap_or(false);
        let is_alt_split = job.rime_alt_split.get(i).copied().unwrap_or(false);
        let char_cnt = texts[i].chars().count().max(1);
        let len = char_cnt as f32;
        let eff_rank = if !alone && is_alt_split {
            let split_rank = alt_split_ranks.entry(char_cnt).or_insert(0);
            let r = job.rime_index[i].min(*split_rank + 1);
            *split_rank += 1;
            r
        } else {
            job.rime_index[i]
        };
        let p_scale = match norm_len {
            Some(ref_len) if is_exact_word => {
                (ref_len / len).min(1.0).powf(NINE_KEY_PLAIN_SCALE_EXP)
            }
            _ => 1.0,
        };
        let mut sc =
            plain_weight * p_scale * raw_plain[i] - RANK_WEIGHT * (eff_rank as f32).ln_1p();
        if has_real_word && is_sentence {
            sc -= SYNTHETIC_SENTENCE_PENALTY;
        }
        if norm_len.is_some() && is_exact_word && job.rime_learned.get(i).copied().unwrap_or(false)
        {
            sc += LEARNED_NINE_KEY_BOOST;
        }
        let mut cand = Candidate::new(job.rime[i].clone());
        cand.sentence = is_sentence;
        scored.push((
            sc,
            Item {
                candidate: cand,
                rime: Some(job.rime_index[i]),
                simplified: texts[i].clone(),
                misread: false,
                after_page1: false,
                deferred: false,
                page_end: false,
                exact_split: is_exact_word && norm_len.is_some(),
                code: String::new(),
            },
        ));
    }
    scored
}

fn rank_nine_key_job<F1: Fn(&str) -> String>(
    model: &mut ZhLm,
    job: &Job,
    context: &str,
    t2s: &F1,
) -> Result<Vec<Item>, String> {
    let texts: Vec<String> = job
        .rime
        .iter()
        .map(|t| if job.traditional { t2s(t) } else { t.clone() })
        .collect();
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let alone = !context.chars().any(han);
    if alone && job.word {
        return Ok(Vec::new());
    }
    let raw_plain = model.plain(context, &texts)?;
    let mut scored = score_nine_key_candidates(job, &texts, &raw_plain, alone);
    scored.sort_by(|a, b| desc_f32(a.0, b.0));
    Ok(scored.into_iter().map(|(_, item)| item).collect())
}

#[allow(clippy::too_many_arguments)]
fn rank_long_plain_only<F1: Fn(&str) -> String, F2: Fn(&str) -> String>(
    model: &mut ZhLm,
    readings: &mut Readings,
    shared: &Shared,
    cfg: &WorkerConfig,
    job: &Job,
    context: &str,
    raw_letters: &str,
    all_full_syls: bool,
    max_typos: i32,
    t2s: &F1,
    s2t: &F2,
    mut dump: Option<&mut ChineseRankDump>,
    plain_cache: Option<&mut HashMap<String, f32>>,
) -> Result<Vec<Item>, String> {
    let mut texts: Vec<String> = job
        .rime
        .iter()
        .map(|t| if job.traditional { t2s(t) } else { t.clone() })
        .collect();
    let rime_count = texts.len();

    let mut primary_fix_plain_idx: Option<usize> = None;
    let mut fix_entries: Vec<(usize, String, bool, MatchResult)> = Vec::new();
    for (fi, (fix_raw, _, fix_learned, _)) in job.fixes.iter().enumerate() {
        if fix_raw.is_empty() {
            continue;
        }
        let fix_simp = if job.traditional {
            t2s(fix_raw)
        } else {
            fix_raw.clone()
        };
        let m = readings.match_text_with_limit(
            &fix_simp,
            &job.input,
            job.fuzzy_mask,
            all_full_syls,
            max_typos,
        );
        let is_primary = fi == 0;
        if is_primary {
            if let Some(d) = dump.as_deref_mut() {
                d.fix = Some(DumpFixCandidate {
                    text: fix_raw.clone(),
                    simplified: fix_simp.clone(),
                    edits: m.edits,
                    leaves_out: m.edits > max_typos,
                    scored: false,
                    cond: 0.0,
                    plain: 0.0,
                });
            }
        }
        if let Some(existing_idx) = texts.iter().position(|t| t == &fix_simp) {
            if is_primary && m.edits <= max_typos {
                primary_fix_plain_idx = Some(existing_idx);
            }
            continue;
        }
        if m.edits <= max_typos && m.disabled_fuzzy == 0 {
            let idx = texts.len();
            texts.push(fix_simp.clone());
            if is_primary {
                primary_fix_plain_idx = Some(idx);
            }
            fix_entries.push((idx, fix_simp, *fix_learned, m));
        }
    }
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let plain = model.plain(context, &texts)?;
    if shared.rev_now.load(AtomicOrdering::SeqCst) != job.rev {
        return Ok(Vec::new());
    }

    if let Some(cache) = plain_cache {
        for (i, t) in texts.iter().enumerate() {
            if plain[i].is_finite() {
                cache.entry(t.clone()).or_insert(plain[i]);
            }
        }
    }

    let alone = !context.chars().any(han);
    let pure_synth = job.rime_sentence.first().copied().unwrap_or(false);
    let rank_weight = if alone && !pure_synth {
        ALONE_RANK_WEIGHT
    } else {
        RANK_WEIGHT
    };
    let fix_penalty = RANK_WEIGHT * OWN_RANK.ln_1p();

    let mut scored: Vec<(f32, bool, Item)> = Vec::with_capacity(texts.len());
    for i in 0..rime_count {
        let eff_rank = if pure_synth {
            i as i32
        } else {
            job.rime_index[i]
        };
        let mut sc = PLAIN_WEIGHT * plain[i] - rank_weight * (eff_rank as f32).ln_1p();
        if job.has_whole_word && job.rime_sentence.get(i).copied().unwrap_or(false) {
            sc -= SYNTHETIC_SENTENCE_PENALTY;
        }
        scored.push((
            sc,
            false,
            Item {
                candidate: Candidate::new(job.rime[i].clone()),
                rime: Some(job.rime_index[i]),
                simplified: texts[i].clone(),
                misread: false,
                after_page1: false,
                deferred: false,
                page_end: false,
                exact_split: false,
                code: String::new(),
            },
        ));
    }

    let best_rime_score = scored
        .iter()
        .map(|(sc, _, _)| *sc)
        .fold(f32::NEG_INFINITY, f32::max);
    let mut best_fix: Option<(f32, Item)> = None;
    for (idx, simp, fix_learned, m) in fix_entries {
        let ps = plain[idx];
        let mut sc = PLAIN_WEIGHT * ps - fix_penalty;
        if fix_learned && !job.has_whole_word {
            sc += LEARNED_FIX_BOOST;
        }
        if all_full_syls && (m.edits + m.cut_short) > 0 {
            sc -= LM_EDIT_PENALTY * ((m.edits + m.cut_short) as f32);
        }
        if best_fix.as_ref().is_none_or(|(bs, _)| sc > *bs) {
            best_fix = Some((sc, make_own(&simp, job.traditional, s2t)));
        }
    }
    if let Some((fsc, mut fit)) = best_fix {
        if !best_rime_score.is_finite() || fsc >= best_rime_score - FIX_FLOOR {
            if best_rime_score.is_finite() && fsc <= best_rime_score {
                fit.page_end = true;
            }
            scored.push((fsc, true, fit));
        }
    }

    if let Some(d) = dump {
        d.ranked = true;
        d.alone = alone;
        d.word = job.word;
        d.syllables = job.syllables.len() as i32;
        d.letters = raw_letters.len() as i32;
        d.page_size = job.page_size;
        d.score_count = job.score_count;
        d.beam = 0;
        d.max_gen_syllables = cfg.max_gen_syllables;
        d.traditional = job.traditional;
        d.rime = job.dump_rime.clone();
        if job.traditional {
            for r in &mut d.rime {
                r.simplified = t2s(&r.text);
            }
        }
        for (i, &idx) in job.rime_index.iter().enumerate() {
            if idx >= 0 && (idx as usize) < d.rime.len() && i < rime_count {
                d.rime[idx as usize].scored = true;
                d.rime[idx as usize].plain = plain[i];
            }
        }
        if let (Some(fx), Some(pidx)) = (d.fix.as_mut(), primary_fix_plain_idx) {
            fx.scored = true;
            fx.plain = plain[pidx];
        }
    }

    scored.sort_by(|a, b| desc_f32(a.0, b.0));
    Ok(scored.into_iter().map(|(_, _, it)| it).collect())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rank_job<F1: Fn(&str) -> String, F2: Fn(&str) -> String>(
    model: &mut ZhLm,
    readings: &mut Readings,
    shared: &Shared,
    cfg: &WorkerConfig,
    job: &Job,
    context: &str,
    raw_letters: &str,
    model_letters: &str,
    canon_syls: &[String],
    t2s: &F1,
    s2t: &F2,
    mut dump: Option<&mut ChineseRankDump>,
    mut plain_cache: Option<&mut HashMap<String, f32>>,
) -> Result<Vec<Item>, String> {
    if job.nine_key {
        return rank_nine_key_job(model, job, context, t2s);
    }

    let norm_job_syls: Vec<String> = job.syllables.iter().map(|s| normalize_jqxy_v(s)).collect();
    let spell_syls = if canon_syls.is_empty() {
        norm_job_syls.as_slice()
    } else {
        canon_syls
    };
    let all_full_syls =
        !spell_syls.is_empty() && spell_syls.iter().all(|s| readings.syllables.contains(s));
    let all_spellable = !spell_syls.is_empty()
        && spell_syls
            .iter()
            .all(|s| readings.syllables.contains(s) || readings.is_syllable_prefix(s));
    let guard_misread = (job.word && all_spellable) || (job.has_whole_word && all_full_syls);
    let max_typos = max_typos_for_len(raw_letters.len());

    if model_letters.len() > MAX_LETTERS {
        return rank_long_plain_only(
            model,
            readings,
            shared,
            cfg,
            job,
            context,
            raw_letters,
            all_full_syls,
            max_typos,
            t2s,
            s2t,
            dump,
            plain_cache,
        );
    }

    let mut texts: Vec<String> = job
        .rime
        .iter()
        .map(|t| if job.traditional { t2s(t) } else { t.clone() })
        .collect();
    let rime_count = texts.len();

    struct PendingFix {
        simp: String,
        sentence: bool,
        learned: bool,
        spatial: bool,
        matched: MatchResult,
        text_idx: Option<usize>,
        dup_rime_idx: Option<usize>,
        is_primary: bool,
    }
    // On clean full-syllable inputs without spatial border taps, cap speculative non-spatial
    // fixes sent to `model.score()` to the top 2 (blowout fixes rank at the front) to save neural
    // `branch_decode` tokens on clean keystrokes.
    let any_spatial_job_fix = job.fixes.iter().any(|(_, _, _, sp)| *sp);
    let score_fix_cap = if all_full_syls && !any_spatial_job_fix && !job.dump {
        2
    } else {
        job.fixes.len()
    };
    let mut pending_fixes: Vec<PendingFix> = Vec::with_capacity(score_fix_cap);
    for (fi, (fix_raw, fix_sentence, fix_learned, fix_spatial)) in
        job.fixes.iter().take(score_fix_cap).enumerate()
    {
        if fix_raw.is_empty() {
            continue;
        }
        let fix_simp = if job.traditional {
            t2s(fix_raw)
        } else {
            fix_raw.clone()
        };
        if pending_fixes.iter().any(|pf| pf.simp == fix_simp) {
            continue;
        }
        let fix_match = readings.match_text_with_limit(
            &fix_simp,
            &job.input,
            job.fuzzy_mask,
            all_full_syls,
            max_typos,
        );
        let is_primary = fi == 0;
        if is_primary {
            if let Some(d) = dump.as_deref_mut() {
                d.fix = Some(DumpFixCandidate {
                    text: fix_raw.clone(),
                    simplified: fix_simp.clone(),
                    edits: fix_match.edits,
                    leaves_out: fix_match.edits > max_typos,
                    scored: false,
                    cond: 0.0,
                    plain: 0.0,
                });
            }
        }
        // Drop 0-edit lattice fixes that rely on a heavily penalized rare reading (e.g. archaic
        // `说=shuì` on `shui`), while preserving legitimate 0-edit fixes like `zher` -> `这儿`
        // and `senme` -> `什么`.
        let is_rare_zero_edit_fix = fix_match.edits == 0
            && fix_match.cut_short == 0
            && fix_match.rare_reading_penalty >= RARE_READING_PENALTY_THRESHOLD;
        if fix_match.edits <= max_typos && !is_rare_zero_edit_fix {
            let dup_rime_idx = texts[..rime_count].iter().position(|t| *t == fix_simp);
            let text_idx = if dup_rime_idx.is_none() {
                let idx = texts.len();
                texts.push(fix_simp.clone());
                Some(idx)
            } else {
                None
            };
            pending_fixes.push(PendingFix {
                simp: fix_simp,
                sentence: *fix_sentence,
                learned: *fix_learned,
                spatial: *fix_spatial,
                matched: fix_match,
                text_idx,
                dup_rime_idx,
                is_primary,
            });
        }
    }

    let session_weight_of =
        |simp: &str| -> f32 { job.session_weights.get(simp).copied().unwrap_or(0.0) };

    let mut session_injected: Vec<(usize, String, f32, MatchResult)> = Vec::new();
    for (simp, w) in &job.session_inject {
        if texts.iter().any(|t| t == simp) {
            continue;
        }
        let m = readings.match_text_with_limit(
            simp,
            &job.input,
            job.fuzzy_mask,
            all_full_syls,
            max_typos,
        );
        if m.edits > 0 {
            continue;
        }
        let idx = texts.len();
        texts.push(simp.clone());
        session_injected.push((idx, simp.clone(), *w, m));
    }

    let raw_score = if texts.is_empty() {
        Vec::new()
    } else {
        model.score(context, model_letters, &texts)?
    };
    if shared.rev_now.load(AtomicOrdering::SeqCst) != job.rev {
        return Ok(Vec::new());
    }

    let alone = !context.chars().any(han);
    let pure_synth = job.rime_sentence.first().copied().unwrap_or(false);
    let alone_word = alone && !pure_synth;
    let rank_weight = if alone_word {
        ALONE_RANK_WEIGHT
    } else {
        RANK_WEIGHT
    };
    let own_penalty = if alone_word {
        ALONE_OWN_PENALTY
    } else {
        RANK_WEIGHT * OWN_RANK.ln_1p()
    };
    let gen_own_penalty = if alone && pure_synth && all_full_syls {
        ALONE_OWN_PENALTY
    } else {
        own_penalty
    };
    let fix_penalty = RANK_WEIGHT * OWN_RANK.ln_1p();

    let mismatch_penalty = |m: &MatchResult, is_real_word: bool, char_cnt: usize| -> f32 {
        let mut p = 0.0f32;
        if guard_misread {
            p += LM_FUZZY_PENALTY * (m.enabled_fuzzy as f32);
        } else {
            p += LM_FUZZY_CLAUSE_PENALTY * (m.enabled_fuzzy as f32);
            p += LM_DOUBLE_FUZZY_CLAUSE_EXTRA * (m.double_fuzzy as f32);
            p += DISABLED_FUZZY_CLAUSE_PENALTY * (m.disabled_fuzzy as f32);
            p += DISABLED_DOUBLE_FUZZY_CLAUSE_EXTRA * (m.disabled_double_fuzzy as f32);
        }
        if all_full_syls && (m.edits + m.cut_short) > 0 {
            p += LM_EDIT_PENALTY * ((m.edits + m.cut_short) as f32);
        }
        if !is_real_word {
            if char_cnt == 1 && m.rare_reading_penalty >= ARCHAIC_SINGLE_READING_THRESHOLD {
                p += ARCHAIC_SINGLE_READING_WEIGHT * m.rare_reading_penalty;
            } else if m.rare_reading_penalty >= RARE_READING_PENALTY_THRESHOLD {
                p += RARE_READING_PENALTY_WEIGHT * m.rare_reading_penalty;
            }
        }
        p
    };

    let mut pool: Vec<ScoredItem> = Vec::new();
    let mut rime_to_pool: Vec<Option<usize>> = vec![None; rime_count];
    let base_offset = job.rime_index.first().copied().unwrap_or(0);
    let mut prev_eff: i32 = -1;
    let mut alt_split_ranks: HashMap<usize, i32> = HashMap::new();
    let rime_matches: Vec<MatchResult> = texts[..rime_count]
        .iter()
        .map(|t| {
            readings.match_text_with_limit(t, &job.input, job.fuzzy_mask, all_full_syls, max_typos)
        })
        .collect();
    let has_actual_alt_split = has_surviving_alt_split(&job.rime_alt_split, &rime_matches);
    for (i, &m) in rime_matches.iter().enumerate() {
        let real_word = !job.rime_sentence.get(i).copied().unwrap_or(true);
        let extra_tail = job.rime_extra.get(i).copied().unwrap_or(false);
        let is_alt_split = job.rime_alt_split.get(i).copied().unwrap_or(false);
        let is_verified_exact_word = job.rime_exact_word.get(i).copied().unwrap_or(false);
        if is_alt_split && !m.is_exact_or_enabled_fuzzy() {
            continue;
        }
        let char_cnt = texts[i].chars().count();
        let eff_rank = if pure_synth {
            i as i32
        } else if !alone && is_alt_split {
            let split_rank = alt_split_ranks.entry(char_cnt).or_insert(0);
            let r = job.rime_index[i].min(*split_rank + 1);
            *split_rank += 1;
            r
        } else if extra_tail {
            job.rime_index[i].min((prev_eff + 1).max(i as i32 + base_offset))
        } else {
            job.rime_index[i]
        };
        if !is_alt_split {
            prev_eff = eff_rank;
        }
        let c = raw_score[i];
        let exempt_rare = real_word && char_cnt >= 2;
        let mut sc = c
            - rank_weight * (eff_rank as f32).ln_1p()
            - mismatch_penalty(&m, exempt_rare, char_cnt);
        if job.has_whole_word && !real_word {
            sc -= SYNTHETIC_SENTENCE_PENALTY;
        }
        if !alone && has_actual_alt_split && job.rime_learned.get(i).copied().unwrap_or(false) {
            sc += LEARNED_ALT_SPLIT_BOOST;
        }
        let sw = session_weight_of(&texts[i]);
        if sw > 0.0 {
            sc += SESSION_BOOST * sw;
        }
        let exact_split = has_actual_alt_split
            && real_word
            && is_verified_exact_word
            && m.is_exact_or_enabled_fuzzy()
            && whole_input_mask(&texts[i], job.exact_counts_mask);
        let mut cand = Candidate::new(job.rime[i].clone());
        cand.sentence = !real_word;
        rime_to_pool[i] = Some(pool.len());
        pool.push(ScoredItem {
            item: Item {
                candidate: cand,
                rime: Some(job.rime_index[i]),
                simplified: texts[i].clone(),
                misread: false,
                after_page1: false,
                deferred: false,
                page_end: false,
                exact_split,
                code: String::new(),
            },
            cond: c,
            score: sc,
            is_real_word: real_word,
            is_fix: false,
            is_fix_sentence: false,
            is_learned_fix: false,
            is_spatial_fix: false,
            spatial_boosted: false,
            also_generated: false,
            is_extra_tail: extra_tail,
            matched: m,
            plain: None,
            plain_scale: 1.0,
            plain_applied: false,
        });
    }

    let mut fix_item_indices: Vec<usize> = Vec::with_capacity(pending_fixes.len());
    let mut primary_fix_item_idx: Option<usize> = None;
    let mut primary_fix_dup_rime_idx: Option<usize> = None;
    for pf in pending_fixes {
        if let Some(fti) = pf.text_idx.filter(|&i| i < raw_score.len()) {
            let c = raw_score[fti];
            if pf.is_primary {
                if let Some(fx) = dump.as_deref_mut().and_then(|d| d.fix.as_mut()) {
                    fx.cond = c;
                    fx.scored = true;
                }
            }
            let misread = guard_misread && !readings.spell(&pf.simp, spell_syls, job.fuzzy_mask);
            let pool_idx = pool.len();
            fix_item_indices.push(pool_idx);
            if pf.is_primary {
                primary_fix_item_idx = Some(pool_idx);
            }
            let learned_fix = pf.learned
                && !guard_misread
                && pf.matched.edits == 1
                && pf.matched.disabled_fuzzy == 0;
            let pf_chars = pf.simp.chars().count();
            let mut it = make_own(&pf.simp, job.traditional, s2t);
            it.misread = misread;
            if pf_chars == 1 && pf.matched.rare_reading_penalty >= ARCHAIC_SINGLE_READING_THRESHOLD
            {
                it.deferred = true;
            }
            let mut fix_sc = c - fix_penalty - mismatch_penalty(&pf.matched, false, pf_chars);
            if learned_fix {
                fix_sc += LEARNED_FIX_BOOST;
            }
            let sw = session_weight_of(&pf.simp);
            if sw > 0.0 {
                fix_sc += SESSION_BOOST * sw;
            }
            pool.push(ScoredItem {
                item: it,
                cond: c,
                score: fix_sc,
                is_real_word: false,
                is_fix: true,
                is_fix_sentence: pf.sentence,
                is_learned_fix: learned_fix,
                is_spatial_fix: pf.spatial,
                spatial_boosted: false,
                also_generated: false,
                is_extra_tail: false,
                matched: pf.matched,
                plain: None,
                plain_scale: 1.0,
                plain_applied: false,
            });
        } else if let Some(fdi) = pf.dup_rime_idx.filter(|&i| i < raw_score.len()) {
            apply_dup_rime_fix(
                &mut pool,
                &rime_to_pool,
                &raw_score,
                fdi,
                pf.spatial,
                pf.is_primary,
                &mut primary_fix_dup_rime_idx,
                dump.as_deref_mut(),
            );
        }
    }

    for (t_idx, simp, sw, m) in session_injected {
        if let Some(&c) = raw_score.get(t_idx) {
            let s_chars = simp.chars().count();
            pool.push(ScoredItem {
                item: make_own(&simp, job.traditional, s2t),
                cond: c,
                score: c + SESSION_BOOST * sw - mismatch_penalty(&m, false, s_chars),
                is_real_word: false,
                is_fix: false,
                is_fix_sentence: false,
                is_learned_fix: false,
                is_spatial_fix: false,
                spatial_boosted: false,
                also_generated: false,
                is_extra_tail: false,
                matched: m,
                plain: None,
                plain_scale: 1.0,
                plain_applied: false,
            });
        }
    }

    let beam = if cfg.beam > 0 {
        cfg.beam
    } else if cfg.beam < 0 {
        0
    } else {
        BEAM
    };
    // Heuristic confidence gate for skipping `model.generate()` on touch 3+-syllable inputs:
    // accumulate deduplicated conditional probability mass `sum_seen exp(cond)` across unique
    // simplified clean candidates and estimate remaining unseen conditional mass
    // `ln(1 - sum_seen exp(cond))`. Never skip on PC mode (`!cfg.next_words`) or 1-2 syllable
    // inputs where `generate()` is cheap and surfaces important 2-char alternatives.
    let mut clean_prob_sum = 0.0f32;
    let mut seen_clean_simp: HashSet<&str> = HashSet::new();
    let mut best_clean_cond_pre = f32::NEG_INFINITY;
    let mut best_clean_score_pre = f32::NEG_INFINITY;
    let mut has_strong_fix_pre = false;
    for s in &pool {
        if !s.cond.is_finite() {
            continue;
        }
        if !s.is_fix && !s.item.misread && s.matched.is_exact_or_enabled_fuzzy() {
            if seen_clean_simp.insert(s.item.simplified.as_str()) {
                clean_prob_sum += s.cond.exp();
            }
            best_clean_cond_pre = best_clean_cond_pre.max(s.cond);
            best_clean_score_pre = best_clean_score_pre.max(s.score);
        } else if s.is_fix && (s.is_spatial_fix || s.cond >= -2.5) {
            has_strong_fix_pre = true;
        }
    }
    let prob_sum_valid = clean_prob_sum.is_finite() && clean_prob_sum <= 1.001;
    let unseen_cond_ub = (1.0 - clean_prob_sum).clamp(1e-7, 1.0).ln();
    let confident_skip_gen = !job.dump
        && cfg.next_words
        && spell_syls.len() >= 3
        && prob_sum_valid
        && !has_strong_fix_pre
        && if all_full_syls {
            clean_prob_sum >= 0.68
                && best_clean_cond_pre >= -1.2
                && (unseen_cond_ub - gen_own_penalty < best_clean_score_pre - 0.8)
        } else {
            clean_prob_sum >= 0.72
                && best_clean_cond_pre >= -0.7
                && (unseen_cond_ub - gen_own_penalty < best_clean_score_pre - 1.2)
        };

    let skip_gen = beam == 0
        || confident_skip_gen
        || (cfg.max_gen_syllables > 0 && (job.syllables.len() as i32) > cfg.max_gen_syllables);
    let gen_max_chars = if all_full_syls && !job.syllables.is_empty() {
        (job.syllables.len() + 2).min(model_letters.len())
    } else {
        model_letters.len()
    };
    let generated = if skip_gen {
        if confident_skip_gen {
            model.clear_guesses();
        }
        Vec::new()
    } else {
        model.generate(context, model_letters, beam as usize, gen_max_chars)?
    };
    if shared.rev_now.load(AtomicOrdering::SeqCst) != job.rev {
        return Ok(Vec::new());
    }

    for (gi, g) in generated.iter().enumerate() {
        let dup_idx = pool.iter().position(|s| s.item.simplified == g.text);
        let m = readings.match_text_with_limit(
            &g.text,
            &job.input,
            job.fuzzy_mask,
            all_full_syls,
            max_typos,
        );
        let misread = guard_misread && !readings.spell(&g.text, spell_syls, job.fuzzy_mask);
        if let Some(d) = dump.as_deref_mut() {
            d.generated.push(DumpGenCandidate {
                index: gi as i32,
                text: if job.traditional {
                    s2t(&g.text)
                } else {
                    g.text.clone()
                },
                simplified: g.text.clone(),
                cond: g.log_prob,
                plain: 0.0,
                edits: m.edits,
                leaves_out: m.edits > max_typos,
                misread,
            });
        }
        if let Some(di) = dup_idx {
            if m.edits <= max_typos {
                pool[di].also_generated = true;
            }
            continue;
        }
        if m.edits > max_typos {
            continue;
        }
        let g_chars = g.text.chars().count();
        let mut it = make_own(&g.text, job.traditional, s2t);
        it.misread = misread;
        if g_chars == 1 && m.rare_reading_penalty >= ARCHAIC_SINGLE_READING_THRESHOLD {
            it.deferred = true;
        }
        let mut sc = g.log_prob - gen_own_penalty - mismatch_penalty(&m, false, g_chars);
        if job.has_whole_word && all_full_syls && m.edits == 0 && m.cut_short == 0 {
            sc -= SYNTHETIC_SENTENCE_PENALTY;
        }
        let sw = session_weight_of(&g.text);
        if sw > 0.0 {
            sc += SESSION_BOOST * sw;
        }
        pool.push(ScoredItem {
            item: it,
            cond: g.log_prob,
            score: sc,
            is_real_word: false,
            is_fix: false,
            is_fix_sentence: false,
            is_learned_fix: false,
            is_spatial_fix: false,
            spatial_boosted: false,
            also_generated: true,
            is_extra_tail: false,
            matched: m,
            plain: None,
            plain_scale: 1.0,
            plain_applied: false,
        });
    }

    // When competing real-word full-span exact parses of different syllable counts exist under
    // Han context (e.g. 1-char `月` vs 2-char `余额`, or 2-char `显示` vs 3-char `西安市`),
    // normalize `plain` to the shortest exact-split real-word length so multi-char exact words
    // are not penalized by raw unnormalized token-sum log-prob. Never apply to synthetic
    // sentences or standalone (`alone`) queries so long-sentence ranking is unaffected.
    if !alone && has_actual_alt_split {
        let mut min_split_len = usize::MAX;
        let mut max_split_len = 0usize;
        for s in &pool {
            if s.is_real_word && s.item.exact_split && !s.item.misread {
                let len = s.item.simplified.chars().count();
                if len > 0 {
                    min_split_len = min_split_len.min(len);
                    max_split_len = max_split_len.max(len);
                }
            }
        }
        if min_split_len < max_split_len && min_split_len < usize::MAX {
            let ref_len = min_split_len as f32;
            for s in &mut pool {
                if s.is_real_word && s.item.exact_split && !s.item.misread {
                    let len = s.item.simplified.chars().count().max(1) as f32;
                    s.plain_scale = (ref_len / len).min(1.0);
                }
            }
        }
    }

    let mut order: Vec<usize> = (0..pool.len()).collect();
    order.sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));
    let mut clean_count = stable_partition_clean(&mut order, &pool);

    let active_count = if clean_count > 0 {
        clean_count
    } else {
        order.len()
    };
    let head_count = active_count.min(PLAIN_TOP);
    let check_clones = !job.nine_key && job.syllables.len() >= 3 && active_count > 1;

    // Plain LM scoring and head promotion.
    // Reserve the `PLAIN_TOP` head slots for non-fix candidates so multiple speculative lattice
    // fixes never crowd real base/generated candidates out of plain-LM scoring; all eligible fixes
    // are scored alongside them in the same single `model.plain()` batch and merged afterward.
    let has_any_spatial = pool.iter().any(|s| s.is_spatial_fix);
    let rime_clean_count = order
        .iter()
        .take(active_count)
        .filter(|&&i| pool[i].item.rime.is_some() && !pool[i].item.misread)
        .count();
    let fixes_allow_skip_plain = fix_item_indices.is_empty()
        || (job.word
            && !has_any_spatial
            && fix_item_indices.iter().all(|&fi| {
                let f = &pool[fi];
                !f.is_learned_fix && f.cond < best_clean_cond_pre - 4.0
            }));
    let learned_alt_split_battle = has_actual_alt_split
        && !alone
        && rime_to_pool
            .iter()
            .enumerate()
            .any(|(i, pi)| pi.is_some() && job.rime_learned.get(i).copied().unwrap_or(false));
    let top_cond_unambiguous = !job.dump
        && !has_any_spatial
        && !learned_alt_split_battle
        && fixes_allow_skip_plain
        && (order.len() <= 1
            || ((job.word || rime_clean_count <= 1)
                && order.first().is_some_and(|&top| {
                    let s = &pool[top];
                    !s.is_fix
                        && !s.item.misread
                        && s.matched.is_exact_or_enabled_fuzzy()
                        && (!job.has_whole_word || s.is_real_word)
                        && s.cond >= -0.55
                        && order.iter().skip(1).all(|&other| {
                            let o = &pool[other];
                            o.item.misread || o.cond <= s.cond - 3.5
                        })
                })));

    let mut plain_idx: Vec<usize> = Vec::new();
    let mut best: Vec<String> = Vec::new();
    let mut queue_plain = |idx: usize| -> bool {
        if !plain_idx.contains(&idx) {
            plain_idx.push(idx);
            best.push(pool[idx].item.simplified.clone());
            true
        } else {
            false
        }
    };
    let mut non_fix_head: Vec<usize> = Vec::with_capacity(PLAIN_TOP);
    for &idx in order.iter().take(active_count) {
        if !pool[idx].is_fix || pool[idx].also_generated {
            non_fix_head.push(idx);
            if !top_cond_unambiguous {
                // Skip plain-LM scoring for hopelessly dominated tail non-word synthetic
                // candidates (`cond` 5.5+ nats behind the clean leader), while always scoring
                // the top 3 `rime` lattice parses so genuine homophone rivals (`立秋` vs `力求`,
                // `一路变换` vs `一路变幻`) keep their plain-LM score.
                let hopeless_synth = !job.dump
                    && non_fix_head.len() > 2
                    && pool[idx].item.rime.is_none_or(|r| r >= 3)
                    && !pool[idx].is_real_word
                    && !pool[idx].is_spatial_fix
                    && best_clean_cond_pre.is_finite()
                    && pool[idx].cond < best_clean_cond_pre - 5.5;
                if !hopeless_synth {
                    queue_plain(idx);
                }
            }
            if non_fix_head.len() >= PLAIN_TOP {
                break;
            }
        }
    }
    if non_fix_head.is_empty() {
        for &idx in order.iter().take(head_count) {
            non_fix_head.push(idx);
            if !top_cond_unambiguous {
                queue_plain(idx);
            }
        }
    }
    let best_clean_cond = order
        .iter()
        .take(clean_count)
        .filter(|&&idx| !pool[idx].is_fix)
        .map(|&idx| pool[idx].cond)
        .fold(f32::NEG_INFINITY, f32::max);
    let mut ranked_fixes: Vec<usize> = if top_cond_unambiguous {
        Vec::new()
    } else {
        fix_item_indices
            .iter()
            .copied()
            .filter(|&fi| {
                if non_fix_head.contains(&fi) {
                    return false;
                }
                let s = &pool[fi];
                if !s.item.misread {
                    true
                } else {
                    guard_misread
                        && s.matched.edits >= 1
                        && s.matched.disabled_fuzzy == 0
                        && (!best_clean_cond.is_finite()
                            || s.cond >= best_clean_cond + BLOWOUT_DIFF_LEN_COND_SLACK)
                }
            })
            .collect()
    };
    ranked_fixes.sort_by(|&a, &b| {
        pool[b]
            .is_spatial_fix
            .cmp(&pool[a].is_spatial_fix)
            .then_with(|| desc_f32(pool[a].score, pool[b].score))
    });
    let fix_plain_cap = if ranked_fixes.iter().any(|&fi| pool[fi].is_spatial_fix) {
        3
    } else {
        2
    };
    let mut fix_extra_plain: Vec<usize> = Vec::new();
    for &fi in ranked_fixes.iter().take(fix_plain_cap) {
        if queue_plain(fi) && !pool[fi].item.misread {
            fix_extra_plain.push(fi);
        }
    }
    if !top_cond_unambiguous {
        for &idx in order.iter().take(active_count) {
            if (!pool[idx].is_fix || pool[idx].also_generated)
                && (check_clones || pool[idx].is_real_word || pool[idx].item.exact_split)
            {
                let hopeless_synth = !job.dump
                    && !pool[idx].is_real_word
                    && !pool[idx].is_spatial_fix
                    && best_clean_cond.is_finite()
                    && pool[idx].cond < best_clean_cond - 4.0;
                if !hopeless_synth {
                    queue_plain(idx);
                }
            }
        }
    }
    if shared.rev_now.load(AtomicOrdering::SeqCst) != job.rev {
        return Ok(Vec::new());
    }
    let plain = if best.is_empty() {
        Vec::new()
    } else {
        model.plain(context, &best)?
    };
    if shared.rev_now.load(AtomicOrdering::SeqCst) != job.rev {
        return Ok(Vec::new());
    }

    for (j, &ps) in plain.iter().enumerate() {
        let idx = plain_idx[j];
        let apply_plain = non_fix_head.contains(&idx) || fix_extra_plain.contains(&idx);
        if apply_plain {
            pool[idx].score += pool[idx].plain_weight() * pool[idx].plain_scale * ps;
            pool[idx].plain_applied = true;
        }
        if !ps.is_finite() {
            continue;
        }
        if let Some(cache) = plain_cache.as_deref_mut() {
            cache.entry(pool[idx].item.simplified.clone()).or_insert(ps);
        }
        pool[idx].plain = Some(ps);
    }
    if let Some(fx) = dump
        .as_deref_mut()
        .and_then(|d| d.fix.as_mut())
        .filter(|fx| fx.scored)
    {
        if let Some(ps) = primary_fix_item_idx.and_then(|fi| pool[fi].plain) {
            fx.plain = ps;
        } else if let Some(ps) = primary_fix_dup_rime_idx.and_then(|fdi| pool[fdi].plain) {
            fx.plain = ps;
        }
    }

    // Calibrate spatial border-tap fixes against ZhLm's ASCII-only `cond` penalty, and credit
    // indisputable neural-LM blowout generations on standalone synthetic clauses (e.g.
    // `yuezaoyuegao` -> `越早越好`, `nielaxiadongxile` -> `别落下东西了`, `eaolufanergengkuai`
    // -> `绕路反而更快`) so `ALONE_OWN_PENALTY` does not bury them.
    let job_has_apostrophe = job.input.contains('\'');
    if !guard_misread && clean_count > 0 {
        if pool.iter().any(|s| s.is_spatial_fix) {
            apply_spatial_fix_credit(&mut pool, &order, clean_count);
        }
        if alone && pure_synth && all_full_syls && !job_has_apostrophe {
            apply_gen_blowout_credit(
                readings,
                raw_letters,
                spell_syls.len(),
                &mut pool,
                &order,
                clean_count,
                max_typos,
            );
        } else if !all_full_syls && !all_spellable {
            apply_broken_multislip_credit(&mut pool, &order, clean_count, max_typos);
        }
        if !all_full_syls && all_spellable && spell_syls.len() >= 3 {
            penalize_short_edited_mixed_abbr(&mut pool, &order, clean_count, spell_syls.len());
        }
    }

    // Place the plain-scored non-fix head first (sorted by post-plain score), followed by the
    // remaining clean non-fix tail, then clean fixes (to be filtered & placed by
    // `prune_and_place_fixes`), and finally misread items.
    // Note: if any head item skipped `plain()` (because it was hopelessly dominated by `cond`),
    // ensure it never sorts ahead of a plain-scored item (whose `score` includes negative `plain`).
    let plained_head_len = non_fix_head.len();
    {
        let mut head_part = non_fix_head;
        let min_plained_score = head_part
            .iter()
            .filter(|&&idx| pool[idx].plain_applied)
            .map(|&idx| pool[idx].score)
            .fold(f32::INFINITY, f32::min);
        if min_plained_score.is_finite() {
            for &idx in &head_part {
                if !pool[idx].plain_applied {
                    pool[idx].score = pool[idx].score.min(min_plained_score - 1.0);
                }
            }
        }
        head_part.sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));
        let mut non_fix_tail = Vec::new();
        let mut clean_fixes = Vec::new();
        for &idx in order.iter().take(active_count) {
            if head_part.contains(&idx) {
                continue;
            }
            if pool[idx].is_fix && !pool[idx].also_generated {
                clean_fixes.push(idx);
            } else {
                non_fix_tail.push(idx);
            }
        }
        let misread_tail: Vec<usize> = order.iter().skip(active_count).copied().collect();
        let non_fix_active = head_part.len() + non_fix_tail.len();
        order.clear();
        order.extend(head_part);
        order.extend(non_fix_tail);
        order.extend(clean_fixes);
        order.extend(misread_tail);
        if plained_head_len > 0 && non_fix_active > plained_head_len {
            promote_tail_candidates(
                &mut pool,
                &mut order,
                plained_head_len,
                non_fix_active,
                check_clones,
            );
        }
    }

    // Rescue blowout keyboard-slip fixes under `guard_misread` when the exact match is obscure
    // (e.g. `jinyian` -> `今天` over `金意庵`, `sajia` -> `大家` over `萨迦`, `jiansan` -> `简单`)
    // while keeping the exact match right behind it (never deleted!).
    if guard_misread
        && clean_count > 0
        && !fix_item_indices.is_empty()
        && !(job_has_apostrophe && all_full_syls)
    {
        rescue_blowout_fixes(
            readings,
            raw_letters,
            &mut pool,
            &mut order,
            &mut clean_count,
            plained_head_len,
            spell_syls.len(),
            all_full_syls,
            alone,
            !cfg.next_words,
            job.word,
        );
    }

    // Real-word vs unvouched 0-edit LM beam generation guard (3+ full syllables).
    if all_full_syls
        && !job.nine_key
        && job.has_whole_word
        && job.syllables.len() >= 3
        && clean_count > 0
        && !order.is_empty()
    {
        guard_real_word_vs_generated(&mut pool, &mut order, clean_count);
    }

    // Demote low-confidence edited/cut-short LM/fix candidates on coherent exact multi-word inputs.
    if all_full_syls && !guard_misread && clean_count > 0 {
        demote_low_confidence_edits(
            readings,
            raw_letters,
            spell_syls.len(),
            job_has_apostrophe,
            &mut pool,
            &mut order,
            &mut clean_count,
        );
    }

    // Demote disabled-fuzzy LM/fix generations right after page 1 under fuzzy OFF.
    if all_full_syls
        && !guard_misread
        && job.syllables.len() >= 2
        && clean_count > 0
        && !order.is_empty()
    {
        demote_disabled_fuzzy(
            &mut pool,
            &mut order,
            &mut clean_count,
            job.syllables.len(),
            job.has_whole_word,
        );
    }

    // Cap visible typo fixes to at most 1 best surviving fix and enforce `FIX_FLOOR` / `page_end`
    // so speculative typo guesses NEVER flood page 1.
    if !fix_item_indices.is_empty() && !order.is_empty() {
        prune_and_place_fixes(
            &mut pool,
            &mut order,
            &mut clean_count,
            plained_head_len,
            guard_misread,
        );
    }

    // Clone deferral on 3+ syllable inputs.
    if check_clones && order.first().is_some_and(|&top| !pool[top].item.misread) {
        defer_dominated_clones(&mut pool, &order);
    }

    let top_is_strong_exact = order.first().is_some_and(|&top| {
        let s = &pool[top];
        let chars = s.item.simplified.chars().count();
        !s.item.misread
            && s.matched.is_exact_or_enabled_fuzzy()
            && (s.is_exempt_multi_word()
                || s.matched.rare_reading_penalty < RARE_READING_PENALTY_THRESHOLD)
            && (s.cond >= -2.5
                || (job.word && s.cond >= -4.0)
                || (chars >= 3 && s.cond / (chars as f32) >= -1.0))
    });
    let drop_pc_speculative_misread = !cfg.next_words
        && canon_syls.is_empty()
        && all_full_syls
        && clean_count > 0
        && top_is_strong_exact;
    let drop_single_syl_misread = spell_syls.len() == 1 && all_full_syls && clean_count > 0;

    let mut out: Vec<Item> = Vec::with_capacity(order.len());
    for (pos, &i) in order.iter().enumerate() {
        if pool[i].is_extra_tail && pos >= EXTRA_TAIL_MAX_RANK {
            continue;
        }
        if pool[i].item.misread && clean_count > 0 {
            if drop_single_syl_misread
                || drop_pc_speculative_misread
                || (job_has_apostrophe && all_full_syls && pool[i].matched.edits >= 1)
            {
                continue;
            }
            let char_cnt = pool[i].item.simplified.chars().count();
            let wrong_length = char_cnt != spell_syls.len();
            if all_full_syls && char_cnt > spell_syls.len() {
                continue;
            }
            if guard_misread && (wrong_length || pool[i].matched.disabled_fuzzy > 0) {
                continue;
            }
        }
        out.push(pool[i].item.clone());
    }

    if let Some(d) = dump {
        d.ranked = true;
        d.alone = alone;
        d.word = job.word;
        d.syllables = job.syllables.len() as i32;
        d.letters = raw_letters.len() as i32;
        d.page_size = job.page_size;
        d.score_count = job.score_count;
        d.beam = beam;
        d.max_gen_syllables = cfg.max_gen_syllables;
        d.traditional = job.traditional;
        d.rime = job.dump_rime.clone();
        if job.traditional {
            for r in &mut d.rime {
                r.simplified = t2s(&r.text);
            }
        }
        for (i, &idx) in job.rime_index.iter().enumerate() {
            if idx >= 0 && (idx as usize) < d.rime.len() && i < raw_score.len() {
                d.rime[idx as usize].scored = true;
                d.rime[idx as usize].cond = raw_score[i];
            }
        }
    }

    Ok(out)
}

fn promote_tail_candidates(
    pool: &mut [ScoredItem],
    order: &mut Vec<usize>,
    head_count: usize,
    active_count: usize,
    check_clones: bool,
) {
    if active_count <= head_count {
        return;
    }
    if check_clones {
        order[head_count..active_count]
            .sort_by(|&a, &b| desc_f32(pool[a].combined_score(), pool[b].combined_score()));
    }
    let promote_into_head = |pool: &mut [ScoredItem], order: &mut Vec<usize>, pos: usize| {
        let r_idx = order[pos];
        let comb = pool[r_idx].combined_score();
        if comb > pool[order[head_count - 1]].score {
            pool[r_idx].score = comb;
            pool[r_idx].plain_applied = true;
            order.remove(pos);
            let mut ins = 0usize;
            while ins < head_count && pool[order[ins]].score >= pool[r_idx].score {
                ins += 1;
            }
            order.insert(ins, r_idx);
        }
    };
    for pos in head_count..active_count {
        let r_idx = order[pos];
        if (pool[r_idx].is_real_word || pool[r_idx].item.exact_split) && pool[r_idx].plain.is_some()
        {
            promote_into_head(pool, order, pos);
        }
    }
    if check_clones {
        let head_has_rime = order[..head_count]
            .iter()
            .any(|&idx| pool[idx].item.rime.is_some());
        if !head_has_rime {
            if let Some(pos) = (head_count..active_count).find(|&pos| {
                let r_idx = order[pos];
                pool[r_idx].item.rime.is_some() && pool[r_idx].plain.is_some()
            }) {
                promote_into_head(pool, order, pos);
            }
        }
    }
}

fn guard_real_word_vs_generated(pool: &mut [ScoredItem], order: &mut [usize], clean_count: usize) {
    let n_clean = clean_count.min(order.len());
    let mut best_real: Option<(usize, f32)> = None;
    let mut best_real_plain = f32::NEG_INFINITY;
    for &idx in order.iter().take(n_clean) {
        let s = &pool[idx];
        if s.is_real_word && !s.item.misread && s.matched.is_exact() {
            let comb = s.combined_score();
            if best_real.is_none_or(|(_, bc)| comb > bc) {
                best_real = Some((idx, comb));
            }
            if let Some(ps) = s.plain {
                best_real_plain = best_real_plain.max(ps);
            }
        }
    }
    let Some((best_real_idx, best_real_comb)) = best_real else {
        return;
    };
    if pool[best_real_idx].plain.is_none() {
        return;
    }
    let mut adjusted = false;
    for (pos, &idx) in order.iter().enumerate().take(n_clean) {
        let s = &mut pool[idx];
        if !s.is_own_gen() || s.item.misread || !s.matched.is_exact_or_enabled_fuzzy() {
            continue;
        }
        let chars = s.item.simplified.chars().count().max(1) as f32;
        let clearly_fluent = s.plain.is_some_and(|ps| {
            best_real_plain.is_finite()
                && (ps - best_real_plain >= REAL_WORD_GEN_PLAIN_MARGIN)
                && (ps / chars >= REAL_WORD_GEN_PLAIN_PER_CHAR)
        });
        if !clearly_fluent && s.combined_score() >= best_real_comb {
            s.apply_plain_now();
            s.score = best_real_comb - 0.01 * ((pos + 1) as f32);
            adjusted = true;
        }
    }
    if adjusted {
        for &idx in order.iter().take(n_clean) {
            pool[idx].apply_plain_now();
        }
        order[..n_clean].sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));
    }
}

fn apply_broken_multislip_credit(
    pool: &mut [ScoredItem],
    order: &[usize],
    clean_count: usize,
    max_typos: i32,
) {
    // When multi-char slips break syllable boundaries (`!all_spellable`), Pass-1 abbreviation
    // mashups can land at `rime[0]` with `eff_rank = 0` (`penalty = 0`) despite terrible LM
    // conditional probability (`cond < -4.0`). Only credit coherent neural/lattice multi-slip
    // corrections when `rime` has NO strong candidate (`best_rime_cond < -4.0`).
    let mut best_rime_cond = f32::NEG_INFINITY;
    let mut best_rime_plain = f32::NEG_INFINITY;
    for &idx in order.iter().take(clean_count) {
        let s = &pool[idx];
        if s.item.rime.is_some() && !s.item.misread {
            best_rime_cond = best_rime_cond.max(s.cond);
            if let Some(ps) = s.plain {
                best_rime_plain = best_rime_plain.max(ps);
            }
        }
    }
    if best_rime_cond.is_finite() && best_rime_cond >= -4.0 {
        return;
    }
    for &idx in order.iter().take(clean_count) {
        let s = &mut pool[idx];
        if s.item.rime.is_some()
            || s.item.misread
            || s.matched.edits == 0
            || s.matched.edits > max_typos
            || s.matched.disabled_fuzzy > 0
        {
            continue;
        }
        let Some(ps) = s.plain else {
            continue;
        };
        let chars = s.item.simplified.chars().count().max(1) as f32;
        if s.cond >= -2.5
            && (!best_rime_cond.is_finite() || s.cond - best_rime_cond >= 2.5)
            && (!best_rime_plain.is_finite() || ps - best_rime_plain >= 1.5)
            && ps / chars >= -6.2
        {
            s.score += 1.8;
        }
    }
}

fn penalize_short_edited_mixed_abbr(
    pool: &mut [ScoredItem],
    order: &[usize],
    clean_count: usize,
    target_syls: usize,
) {
    let best_full_zero_cond = order
        .iter()
        .take(clean_count)
        .filter_map(|&idx| {
            let s = &pool[idx];
            (!s.item.misread
                && s.matched.edits == 0
                && s.matched.disabled_fuzzy == 0
                && s.item.simplified.chars().count() == target_syls)
                .then_some(s.cond)
        })
        .fold(f32::NEG_INFINITY, f32::max);
    if !best_full_zero_cond.is_finite() || best_full_zero_cond < -1.8 {
        return;
    }
    for &idx in order.iter().take(clean_count) {
        let s = &mut pool[idx];
        let chars = s.item.simplified.chars().count();
        if !s.item.misread
            && s.matched.edits > 0
            && chars < target_syls
            && s.cond < best_full_zero_cond + 0.5
        {
            s.score -= 2.8 * ((target_syls - chars) as f32);
        }
    }
}

fn apply_gen_blowout_credit(
    readings: &mut Readings,
    raw_letters: &str,
    spell_syl_count: usize,
    pool: &mut [ScoredItem],
    order: &[usize],
    clean_count: usize,
    max_typos: i32,
) {
    // Never let non-spatial generation blowout credit override an active spatial tap fix.
    if pool.iter().any(|s| s.spatial_boosted) {
        return;
    }
    let mut best_exact_cond = f32::NEG_INFINITY;
    let mut best_exact_plain = f32::NEG_INFINITY;
    let mut best_exact_plain_per_char = f32::NEG_INFINITY;
    let mut best_rime_cond = f32::NEG_INFINITY;
    let mut best_1edit_cond = f32::NEG_INFINITY;
    let mut min_coherent_edit = i32::MAX;
    for &idx in order.iter().take(clean_count) {
        let s = &pool[idx];
        if s.item.misread {
            continue;
        }
        if s.item.rime.is_some() {
            best_rime_cond = best_rime_cond.max(s.cond);
        }
        if s.matched.is_exact_or_enabled_fuzzy() {
            best_exact_cond = best_exact_cond.max(s.cond);
            if let Some(ps) = s.plain {
                best_exact_plain = best_exact_plain.max(ps);
                let chars = s.item.simplified.chars().count().max(1) as f32;
                best_exact_plain_per_char = best_exact_plain_per_char.max(ps / chars);
            }
        }
        if s.matched.edits >= 1
            && s.matched.disabled_fuzzy == 0
            && s.matched.cut_short == 0
            && s.plain.is_some()
        {
            if s.matched.edits == 1 {
                best_1edit_cond = best_1edit_cond.max(s.cond);
            }
            if s.cond >= -3.0 && (s.is_own_gen() || s.also_generated || s.is_fix) {
                min_coherent_edit = min_coherent_edit.min(s.matched.edits);
            }
        }
    }
    // Only treat the base parse as gibberish when `rime` itself (including any Pass-2 corrected
    // `rime[0]`) has no coherent candidate (`best_rime_cond < -4.0`).
    let rime_gibberish = !best_rime_cond.is_finite() || best_rime_cond < -4.0;
    for &idx in order.iter().take(clean_count) {
        let s = &mut pool[idx];
        if !s.is_own_gen()
            || s.item.misread
            || s.matched.edits == 0
            || s.matched.edits > max_typos
            || s.matched.cut_short != 0
            || s.matched.disabled_fuzzy > 0
        {
            continue;
        }
        let Some(ps) = s.plain else {
            continue;
        };
        let chars = s.item.simplified.chars().count().max(1) as f32;
        if rime_gibberish {
            if s.matched.edits <= min_coherent_edit
                && s.cond >= -2.5
                && (!best_exact_plain.is_finite() || ps >= best_exact_plain - 1.0)
                && ps / chars >= -6.2
            {
                s.score += 4.5;
            }
        } else if spell_syl_count >= 3
            && s.matched.edits == 1
            && best_exact_cond.is_finite()
            && best_exact_plain.is_finite()
            && s.cond >= -1.8
            && (!best_1edit_cond.is_finite() || s.cond >= best_1edit_cond - 0.35)
            && s.cond - best_exact_cond >= 1.5
            && ps - best_exact_plain >= 4.0
            && ps / chars >= -5.5
            && (best_exact_plain_per_char <= EDIT_EXACT_PLAIN_PER_CHAR
                || readings.has_same_len_reading(&s.item.simplified, raw_letters.len()))
        {
            s.score += 2.2;
        }
    }
}

fn apply_spatial_fix_credit(pool: &mut [ScoredItem], order: &[usize], clean_count: usize) {
    let mut best_exact_cond = f32::NEG_INFINITY;
    let mut best_exact_plain = f32::NEG_INFINITY;
    for &idx in order.iter().take(clean_count) {
        let s = &pool[idx];
        if !s.item.misread
            && s.matched.is_exact_or_enabled_fuzzy()
            && (s.is_exempt_multi_word()
                || s.matched.rare_reading_penalty < RARE_READING_PENALTY_THRESHOLD)
        {
            best_exact_cond = best_exact_cond.max(s.cond);
            if let Some(ps) = s.plain {
                best_exact_plain = best_exact_plain.max(ps);
            }
        }
    }
    if !best_exact_cond.is_finite() || !best_exact_plain.is_finite() {
        // No 0-edit exact parse exists at all: confirm 1-edit spatial border-tap fixes over
        // multi-edit non-spatial hallucinations (`rahuohenkuai` -> `发货很快` over `他说很快`).
        for &idx in order.iter().take(clean_count) {
            let s = &mut pool[idx];
            if s.is_spatial_fix
                && !s.item.misread
                && s.matched.edits == 1
                && s.matched.disabled_fuzzy == 0
                && s.plain.is_some()
            {
                s.score += 2.2;
                s.spatial_boosted = true;
            }
        }
        return;
    }
    for &idx in order.iter().take(clean_count) {
        let s = &mut pool[idx];
        if !s.is_spatial_fix
            || s.item.misread
            || s.matched.edits != 1
            || s.matched.disabled_fuzzy > 0
        {
            continue;
        }
        let Some(ps) = s.plain else {
            continue;
        };
        let chars = s.item.simplified.chars().count().max(1) as f32;
        let plain_gain = ps - best_exact_plain;
        let ppc = ps / chars;
        if plain_gain >= 3.5 && ppc >= -6.2 {
            let cond_deficit = (best_exact_cond - s.cond).max(0.0);
            let credit = if plain_gain >= 4.0 && ppc >= -5.6 {
                (cond_deficit - 0.6).clamp(0.0, 7.0)
            } else {
                (cond_deficit - 1.2).clamp(0.0, 5.5)
            };
            s.score += credit;
            s.spatial_boosted = true;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rescue_blowout_fixes(
    readings: &mut Readings,
    raw_letters: &str,
    pool: &mut [ScoredItem],
    order: &mut Vec<usize>,
    clean_count: &mut usize,
    head_count: usize,
    spell_syl_count: usize,
    all_full_syls: bool,
    alone: bool,
    pc_mode: bool,
    job_word: bool,
) {
    let mut best_exact_cond = f32::NEG_INFINITY;
    let mut best_exact_plain = f32::NEG_INFINITY;
    let mut best_exact_plain_per_char = f32::NEG_INFINITY;
    for &idx in order.iter().take(*clean_count) {
        let s = &pool[idx];
        if !s.item.misread && s.matched.is_exact() {
            best_exact_cond = best_exact_cond.max(s.cond);
            if let Some(ps) = s.plain {
                best_exact_plain = best_exact_plain.max(ps);
                let chars = s.item.simplified.chars().count().max(1) as f32;
                best_exact_plain_per_char = best_exact_plain_per_char.max(ps / chars);
            }
        }
    }
    if !best_exact_cond.is_finite() || !best_exact_plain.is_finite() {
        return;
    }
    let exact_is_obscure = best_exact_plain_per_char < OBSCURE_EXACT_PLAIN_PER_CHAR
        || best_exact_cond < OBSCURE_EXACT_COND;

    let mut rescued_indices: Vec<usize> = Vec::new();
    for &idx in order.iter().skip(*clean_count) {
        let s = &mut pool[idx];
        if !s.is_fix || !s.item.misread || s.matched.edits < 1 || s.matched.disabled_fuzzy > 0 {
            continue;
        }
        // Never allow a non-spatial 1-edit guess (`rui` -> `对`) to hijack a valid exact single
        // syllable.
        if spell_syl_count == 1 && all_full_syls && !s.is_spatial_fix {
            continue;
        }
        let Some(ps) = s.plain else {
            continue;
        };
        let chars = s.item.simplified.chars().count().max(1);
        let plain_per_char = ps / (chars as f32);
        let plain_gain = ps - best_exact_plain;
        let cond_gain = s.cond - best_exact_cond;
        let same_len = chars == spell_syl_count;
        // After an unrelated prior sentence (`!alone`), topic-shift surprisal lowers
        // context-conditioned `plain(context, cand)` on the first character by ~3-4.5 nats even
        // when the fix crushes an obscure exact parse on both `plain_gain` and `cond_gain`
        // (e.g. `jinyian` -> `今天` over `金意庵` after `"测试我在打字呢。"`).
        let min_plain_gain = if same_len {
            4.5
        } else {
            BLOWOUT_DIFF_LEN_PLAIN_GAIN
        };
        let ctx_shift_ok = !alone
            && best_exact_cond < OBSCURE_EXACT_COND
            && s.cond >= BLOWOUT_SAME_LEN_COND_FLOOR
            && cond_gain >= 4.0
            && plain_gain >= min_plain_gain;
        let fix_plain_floor = if ctx_shift_ok {
            BLOWOUT_FIX_PLAIN_PER_CHAR - 4.5 / (chars as f32)
        } else {
            BLOWOUT_FIX_PLAIN_PER_CHAR
        };
        let is_blowout = if same_len {
            let same_letter_len =
                readings.has_same_len_reading(&s.item.simplified, raw_letters.len());
            let exact_weak = if same_letter_len {
                if all_full_syls && !s.is_spatial_fix && (pc_mode || !job_word) {
                    best_exact_cond < OBSCURE_EXACT_COND
                        && best_exact_plain_per_char < OBSCURE_EXACT_PLAIN_PER_CHAR
                } else {
                    exact_is_obscure || (best_exact_plain_per_char < -5.8 && s.cond >= -1.2)
                }
            } else {
                best_exact_cond < -6.5
            };
            let allow_swap = s.matched.swaps == 0 || best_exact_cond < OBSCURE_EXACT_COND;
            exact_weak
                && allow_swap
                && s.cond >= BLOWOUT_SAME_LEN_COND_FLOOR
                && cond_gain >= BLOWOUT_SAME_LEN_COND_GAIN
                && plain_gain >= BLOWOUT_SAME_LEN_PLAIN_GAIN
                && plain_per_char >= fix_plain_floor
        } else {
            s.matched.edits <= 1
                && plain_per_char >= fix_plain_floor
                && ((exact_is_obscure
                    && ((plain_gain >= BLOWOUT_DIFF_LEN_PLAIN_GAIN
                        && cond_gain >= BLOWOUT_DIFF_LEN_COND_SLACK)
                        || (plain_gain >= BLOWOUT_DIFF_LEN_STRONG_PLAIN_GAIN
                            && cond_gain >= BLOWOUT_DIFF_LEN_STRONG_COND_GAIN)))
                    || (!all_full_syls
                        && s.cond >= BLOWOUT_SAME_LEN_COND_FLOOR
                        && cond_gain >= BLOWOUT_DIFF_LEN_PARTIAL_COND_GAIN
                        && plain_gain >= BLOWOUT_DIFF_LEN_PARTIAL_PLAIN_GAIN))
        };
        if is_blowout {
            s.item.misread = false;
            s.apply_plain_now();
            rescued_indices.push(idx);
        }
    }

    if rescued_indices.is_empty() {
        return;
    }
    *clean_count = stable_partition_clean(order, pool);
    let sort_head = head_count.max(1).min(*clean_count);
    for idx in rescued_indices {
        if let Some(pos) = order.iter().position(|&x| x == idx) {
            if pos >= sort_head && pool[idx].score > pool[order[sort_head - 1]].score {
                order.remove(pos);
                let ins = order[..sort_head]
                    .iter()
                    .position(|&x| pool[x].score < pool[idx].score)
                    .unwrap_or(sort_head);
                order.insert(ins, idx);
            }
        }
    }
}

fn prune_and_place_fixes(
    pool: &mut [ScoredItem],
    order: &mut Vec<usize>,
    clean_count: &mut usize,
    head_count: usize,
    guard_misread: bool,
) {
    let n_clean = (*clean_count).min(order.len());
    let mut best_fix: Option<(usize, f32)> = None;
    for &idx in order.iter().take(n_clean) {
        if pool[idx].is_fix && !pool[idx].item.misread && pool[idx].plain.is_some() {
            let sc = pool[idx].combined_score();
            if best_fix.is_none_or(|(_, bs)| sc > bs) {
                best_fix = Some((idx, sc));
            }
        }
    }
    let best_fix_idx = best_fix.map(|(idx, _)| idx);

    // Drop all rejected/misread fixes and any secondary clean fix that were NOT independently
    // produced by LM beam generation, so at most 1 surviving fix can appear on page 1 while
    // preserving generated `misread`/`after_page1` placements.
    let mut removed_any = false;
    order.retain(|&idx| {
        if pool[idx].is_fix && !pool[idx].also_generated && Some(idx) != best_fix_idx {
            removed_any = true;
            false
        } else {
            true
        }
    });
    if removed_any {
        *clean_count = stable_partition_clean(order, pool);
    }

    let Some(f_idx) = best_fix_idx else {
        return;
    };
    if order.is_empty() {
        return;
    }
    pool[f_idx].apply_plain_now();
    let Some(pos) = order.iter().position(|&x| x == f_idx) else {
        return;
    };
    order.remove(pos);

    // Compare strictly against the leading plain-scored non-fix head so we never compare a
    // post-plain score against an un-plained tail score.
    let plained_head = order
        .iter()
        .take(head_count.max(1).min(*clean_count))
        .take_while(|&&idx| pool[idx].plain_applied)
        .count();

    if plained_head == 0 {
        order.insert(0, f_idx);
        *clean_count = stable_partition_clean(order, pool);
        return;
    }

    let top_score = pool[order[0]].score;
    let tail_head_score = pool[order[plained_head - 1]].score;
    if pool[f_idx].item.page_end {
        order.insert(pos.min(order.len()), f_idx);
    } else if pool[f_idx].score > tail_head_score {
        let ins = order[..plained_head]
            .iter()
            .position(|&x| pool[x].score < pool[f_idx].score)
            .unwrap_or(plained_head);
        order.insert(ins, f_idx);
    } else if !guard_misread && pool[f_idx].score >= top_score - FIX_FLOOR {
        pool[f_idx].item.page_end = true;
        order.insert(pos.min(order.len()), f_idx);
    } else {
        *clean_count = clean_count.saturating_sub(1);
    }
}

fn demote_low_confidence_edits(
    readings: &mut Readings,
    raw_letters: &str,
    spell_syl_count: usize,
    job_has_apostrophe: bool,
    pool: &mut [ScoredItem],
    order: &mut Vec<usize>,
    clean_count: &mut usize,
) {
    let mut best_exact_cond = f32::NEG_INFINITY;
    let mut best_exact_cond_per_char = f32::NEG_INFINITY;
    let mut best_exact_plain = f32::NEG_INFINITY;
    let mut best_exact_plain_per_char = f32::NEG_INFINITY;
    let mut best_exact_chars = 0usize;
    for &i in order.iter() {
        let s = &pool[i];
        if !s.item.misread
            && s.matched.is_exact_or_enabled_fuzzy()
            && (s.is_exempt_multi_word()
                || s.matched.rare_reading_penalty < RARE_READING_PENALTY_THRESHOLD)
        {
            best_exact_cond = best_exact_cond.max(s.cond);
            let char_cnt = s.item.simplified.chars().count().max(1);
            let chars = char_cnt as f32;
            best_exact_cond_per_char = best_exact_cond_per_char.max(s.cond / chars);
            if let Some(ps) = s.plain {
                if ps > best_exact_plain {
                    best_exact_plain = ps;
                    best_exact_chars = char_cnt;
                }
                best_exact_plain_per_char = best_exact_plain_per_char.max(ps / chars);
            }
        }
    }
    let exact_coherent = best_exact_cond.is_finite()
        && (best_exact_plain_per_char > EDIT_EXACT_PLAIN_PER_CHAR
            || best_exact_cond_per_char > -1.2);
    let mut demoted_any = false;
    let mut page_ended_any = false;
    for (pos, &i) in order.iter().enumerate() {
        let s = &mut pool[i];
        if s.item.rime.is_some()
            || s.item.misread
            || s.is_real_word
            || s.is_learned_fix
            || s.spatial_boosted
        {
            continue;
        }
        let real_edits = s.matched.edits;
        if real_edits + s.matched.cut_short <= 0 {
            continue;
        }
        let cand_chars = s.item.simplified.chars().count().max(1);
        // Never emit a non-top `edits >= 1` candidate with MORE characters than `spell_syl_count`
        // onto Page 1 or breaking monotonic length (e.g. `mudiyouyang` 4-syl -> `#4 目的有严格`
        // 5-char), while preserving a genuine top-1 winner (`yeweijinruilang` -> `也未进入伊朗`).
        if pos > 0 && real_edits >= 1 && cand_chars > spell_syl_count {
            s.item.misread = true;
            s.item.page_end = false;
            demoted_any = true;
            continue;
        }
        // Protect explicit apostrophe inputs (`zhegeqi'ehenkeai`, `tadefan'ganhenhao`) from
        // edited LM generations whose conditional probability was computed without `'`.
        if job_has_apostrophe
            && !s.is_spatial_fix
            && (real_edits >= 1 || s.matched.cut_short > 0)
            && best_exact_cond.is_finite()
        {
            s.item.misread = true;
            s.item.page_end = false;
            demoted_any = true;
            continue;
        }
        // Protect valid exact 2-syllable inputs (`bihao`, `tuoguo`) from being hijacked at #0 by
        // ultra-frequent non-spatial 1-edit typos (`你好`, `透过`) when the exact parse is
        // plausible (`best_exact_cond >= OBSCURE_EXACT_COND`).
        if spell_syl_count == 2
            && !s.is_spatial_fix
            && real_edits >= 1
            && best_exact_cond.is_finite()
            && best_exact_cond >= OBSCURE_EXACT_COND
        {
            s.item.misread = true;
            s.item.page_end = false;
            demoted_any = true;
            continue;
        }
        if !exact_coherent {
            continue;
        }
        if s.is_fix && !s.is_fix_sentence && cand_chars >= 3 {
            continue;
        }
        let chars = cand_chars as f32;
        let gap = s.cond - best_exact_cond;
        let plain_gain = match (s.plain, best_exact_plain.is_finite()) {
            (Some(ps), true) => Some(ps - best_exact_plain),
            _ => None,
        };
        // Protect coherent exact multi-syllable sentences from being hijacked at `#1` by a
        // non-spatial letter omission/insertion guess (`kuaidianlaibangwozhua` -> `快点来帮我转`
        // over `快点来帮我抓`), while keeping the guess reachable via `page_end` (`yianjiudong` ->
        // `一看就懂`) and preserving ultra-fluent everyday fixes (`wobuxingqu` -> `我不想去`).
        if !s.is_spatial_fix
            && real_edits >= 1
            && best_exact_plain_per_char > EDIT_EXACT_PLAIN_PER_CHAR
            && best_exact_cond_per_char > -1.25
            && plain_gain.is_none_or(|pg| pg < 9.5)
            && s.plain.is_none_or(|ps| ps / chars < -4.5)
            && !readings.has_same_len_reading(&s.item.simplified, raw_letters.len())
        {
            s.item.page_end = true;
            page_ended_any = true;
            continue;
        }
        let need_blowout_gain = if real_edits >= 2 {
            EDIT_BLOWOUT_TWO_EDIT_PLAIN_GAIN
        } else {
            EDIT_BLOWOUT_PLAIN_GAIN
        };
        let same_or_longer = cand_chars >= best_exact_chars
            || s.plain
                .is_some_and(|ps| (ps / chars) - best_exact_plain_per_char >= 2.0);
        let plain_blowout = same_or_longer
            && cand_chars >= 2
            && s.plain.is_some_and(|ps| {
                let ppc = ps / chars;
                plain_gain.is_some_and(|pg| {
                    (pg >= need_blowout_gain && ppc >= EDIT_BLOWOUT_PLAIN_PER_CHAR && gap >= 0.0)
                        || (real_edits <= 1 && pg >= need_blowout_gain + 2.0 && ppc >= -4.5)
                })
            });
        let low_conf = !plain_blowout
            && ((real_edits <= 1
                && gap < EDIT_COND_GAP
                && ((s.cond < EDIT_COND_FLOOR && (s.cond / chars) < EDIT_COND_PER_CHAR)
                    || gap < -1.5
                    || (s.matched.cut_short > 0 && gap < 0.0)
                    || plain_gain.is_some_and(|pg| pg < EDIT_WEAK_PLAIN_GAIN)))
                || (real_edits >= 2 && gap < TWO_EDIT_COND_GAP));
        if low_conf {
            s.item.misread = true;
            s.item.page_end = false;
            demoted_any = true;
        }
    }
    if demoted_any {
        *clean_count = stable_partition_clean(order, pool);
    }
    if page_ended_any && *clean_count > 1 {
        let n_clean = (*clean_count).min(order.len());
        let mut head = Vec::with_capacity(n_clean);
        let mut tail = Vec::new();
        for &idx in order.iter().take(n_clean) {
            if pool[idx].item.page_end {
                tail.push(idx);
            } else {
                head.push(idx);
            }
        }
        head.extend(tail);
        order[..n_clean].copy_from_slice(&head);
    }
}

fn demote_disabled_fuzzy(
    pool: &mut [ScoredItem],
    order: &mut Vec<usize>,
    clean_count: &mut usize,
    syl_count: usize,
    has_whole_word: bool,
) {
    let mut top_exact_pos: Option<usize> = None;
    let mut best_exact_cond = f32::NEG_INFINITY;
    let mut best_exact_plain = f32::NEG_INFINITY;
    let mut best_exact_plain_per_char = f32::NEG_INFINITY;
    for (pos, &idx) in order.iter().enumerate() {
        let s = &pool[idx];
        if !s.item.misread && s.matched.is_exact_or_enabled_fuzzy() {
            top_exact_pos.get_or_insert(pos);
            best_exact_cond = best_exact_cond.max(s.cond);
            if let Some(ps) = s.plain {
                best_exact_plain = best_exact_plain.max(ps);
                let chars = s.item.simplified.chars().count().max(1) as f32;
                best_exact_plain_per_char = best_exact_plain_per_char.max(ps / chars);
            }
        }
    }
    let Some(exact_pos) = top_exact_pos else {
        return;
    };
    let need_cond = if syl_count >= 7 {
        DISABLED_FUZZY_LONG_RESCUE_COND_GAP
    } else {
        DISABLED_FUZZY_RESCUE_COND_GAP
    };
    let need_plain = if syl_count >= 7 {
        DISABLED_FUZZY_LONG_RESCUE_PLAIN_GAP
    } else {
        DISABLED_FUZZY_RESCUE_PLAIN_GAP
    };
    let mut demoted_fuzzy = false;
    let mut rescued_fuzzy_blowouts: Vec<usize> = Vec::new();
    for (pos, &idx) in order.iter().enumerate() {
        let s = &mut pool[idx];
        if s.item.rime.is_none() && !s.item.misread && s.matched.disabled_fuzzy > 0 {
            let clause_blowout = s.cond >= -0.5
                && best_exact_cond < -6.5
                && (s.cond - best_exact_cond >= 6.5)
                && s.plain.is_some_and(|ps| {
                    best_exact_plain.is_finite()
                        && ((syl_count >= 5 && (ps - best_exact_plain >= 10.0))
                            || (syl_count == 4 && (ps - best_exact_plain >= 12.5))
                            || (!has_whole_word
                                && syl_count <= 3
                                && best_exact_plain_per_char < -8.5
                                && (ps - best_exact_plain >= 9.5)))
                });
            let rescue_garbled = pos < exact_pos
                && (clause_blowout
                    || ((s.cond - best_exact_cond >= need_cond)
                        && s.plain.is_some_and(|ps| {
                            best_exact_plain.is_finite() && (ps - best_exact_plain >= need_plain)
                        })));
            if !rescue_garbled {
                s.item.misread = true;
                s.item.after_page1 = true;
                s.item.page_end = false;
                demoted_fuzzy = true;
            } else if s.matched.edits == 0
                && s.matched.disabled_fuzzy == 1
                && best_exact_cond < -12.0
                && s.cond - best_exact_cond >= 10.0
                && s.plain
                    .is_some_and(|ps| best_exact_plain.is_finite() && ps - best_exact_plain >= 10.0)
            {
                rescued_fuzzy_blowouts.push(idx);
            }
        }
    }
    if demoted_fuzzy {
        *clean_count = stable_partition_clean(order, pool);
    }
    if !rescued_fuzzy_blowouts.is_empty() && *clean_count > 1 {
        let n_clean = (*clean_count).min(order.len());
        let mut boosted_any = false;
        for f_idx in rescued_fuzzy_blowouts {
            let f_cond = pool[f_idx].cond;
            let best_edited_score = order
                .iter()
                .take(n_clean)
                .filter_map(|&idx| {
                    let o = &pool[idx];
                    (o.matched.edits >= 1 && o.cond < f_cond).then(|| o.combined_score())
                })
                .fold(f32::NEG_INFINITY, f32::max);
            if best_edited_score.is_finite() {
                pool[f_idx].apply_plain_now();
                let target = (pool[f_idx].score + DISABLED_FUZZY_CLAUSE_PENALTY)
                    .max(best_edited_score + 0.5);
                if target > pool[f_idx].score {
                    pool[f_idx].score = target;
                    boosted_any = true;
                }
            }
        }
        if boosted_any {
            let head_end = order[..n_clean]
                .iter()
                .take_while(|&&idx| pool[idx].plain_applied)
                .count();
            if head_end > 1 {
                order[..head_end].sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));
            }
        }
    }
}

fn defer_dominated_clones(pool: &mut [ScoredItem], order: &[usize]) {
    let top = order[0];
    let top_plain = pool[top].plain;
    let best_cond = pool[top].cond;
    let best_score = pool[top].combined_score();
    let top_is_word = pool[top].is_real_word;
    let top_is_fuzzy = pool[top].matched.enabled_fuzzy > 0;
    let mut kept_exact_under_fuzzy = false;

    let mut kept_prefix2: HashMap<String, i32> = HashMap::new();
    let mut kept_own_prefix2: HashMap<String, i32> = HashMap::new();
    let mut kept_stem: HashMap<String, i32> = HashMap::new();
    let mut kept_stem_best: HashMap<(usize, String), (f32, f32, Option<f32>)> = HashMap::new();

    let p0 = prefix2(&pool[top].item.simplified).to_owned();
    if !p0.is_empty() {
        kept_prefix2.insert(p0.clone(), 1);
        if pool[top].is_own_gen() {
            kept_own_prefix2.insert(p0, 1);
        }
    }
    let top_chars = pool[top].item.simplified.chars().count();
    let st0 = stem_except_last(&pool[top].item.simplified).to_owned();
    if !st0.is_empty() {
        kept_stem.insert(st0.clone(), 1);
        kept_stem_best.insert((top_chars, st0), (best_cond, best_score, top_plain));
    }

    let top_is_strong_fix = !pool[top].item.misread
        && (best_cond >= -4.5 || best_cond / (top_chars.max(1) as f32) >= -1.0)
        && (pool[top].is_fix || pool[top].matched.edits > 0);
    for (pos_after_top, &idx) in order.iter().skip(1).enumerate() {
        let is_runner_up = pos_after_top == 0;
        if pool[idx].item.misread || pool[idx].is_real_word {
            continue;
        }
        let is_exact = pool[idx].matched.is_exact();
        let char_cnt = pool[idx].item.simplified.chars().count();
        let cond_gap = best_cond - pool[idx].cond;
        if top_is_strong_fix
            && char_cnt > top_chars
            && (pool[idx].item.rime.is_some() || cond_gap >= 1.0)
        {
            pool[idx].item.deferred = true;
            continue;
        }
        if (pool[top].is_fix || pool[top].matched.edits > 0) && is_exact {
            continue;
        }
        let is_own_gen = pool[idx].is_own_gen();
        let is_rime_zero = pool[idx].item.rime == Some(0);
        let p = prefix2(&pool[idx].item.simplified).to_owned();
        let st_s = stem_except_last(&pool[idx].item.simplified).to_owned();

        if top_is_fuzzy && is_exact && !kept_exact_under_fuzzy {
            kept_exact_under_fuzzy = true;
            if !p.is_empty() {
                *kept_prefix2.entry(p.clone()).or_insert(0) += 1;
                if is_own_gen {
                    *kept_own_prefix2.entry(p).or_insert(0) += 1;
                }
            }
            if !st_s.is_empty() {
                *kept_stem.entry(st_s.clone()).or_insert(0) += 1;
                kept_stem_best.entry((char_cnt, st_s)).or_insert((
                    pool[idx].cond,
                    pool[idx].combined_score(),
                    pool[idx].plain,
                ));
            }
            continue;
        }

        // Fast path when `plain()` was skipped for an unambiguous top candidate or a hopelessly
        // low-cond synthetic tail candidate: defer clearly dominated synthetic clones by `cond_gap`.
        // Protect the immediate runner-up (`pos == 1`) unless it is far behind (`cond_gap >= 5.5`)
        // so genuine Top-3 homophone alternatives (`立秋以后` vs `力求以后`, `处理它` vs `处理他`)
        // stay on Page 1.
        let (Some(top_plain_v), Some(cur_plain)) = (top_plain, pool[idx].plain) else {
            let min_cond = if is_runner_up || is_rime_zero {
                5.5
            } else {
                3.5
            };
            let stem_dom = !is_runner_up
                && !st_s.is_empty()
                && kept_stem_best
                    .get(&(char_cnt, st_s.clone()))
                    .is_some_and(|&(stem_cond, _, _)| stem_cond - pool[idx].cond >= 2.2);
            if stem_dom || cond_gap >= min_cond {
                pool[idx].item.deferred = true;
            } else {
                if !p.is_empty() {
                    *kept_prefix2.entry(p.clone()).or_insert(0) += 1;
                    if is_own_gen {
                        *kept_own_prefix2.entry(p).or_insert(0) += 1;
                    }
                }
                if !st_s.is_empty() {
                    *kept_stem.entry(st_s.clone()).or_insert(0) += 1;
                    kept_stem_best.entry((char_cnt, st_s)).or_insert((
                        pool[idx].cond,
                        pool[idx].combined_score(),
                        pool[idx].plain,
                    ));
                }
            }
            continue;
        };

        let plain_gap = top_plain_v - cur_plain;
        let lm_gap = cond_gap + PLAIN_WEIGHT * plain_gap;
        let score_gap = best_score - pool[idx].combined_score();
        let chars = char_cnt.max(1) as f32;
        let plain_per_char = cur_plain / chars;

        let top_plain_per_char = top_plain_v / (top_chars.max(1) as f32);
        let top_uncertain = best_cond < -2.8 && top_plain_per_char < -6.3;
        let protect_uncertain_rime = top_chars >= 6
            && top_uncertain
            && pool[idx].item.rime.is_some_and(|r| r <= 2)
            && is_exact;
        let composed_plain_margin = if protect_uncertain_rime {
            5.0
        } else {
            SENTENCE_CLONE_PLAIN_MARGIN
        };
        let secondary_cond_margin = if protect_uncertain_rime && plain_gap < 5.0 {
            6.0
        } else {
            SENTENCE_CLONE_SECONDARY_COND_MARGIN
        };
        let defer_composed = ((cond_gap >= SENTENCE_CLONE_COND_MARGIN
            && plain_gap >= composed_plain_margin
            && lm_gap >= SENTENCE_CLONE_LM_MARGIN
            && plain_per_char
                <= if is_rime_zero {
                    -6.5
                } else {
                    SENTENCE_CLONE_PLAIN_PER_CHAR
                })
            && (!is_rime_zero || score_gap >= SENTENCE_CLONE_LM_MARGIN))
            || (!is_rime_zero
                && cond_gap >= secondary_cond_margin
                && plain_per_char <= SENTENCE_CLONE_SECONDARY_PLAIN_PER_CHAR);
        let defer_word_top = top_is_word
            && score_gap >= WORD_TOP_CLONE_SCORE_MARGIN
            && plain_per_char <= SENTENCE_CLONE_PLAIN_PER_CHAR;

        let kp = kept_prefix2.get(&p).copied().unwrap_or(0);
        let kop = kept_own_prefix2.get(&p).copied().unwrap_or(0);
        let ks = kept_stem.get(&st_s).copied().unwrap_or(0);

        // Defer dominated near-duplicate tail-char clones (identical `(n-1)`-char prefix and
        // same length) without requiring a low average `plain_per_char`, since long fluent stems
        // dilute the penalty of a single bad trailing homophone (e.g. `编程了` vs `编程乐`).
        // Require a wider margin on the immediate runner-up (`pos == 1`) so plausible Top-3
        // alternatives (`处理它` vs `处理他`, `一路变换` vs `一路变幻`) are never evicted.
        let defer_tail_clone = !st_s.is_empty()
            && kept_stem_best.get(&(char_cnt, st_s.clone())).is_some_and(
                |&(stem_cond, stem_score, stem_plain)| {
                    let s_cond_gap = stem_cond - pool[idx].cond;
                    let s_score_gap = stem_score - pool[idx].combined_score();
                    let s_plain_gap = stem_plain.map_or(0.0, |sp| sp - cur_plain);
                    if is_runner_up {
                        s_score_gap >= 4.2 && s_cond_gap >= 3.5 && plain_per_char <= -4.8
                    } else if is_exact
                        && pool[idx].item.rime.is_some_and(|r| r <= 1)
                        && s_cond_gap < 2.0
                    {
                        false
                    } else {
                        s_score_gap >= 2.2
                            || (s_cond_gap >= 2.8 && s_score_gap >= 1.0)
                            || (s_plain_gap >= 2.5 && s_score_gap >= 1.2)
                    }
                },
            );

        // Never defer a distinct-prefix2 generated alternative (`jiwuchuzhu` -> `即无处住` /
        // `既无出主`) when `#1` itself has weak conditional probability (`best_cond < -2.5`) and
        // the generated candidate beats `#1` on `cond` by >= 1.5 nats.
        let distinct_better_cond_gen =
            is_own_gen && kp == 0 && best_cond < -2.5 && cond_gap <= -1.5;
        let defer_own_clone = is_own_gen
            && !distinct_better_cond_gen
            && !p.is_empty()
            && ((score_gap >= 0.5
                && plain_gap >= 0.0
                && ((kop >= 1 && plain_per_char <= -5.2) || (kp >= 1 && plain_per_char <= -5.6)))
                || (score_gap >= 1.0
                    && ((kp >= 1 && plain_per_char <= -6.2)
                        || (plain_gap >= 4.0 && plain_per_char <= -5.8)))
                || (!st_s.is_empty()
                    && ks >= 1
                    && plain_per_char <= -4.2
                    && plain_gap >= -1.5
                    && (chars >= 6.0 || cond_gap >= 1.0)));
        let defer_fuzzy_clone = !is_own_gen
            && !is_rime_zero
            && pool[idx].matched.enabled_fuzzy > 0
            && score_gap >= 0.5
            && ((!st_s.is_empty() && ks >= 1 && plain_per_char <= -5.2 && plain_gap >= 0.0)
                || (!p.is_empty() && kp >= 1 && plain_gap >= 3.0 && plain_per_char <= -5.6));

        if defer_composed
            || defer_word_top
            || defer_tail_clone
            || defer_own_clone
            || defer_fuzzy_clone
        {
            pool[idx].item.deferred = true;
        } else {
            if !p.is_empty() {
                *kept_prefix2.entry(p.clone()).or_insert(0) += 1;
                if is_own_gen {
                    *kept_own_prefix2.entry(p).or_insert(0) += 1;
                }
            }
            if !st_s.is_empty() {
                *kept_stem.entry(st_s.clone()).or_insert(0) += 1;
                kept_stem_best.entry((char_cnt, st_s)).or_insert((
                    pool[idx].cond,
                    pool[idx].combined_score(),
                    pool[idx].plain,
                ));
            }
        }
    }
}

fn has_surviving_alt_split(rime_alt_split: &[bool], rime_matches: &[MatchResult]) -> bool {
    rime_matches.iter().enumerate().any(|(i, m)| {
        rime_alt_split.get(i).copied().unwrap_or(false) && m.is_exact_or_enabled_fuzzy()
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_dup_rime_fix(
    pool: &mut [ScoredItem],
    rime_to_pool: &[Option<usize>],
    raw_score: &[f32],
    fdi: usize,
    spatial: bool,
    is_primary: bool,
    primary_fix_dup_rime_idx: &mut Option<usize>,
    dump: Option<&mut ChineseRankDump>,
) {
    let pool_idx = rime_to_pool.get(fdi).copied().flatten();
    if spatial {
        if let Some(pi) = pool_idx {
            pool[pi].is_spatial_fix = true;
        }
    }
    if is_primary {
        *primary_fix_dup_rime_idx = pool_idx;
        if let Some(fx) = dump.and_then(|d| d.fix.as_mut()) {
            fx.cond = raw_score[fdi];
            fx.scored = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_scored_item(text: &str, rime_idx: i32) -> ScoredItem {
        ScoredItem {
            item: Item {
                candidate: Candidate::new(text.to_owned()),
                rime: Some(rime_idx),
                simplified: text.to_owned(),
                misread: false,
                after_page1: false,
                deferred: false,
                page_end: false,
                exact_split: false,
                code: String::new(),
            },
            cond: -2.0,
            score: -2.0,
            is_real_word: true,
            is_fix: false,
            is_fix_sentence: false,
            is_learned_fix: false,
            is_spatial_fix: false,
            spatial_boosted: false,
            also_generated: false,
            is_extra_tail: false,
            matched: MatchResult::default(),
            plain: Some(-5.0),
            plain_scale: 1.0,
            plain_applied: false,
        }
    }

    #[test]
    fn skipped_non_exact_alt_split_keeps_dup_fix_pool_index_and_alt_split_flag_accurate() {
        // Rime entries:
        // 0: 虐 (exact, kept -> pool[0])
        // 1: 女儿 (non-exact alt split with edits=1, skipped -> None)
        // 2: 疟 (exact, kept -> pool[1])
        let rime_alt_split = [false, true, false];
        let rime_matches = [
            MatchResult::default(),
            MatchResult {
                edits: 1,
                ..Default::default()
            },
            MatchResult::default(),
        ];
        assert!(
            !has_surviving_alt_split(&rime_alt_split, &rime_matches),
            "skipped non-exact alt split must not activate has_actual_alt_split"
        );

        let exact_alt_matches = [
            MatchResult::default(),
            MatchResult::default(),
            MatchResult::default(),
        ];
        assert!(
            has_surviving_alt_split(&rime_alt_split, &exact_alt_matches),
            "exact surviving alt split must activate has_actual_alt_split"
        );

        let mut pool = vec![dummy_scored_item("虐", 0), dummy_scored_item("疟", 2)];
        let rime_to_pool = [Some(0), None, Some(1)];
        let raw_score = [-1.5f32, -0.8, -2.3];

        // Case A: duplicate spatial + primary fix matches rime index 2 (past the skipped index 1).
        // Must resolve via rime_to_pool[2] -> pool[1] without OOB panic or mutating pool[0],
        // and still read raw_score[2] for dump.fix.cond.
        let mut dump = ChineseRankDump {
            fix: Some(DumpFixCandidate {
                text: "疟".to_owned(),
                simplified: "疟".to_owned(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut primary_dup = None;
        apply_dup_rime_fix(
            &mut pool,
            &rime_to_pool,
            &raw_score,
            2,
            true,
            true,
            &mut primary_dup,
            Some(&mut dump),
        );
        assert_eq!(primary_dup, Some(1));
        assert!(!pool[0].is_spatial_fix);
        assert!(pool[1].is_spatial_fix);
        let fx = dump.fix.as_ref().unwrap();
        assert!(fx.scored);
        assert!((fx.cond - (-2.3)).abs() < 1e-6);

        // Case B: duplicate spatial + primary fix matches the skipped rime index 1 itself.
        // Must leave pool untouched, set primary_dup = None, and still record raw_score[1].
        let mut dump_skipped = ChineseRankDump {
            fix: Some(DumpFixCandidate {
                text: "女儿".to_owned(),
                simplified: "女儿".to_owned(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut primary_dup_skipped = Some(0);
        apply_dup_rime_fix(
            &mut pool,
            &rime_to_pool,
            &raw_score,
            1,
            true,
            true,
            &mut primary_dup_skipped,
            Some(&mut dump_skipped),
        );
        assert_eq!(primary_dup_skipped, None);
        assert!(!pool[0].is_spatial_fix);
        let fx_s = dump_skipped.fix.as_ref().unwrap();
        assert!(fx_s.scored);
        assert!((fx_s.cond - (-0.8)).abs() < 1e-6);
    }

    #[test]
    fn nine_key_learned_boost_excludes_non_exact_candidates_under_competing_splits() {
        let texts = vec![
            "月".to_owned(),
            "余额".to_owned(),
            "遇到".to_owned(),
            "与饿".to_owned(),
        ];
        let raw_plain = [-4.0f32, -4.0, -4.0, -4.0];
        let job = Job {
            rime: texts.clone(),
            rime_index: vec![0, 1, 2, 3],
            rime_sentence: vec![false, false, false, true],
            rime_learned: vec![false, true, true, true],
            rime_alt_split: vec![false, false, false, false],
            rime_exact_word: vec![true, true, false, false],
            ..Default::default()
        };

        let scored = score_nine_key_candidates(&job, &texts, &raw_plain, false);
        assert_eq!(scored.len(), 4);

        // Learned exact word (`余额`) receives damped `p_scale` + `LEARNED_NINE_KEY_BOOST`.
        let expected_exact_learned = 0.75 * 0.5f32.powf(NINE_KEY_PLAIN_SCALE_EXP) * -4.0
            - RANK_WEIGHT * 1.0f32.ln_1p()
            + LEARNED_NINE_KEY_BOOST;
        assert!(
            (scored[1].0 - expected_exact_learned).abs() < 1e-5,
            "learned exact word score mismatch: got {}, expected {}",
            scored[1].0,
            expected_exact_learned
        );
        assert!(scored[1].1.exact_split);

        // Learned non-exact abbreviation (`遇到`) must NOT receive `p_scale` or `LEARNED_NINE_KEY_BOOST`.
        let expected_abbr = 0.75 * -4.0 - RANK_WEIGHT * 2.0f32.ln_1p();
        assert!(
            (scored[2].0 - expected_abbr).abs() < 1e-5,
            "learned non-exact abbr unexpectedly boosted: got {}, expected {}",
            scored[2].0,
            expected_abbr
        );
        assert!(!scored[2].1.exact_split);

        // Learned synthetic sentence (`与饿`) must NOT receive `p_scale` or `LEARNED_NINE_KEY_BOOST`.
        let expected_sent = 0.75 * -4.0 - RANK_WEIGHT * 3.0f32.ln_1p() - SYNTHETIC_SENTENCE_PENALTY;
        assert!(
            (scored[3].0 - expected_sent).abs() < 1e-5,
            "learned synthetic sentence unexpectedly boosted: got {}, expected {}",
            scored[3].0,
            expected_sent
        );
        assert!(!scored[3].1.exact_split);
        assert!(scored[3].1.candidate.sentence);
    }
}
