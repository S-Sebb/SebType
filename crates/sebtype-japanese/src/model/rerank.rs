//! Neural LM conversion and candidate-list reranking, diff-span extraction, and beam generation
//! for [`crate::model::JapaneseModel`]. Apache-2.0, SebType.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrd};

use sebtype_core::Candidate;
use sebtype_lm::{JaLm, Text};

use crate::dict::{is_katakana_text, utf8_char_count};
use crate::lattice::BunsetsuSegment;

use super::state::{
    beam_width, desc_f32, extract_after_suffix, generated_length_plausible,
    generated_reading_consistent, has_japanese_text, has_kanji_text, kana_count, own_penalty,
    plain_count, plain_weight, rank_weight, score_count, ConversionOutcome, Item, Job,
    DEFAULT_ALONE_COST_SCALE, DEFAULT_COST_SCALE, MAX_SCORE_KANA, SESSION_BOOST,
};

fn build_diff_after(common_suffix_segs: &[BunsetsuSegment], job_after: &str) -> String {
    if job_after.is_empty() {
        return String::new();
    }
    if common_suffix_segs.is_empty() {
        return job_after.to_owned();
    }
    let mut joined = String::new();
    for seg in common_suffix_segs {
        joined.push_str(&seg.surface);
    }
    joined.push_str(job_after);
    extract_after_suffix(&joined)
}
use super::{
    JapaneseModelPaths, JapaneseRankBaseCandidate, JapaneseRankDump, JapaneseRankGenCandidate,
};

fn diff_has_both_kanji(sa: &[BunsetsuSegment], sb: &[BunsetsuSegment]) -> bool {
    let mn = sa.len().min(sb.len());
    let mut ps = 0usize;
    while ps < mn && sa[ps].reading == sb[ps].reading && sa[ps].surface == sb[ps].surface {
        ps += 1;
    }
    let mut ss = 0usize;
    while ps + ss < mn
        && sa[sa.len() - 1 - ss].reading == sb[sb.len() - 1 - ss].reading
        && sa[sa.len() - 1 - ss].surface == sb[sb.len() - 1 - ss].surface
    {
        ss += 1;
    }
    let mut da = String::new();
    let mut db = String::new();
    for seg in &sa[ps..sa.len() - ss] {
        da.push_str(&seg.surface);
    }
    for seg in &sb[ps..sb.len() - ss] {
        db.push_str(&seg.surface);
    }
    let da_b = da.as_bytes();
    let db_b = db.as_bytes();
    let mut p = 0usize;
    while p < da_b.len() && p < db_b.len() && da_b[p] == db_b[p] {
        p += 1;
    }
    while p > 0 && (!da.is_char_boundary(p) || !db.is_char_boundary(p)) {
        p -= 1;
    }
    let mut s = 0usize;
    while s < da_b.len() - p
        && s < db_b.len() - p
        && da_b[da_b.len() - 1 - s] == db_b[db_b.len() - 1 - s]
    {
        s += 1;
    }
    while s > 0 && (!da.is_char_boundary(da.len() - s) || !db.is_char_boundary(db.len() - s)) {
        s -= 1;
    }
    let ta = &da[p..da.len() - s];
    let tb = &db[p..db.len() - s];
    has_kanji_text(ta) && has_kanji_text(tb)
}

pub(super) fn rank_conversion(
    model: &mut JaLm,
    paths: &JapaneseModelPaths,
    rev_now: &AtomicU64,
    job: &Job,
    dump: Option<&mut JapaneseRankDump>,
) -> Result<ConversionOutcome, String> {
    let mut out = ConversionOutcome::default();
    if job.conversions.is_empty() {
        return Ok(out);
    }

    let alone = !has_japanese_text(&job.context) && job.after.is_empty();
    let r_w = rank_weight(paths, alone);
    let o_pen = own_penalty(paths, alone);
    let base_cost0 = job.conversions[0].total_cost;

    let mut score_ctx = job.context.clone();
    let mut score_typed = job.typed.clone();
    let mut eff_after = job.after.clone();
    let mut active_idx: Vec<usize> = Vec::new();
    let mut score_cands: Vec<String> = Vec::new();
    let mut used_diff_span = false;

    if job.conversions.len() >= 2 && job.conversions[0].segments.len() >= 2 {
        let s0 = &job.conversions[0].segments;
        let mut rival_idx = 1usize;
        if job.conversions.len() >= 3 && !diff_has_both_kanji(s0, &job.conversions[1].segments) {
            if let Some(ri) = job
                .conversions
                .iter()
                .enumerate()
                .skip(2)
                .find_map(|(ri, conv)| diff_has_both_kanji(s0, &conv.segments).then_some(ri))
            {
                rival_idx = ri;
            }
        }
        let s1 = &job.conversions[rival_idx].segments;
        let min01 = s0.len().min(s1.len());

        let mut pref_segs = 0usize;
        while pref_segs < min01
            && s0[pref_segs].reading == s1[pref_segs].reading
            && s0[pref_segs].surface == s1[pref_segs].surface
        {
            pref_segs += 1;
        }
        let mut suff_segs = 0usize;
        while pref_segs + suff_segs < min01
            && s0[s0.len() - 1 - suff_segs].reading == s1[s1.len() - 1 - suff_segs].reading
            && s0[s0.len() - 1 - suff_segs].surface == s1[s1.len() - 1 - suff_segs].surface
        {
            suff_segs += 1;
        }

        if pref_segs > 0 || suff_segs > 0 {
            let mut pref_surf = String::new();
            for seg in &s0[..pref_segs] {
                pref_surf.push_str(&seg.surface);
            }
            let mut diff_read = String::new();
            for seg in &s0[pref_segs..s0.len() - suff_segs] {
                diff_read.push_str(&seg.reading);
            }
            let mut include_suff = 0usize;
            if suff_segs > 0 && kana_count(&diff_read) <= 6 {
                let next_seg = &s0[s0.len() - suff_segs];
                if kana_count(&next_seg.reading) <= 4 {
                    diff_read.push_str(&next_seg.reading);
                    include_suff = 1;
                }
            }
            let diff_kana = kana_count(&diff_read);
            if !diff_read.is_empty() && diff_kana <= 9 {
                score_ctx = format!("{}{}", job.context, pref_surf);
                score_typed = diff_read;
                let local_has_ctx = has_japanese_text(&score_ctx);
                let max_cands = if diff_kana > 6 && job.kana_len >= 10 {
                    2
                } else if local_has_ctx && diff_kana <= 5 {
                    score_count(paths, false).max(4) as usize
                } else {
                    3
                };
                for (i, conv) in job.conversions.iter().enumerate() {
                    if active_idx.len() >= max_cands {
                        break;
                    }
                    let cs = &conv.segments;
                    if cs.len() < pref_segs + suff_segs {
                        continue;
                    }
                    let match_pref = (0..pref_segs)
                        .all(|p| cs[p].reading == s0[p].reading && cs[p].surface == s0[p].surface);
                    let match_suff = match_pref
                        && (0..suff_segs).all(|sf| {
                            cs[cs.len() - 1 - sf].reading == s0[s0.len() - 1 - sf].reading
                                && cs[cs.len() - 1 - sf].surface == s0[s0.len() - 1 - sf].surface
                        });
                    if !match_suff {
                        continue;
                    }
                    let mut sub = String::new();
                    for seg in &cs[pref_segs..cs.len() - (suff_segs - include_suff)] {
                        sub.push_str(&seg.surface);
                    }
                    active_idx.push(i);
                    score_cands.push(sub);
                }
                used_diff_span = active_idx.len() >= 2;
                if used_diff_span && !job.after.is_empty() {
                    let rem_suff = suff_segs - include_suff;
                    eff_after = build_diff_after(&s0[s0.len() - rem_suff..], &job.after);
                }
            } else if diff_kana > 9 {
                let (mut i0, mut i1) = (pref_segs, pref_segs);
                let (mut rb0, mut rb1) = (0usize, 0usize);
                let (end0, end1) = (s0.len() - suff_segs, s1.len() - suff_segs);
                let (mut sub0, mut sub1, mut sub_read) =
                    (String::new(), String::new(), String::new());
                while i0 < end0 && i1 < end1 {
                    if rb0 <= rb1 {
                        rb0 += s0[i0].reading.len();
                        sub_read.push_str(&s0[i0].reading);
                        sub0.push_str(&s0[i0].surface);
                        i0 += 1;
                    } else {
                        rb1 += s1[i1].reading.len();
                        sub1.push_str(&s1[i1].surface);
                        i1 += 1;
                    }
                    if rb0 == rb1 && rb0 > 0 {
                        if sub0 != sub1 {
                            break;
                        }
                        pref_surf.push_str(&sub0);
                        sub0.clear();
                        sub1.clear();
                        sub_read.clear();
                    }
                }
                let sub_kana = kana_count(&sub_read);
                if !sub_read.is_empty() && sub0 != sub1 && sub_kana <= 8 {
                    score_ctx = format!("{}{}", job.context, pref_surf);
                    score_typed = sub_read;
                    let mut tail_segs: Vec<BunsetsuSegment> = Vec::new();
                    if i0 < s0.len() {
                        tail_segs.extend_from_slice(&s0[i0..]);
                    }
                    eff_after = build_diff_after(&tail_segs, &job.after);
                    active_idx = vec![0, rival_idx];
                    score_cands = vec![sub0, sub1];
                    used_diff_span = true;
                }
            }
        } else if job.kana_len > 8 {
            let (mut i0, mut i1) = (0usize, 0usize);
            let (mut rb0, mut rb1) = (0usize, 0usize);
            let (mut sub0, mut sub1, mut sub_read) = (String::new(), String::new(), String::new());
            while i0 < s0.len() && i1 < s1.len() {
                if rb0 <= rb1 {
                    rb0 += s0[i0].reading.len();
                    sub_read.push_str(&s0[i0].reading);
                    sub0.push_str(&s0[i0].surface);
                    i0 += 1;
                } else {
                    rb1 += s1[i1].reading.len();
                    sub1.push_str(&s1[i1].surface);
                    i1 += 1;
                }
                if rb0 == rb1 && rb0 > 0 {
                    if sub0 != sub1 {
                        break;
                    }
                    sub0.clear();
                    sub1.clear();
                    sub_read.clear();
                }
            }
            let sub_kana = kana_count(&sub_read);
            if !sub_read.is_empty() && sub0 != sub1 && sub_kana <= 8 {
                score_ctx = job.context.clone();
                score_typed = sub_read;
                let mut tail_segs: Vec<BunsetsuSegment> = Vec::new();
                if i0 < s0.len() {
                    tail_segs.extend_from_slice(&s0[i0..]);
                }
                eff_after = build_diff_after(&tail_segs, &job.after);
                active_idx = vec![0, rival_idx];
                score_cands = vec![sub0, sub1];
                used_diff_span = true;
            }
        }
    }

    if !used_diff_span {
        active_idx.clear();
        score_cands.clear();
        eff_after = job.after.clone();
        if beam_width(paths, false) == 0
            && job.conversions.len() >= 2
            && ((job.conversions[0].has_fallback && job.kana_len > 8)
                || (job.kana_len > 16 && (job.conversions[1].total_cost - base_cost0) > 450))
        {
            out.win_index = Some(0);
            out.segments = job.conversions[0].segments.clone();
            return Ok(out);
        }
        let short_single_seg = job.conversions[0].segments.len() == 1
            && (job.kana_len <= 5 || (!alone && job.kana_len <= 6));
        let pc_cap = 5usize.max(score_count(paths, false) as usize);
        let max_cands = if short_single_seg {
            job.conversions.len().min(pc_cap)
        } else if job.kana_len > 8 {
            2.min(job.conversions.len())
        } else {
            job.conversions.len().min(3)
        };
        for (i, conv) in job.conversions.iter().take(max_cands).enumerate() {
            active_idx.push(i);
            score_cands.push(conv.text.clone());
        }
    }

    let score_kana = kana_count(&score_typed);
    let use_cond = score_kana > 0 && score_kana <= MAX_SCORE_KANA;
    let local_alone = !has_japanese_text(&score_ctx) && eff_after.is_empty();
    let eff_r_w = if used_diff_span {
        rank_weight(paths, local_alone)
    } else {
        r_w
    };
    let eff_cost_scale = if local_alone {
        DEFAULT_ALONE_COST_SCALE
    } else {
        DEFAULT_COST_SCALE
    };

    let beam = beam_width(paths, false);
    let looks_typo_or_oov = job.conversions[0].has_fallback
        || job.conversions[0].total_cost > (job.kana_len as i32) * 2450 + 2000;
    let need_gen =
        !used_diff_span && use_cond && beam > 0 && looks_typo_or_oov && job.kana_len <= 20;

    let mut session_conv_scored: Vec<(usize, (String, f32))> = Vec::new();
    if !used_diff_span {
        for (text, w) in &job.session_inject {
            if score_cands.iter().any(|c| c == text) {
                continue;
            }
            let s_idx = score_cands.len();
            score_cands.push(text.clone());
            session_conv_scored.push((s_idx, (text.clone(), *w)));
        }
    }

    let raw_scores = if use_cond {
        if need_gen {
            model.score(&score_ctx, &score_typed, &score_cands)?
        } else {
            model.score_fast(&score_ctx, &score_typed, &score_cands)?
        }
    } else {
        model.plain(&score_ctx, &score_cands)?
    };

    let session_weight_of =
        |text: &str| -> f32 { job.session_weights.get(text).copied().unwrap_or(0.0) };

    struct Scored {
        conv_idx: Option<usize>,
        text: String,
        score_span: String,
        score: f32,
    }
    let mut pool: Vec<Scored> =
        Vec::with_capacity(active_idx.len() + session_conv_scored.len() + 4);
    for (k, &idx) in active_idx.iter().enumerate() {
        let lp = raw_scores
            .get(k)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(-1e6);
        let cost_diff = (job.conversions[idx].total_cost - base_cost0).max(0) as f32;
        let prior = eff_r_w * (idx as f32).ln_1p() + cost_diff / eff_cost_scale;
        let c_text = &job.conversions[idx].text;
        let boost = SESSION_BOOST * session_weight_of(c_text);
        pool.push(Scored {
            conv_idx: Some(idx),
            text: c_text.clone(),
            score_span: score_cands[k].clone(),
            score: lp - prior + boost,
        });
    }
    for (s_idx, (text, w)) in session_conv_scored {
        let lp = raw_scores
            .get(s_idx)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(-1e6);
        let score_span = text.clone();
        pool.push(Scored {
            conv_idx: None,
            text,
            score_span,
            score: lp + SESSION_BOOST * w,
        });
    }

    let mut generated: Vec<Text> = Vec::new();
    if need_gen {
        let max_chars = (job.kana_len + 3).min(22);
        generated = model.generate(&score_ctx, &score_typed, beam as usize, max_chars)?;
        if rev_now.load(AtomicOrd::Relaxed) != job.rev {
            return Ok(out);
        }
        for g in &generated {
            let dup = pool.iter().any(|s| s.text == g.text);
            let ok_len = generated_length_plausible(&g.text, job.kana_len, false);
            let ok_kata = !job.katakana_mode || is_katakana_text(&g.text);
            if !dup && ok_len && ok_kata && g.log_prob.is_finite() {
                pool.push(Scored {
                    conv_idx: None,
                    text: g.text.clone(),
                    score_span: g.text.clone(),
                    score: g.log_prob - o_pen,
                });
            }
        }
    }

    let mut order: Vec<usize> = (0..pool.len()).collect();
    order.sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));

    if use_cond && !eff_after.is_empty() && order.len() > 1 {
        let n_aft = order.len().min(6);
        let after_slice = [eff_after.clone()];
        for &idx in &order[..n_aft] {
            if rev_now.load(AtomicOrd::Relaxed) != job.rev {
                return Ok(out);
            }
            let full_ctx = format!("{}{}", score_ctx, pool[idx].score_span);
            let vals = model.plain(&full_ctx, &after_slice)?;
            if let Some(&val) = vals.first().filter(|v| v.is_finite()) {
                pool[idx].score += val;
            }
        }
        order[..n_aft].sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));
    }

    let k_pl = plain_count(paths);
    let mut plain_scores: HashMap<String, f32> = HashMap::new();
    if use_cond
        && k_pl > 0
        && order.len() > 1
        && (plain_weight(paths, false) > 0.0 || plain_weight(paths, true) > 0.0)
    {
        let n_pl = order.len().min(k_pl as usize);
        let best: Vec<String> = order[..n_pl]
            .iter()
            .map(|&idx| pool[idx].text.clone())
            .collect();
        let pl = model.plain(&score_ctx, &best)?;
        for (j, &val) in pl.iter().enumerate() {
            if val.is_finite() {
                plain_scores.insert(best[j].clone(), val);
                let idx = order[j];
                pool[idx].score += plain_weight(paths, pool[idx].conv_idx.is_none()) * val;
            }
        }
        order[..n_pl].sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));
    }

    if let Some(d) = dump {
        d.ranked = true;
        d.touch = false;
        d.conversion = true;
        d.alone = alone;
        d.kana_len = job.kana_len as i32;
        d.reading = job.reading.clone();
        d.context = job.context.clone();
        for (i, conv) in job.conversions.iter().enumerate() {
            let act_pos = active_idx.iter().position(|&ai| ai == i);
            let is_scored = act_pos.is_some();
            let cond_val = act_pos
                .and_then(|pos| raw_scores.get(pos).copied())
                .unwrap_or(0.0);
            d.base.push(JapaneseRankBaseCandidate {
                index: i as i32,
                text: conv.text.clone(),
                lattice_cost: conv.total_cost,
                learned: conv.learned,
                my_word: conv.my_word,
                scored: is_scored,
                cond: cond_val,
                plain: plain_scores.get(&conv.text).copied().unwrap_or(0.0),
            });
        }
        for (i, g) in generated.iter().enumerate() {
            let ok_len = generated_length_plausible(&g.text, job.kana_len, false)
                && (!job.katakana_mode || is_katakana_text(&g.text));
            d.generated.push(JapaneseRankGenCandidate {
                index: i as i32,
                text: g.text.clone(),
                cond: g.log_prob,
                plain: plain_scores.get(&g.text).copied().unwrap_or(0.0),
                accepted: ok_len,
            });
        }
    }

    if order.is_empty() {
        return Ok(out);
    }
    let win = &pool[order[0]];
    if let Some(conv_idx) = win.conv_idx {
        out.win_index = Some(conv_idx);
        out.segments = job.conversions[conv_idx].segments.clone();
        let mut win_tail = String::new();
        for seg in out.segments.iter().skip(1) {
            win_tail.push_str(&seg.surface);
        }
        let mut push_seg0 = |cand_text: &str| {
            let s0_alt = if out.segments.len() == 1 {
                cand_text.to_owned()
            } else if !win_tail.is_empty()
                && cand_text.len() > win_tail.len()
                && cand_text.ends_with(&win_tail)
            {
                cand_text[..cand_text.len() - win_tail.len()].to_owned()
            } else {
                String::new()
            };
            if !s0_alt.is_empty()
                && s0_alt != out.segments[0].surface
                && !out.first_seg_boost.contains(&s0_alt)
            {
                out.first_seg_boost.push(s0_alt);
            }
        };
        for &idx in order.iter().skip(1) {
            push_seg0(&pool[idx].text);
        }
        for c in &job.conversions {
            push_seg0(&c.text);
        }
    } else {
        out.win_index = None;
        out.generated_surface = win.text.clone();
        for &idx in order.iter().skip(1) {
            out.first_seg_boost.push(pool[idx].text.clone());
        }
    }
    Ok(out)
}

pub(super) fn rank_list(
    model: &mut JaLm,
    paths: &JapaneseModelPaths,
    rev_now: &AtomicU64,
    job: &Job,
    dump: Option<&mut JapaneseRankDump>,
) -> Result<Vec<Item>, String> {
    let mut score_ctx = job.context.clone();
    let mut score_typed = job.typed.clone();
    let mut eff_after = job.after.clone();
    let alone = !has_japanese_text(&score_ctx) && eff_after.is_empty();
    let r_w = rank_weight(paths, alone);
    let o_pen = own_penalty(paths, alone);
    let cost_scale = if alone {
        DEFAULT_ALONE_COST_SCALE
    } else {
        DEFAULT_COST_SCALE
    };

    let mut active_base_idx: Vec<usize> = Vec::new();
    let mut score_cands: Vec<String> = Vec::new();
    let mut used_diff_span = false;

    if job.conversions.len() >= 2
        && job.base_texts.len() >= 2
        && job.conversions[0].text == job.base_texts[0]
        && job.conversions[1].text == job.base_texts[1]
        && job.conversions[0].segments.len() >= 2
    {
        let s0 = &job.conversions[0].segments;
        let s1 = &job.conversions[1].segments;
        let min01 = s0.len().min(s1.len());
        let mut pref_segs = 0usize;
        while pref_segs < min01
            && s0[pref_segs].reading == s1[pref_segs].reading
            && s0[pref_segs].surface == s1[pref_segs].surface
        {
            pref_segs += 1;
        }
        let mut suff_segs = 0usize;
        while pref_segs + suff_segs < min01
            && s0[s0.len() - 1 - suff_segs].reading == s1[s1.len() - 1 - suff_segs].reading
            && s0[s0.len() - 1 - suff_segs].surface == s1[s1.len() - 1 - suff_segs].surface
        {
            suff_segs += 1;
        }
        if pref_segs > 0 || suff_segs > 0 {
            let mut pref_surf = String::new();
            for seg in &s0[..pref_segs] {
                pref_surf.push_str(&seg.surface);
            }
            let mut diff_read = String::new();
            for seg in &s0[pref_segs..s0.len() - suff_segs] {
                diff_read.push_str(&seg.reading);
            }
            let mut include_suff = 0usize;
            if suff_segs > 0 && kana_count(&diff_read) <= 8 {
                let next_seg = &s0[s0.len() - suff_segs];
                if kana_count(&next_seg.reading) <= 5 {
                    diff_read.push_str(&next_seg.reading);
                    include_suff = 1;
                }
            }
            let diff_kana = kana_count(&diff_read);
            if !diff_read.is_empty() && diff_kana <= MAX_SCORE_KANA {
                score_ctx = format!("{}{}", job.context, pref_surf);
                score_typed = diff_read;
                let local_has_ctx = has_japanese_text(&score_ctx);
                let max_cands = if diff_kana > 6 {
                    2
                } else if local_has_ctx && diff_kana <= 5 {
                    4
                } else {
                    3
                };
                for (i, bt) in job.base_texts.iter().enumerate() {
                    if active_base_idx.len() >= max_cands {
                        break;
                    }
                    let Some(conv) = job.conversions.iter().find(|c| &c.text == bt) else {
                        continue;
                    };
                    let cs = &conv.segments;
                    if cs.len() < pref_segs + suff_segs {
                        continue;
                    }
                    let ok = (0..pref_segs)
                        .all(|p| cs[p].reading == s0[p].reading && cs[p].surface == s0[p].surface)
                        && (0..suff_segs).all(|sf| {
                            cs[cs.len() - 1 - sf].reading == s0[s0.len() - 1 - sf].reading
                                && cs[cs.len() - 1 - sf].surface == s0[s0.len() - 1 - sf].surface
                        });
                    if !ok {
                        continue;
                    }
                    let mut sub = String::new();
                    for seg in &cs[pref_segs..cs.len() - (suff_segs - include_suff)] {
                        sub.push_str(&seg.surface);
                    }
                    active_base_idx.push(i);
                    score_cands.push(sub);
                }
                used_diff_span = active_base_idx.len() >= 2;
                if used_diff_span && !job.after.is_empty() {
                    let rem_suff = suff_segs - include_suff;
                    eff_after = build_diff_after(&s0[s0.len() - rem_suff..], &job.after);
                }
            }
        }
    }

    if !used_diff_span {
        active_base_idx.clear();
        score_cands.clear();
        eff_after = job.after.clone();
        let max_cands = if job.kana_len > 12 {
            job.base_texts.len().min(2)
        } else {
            job.base_texts.len()
        };
        for (i, bt) in job.base_texts.iter().take(max_cands).enumerate() {
            active_base_idx.push(i);
            score_cands.push(bt.clone());
        }
    }

    let score_kana = kana_count(&score_typed);
    let use_cond = score_kana > 0 && score_kana <= MAX_SCORE_KANA;
    let local_alone = !has_japanese_text(&score_ctx) && eff_after.is_empty();
    let eff_r_w = if used_diff_span {
        rank_weight(paths, local_alone)
    } else {
        r_w
    };
    let eff_cost_scale = if local_alone {
        DEFAULT_ALONE_COST_SCALE
    } else {
        cost_scale
    };

    let beam = beam_width(paths, true);
    let allow_prefix = (2..=5).contains(&job.kana_len);
    let run_gen = !used_diff_span
        && use_cond
        && beam > 0
        && (allow_prefix || job.base_costs.is_empty())
        && (!job.pending_non_n || job.kana_len <= 5);

    let mut session_list_scored: Vec<(usize, (String, f32))> = Vec::new();
    if !used_diff_span {
        for (text, w) in &job.session_inject {
            if score_cands.iter().any(|c| c == text) {
                continue;
            }
            let s_idx = score_cands.len();
            score_cands.push(text.clone());
            session_list_scored.push((s_idx, (text.clone(), *w)));
        }
    }

    let raw_scores = if !score_cands.is_empty() {
        if use_cond {
            if run_gen {
                model.score(&score_ctx, &score_typed, &score_cands)?
            } else {
                model.score_fast(&score_ctx, &score_typed, &score_cands)?
            }
        } else {
            model.plain(&score_ctx, &score_cands)?
        }
    } else {
        Vec::new()
    };

    let session_weight_of =
        |text: &str| -> f32 { job.session_weights.get(text).copied().unwrap_or(0.0) };

    struct Scored {
        item: Item,
        score_span: String,
        score: f32,
    }
    let mut pool: Vec<Scored> =
        Vec::with_capacity(active_base_idx.len() + session_list_scored.len() + 6);
    let base_cost0 = job.base_costs.first().copied().unwrap_or(0);
    for (k, &i) in active_base_idx.iter().enumerate() {
        let lp = raw_scores
            .get(k)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(-1e6);
        let learned = job.base_learned.get(i).copied().unwrap_or(false)
            || job.base_my_word.get(i).copied().unwrap_or(false);
        let text = job.base_texts[i].clone();
        let cost_diff = job
            .base_costs
            .get(i)
            .copied()
            .filter(|&c| c > base_cost0)
            .map_or(0.0, |c| (c - base_cost0) as f32);
        let prior = eff_r_w * (i as f32).ln_1p() + cost_diff / eff_cost_scale;
        let boost = SESSION_BOOST * session_weight_of(&text);
        pool.push(Scored {
            item: Item {
                candidate: Candidate {
                    text,
                    learned,
                    ..Default::default()
                },
                base_idx: Some(job.base_indices[i]),
                reading: job.reading.clone(),
                learnable: false,
            },
            score_span: score_cands[k].clone(),
            score: lp - prior + boost,
        });
    }
    for (s_idx, (text, w)) in session_list_scored {
        let lp = raw_scores
            .get(s_idx)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(-1e6);
        let score_span = text.clone();
        pool.push(Scored {
            item: Item {
                candidate: Candidate::new(text),
                base_idx: None,
                reading: job.reading.clone(),
                learnable: false,
            },
            score_span,
            score: lp + SESSION_BOOST * w,
        });
    }

    let mut generated: Vec<Text> = Vec::new();
    let mut generated_accepted: Vec<bool> = Vec::new();
    if run_gen {
        let max_chars = if allow_prefix {
            (job.kana_len + 6).min(11)
        } else {
            (job.kana_len + 3).min(16)
        };
        generated = model.generate(&score_ctx, &score_typed, beam as usize, max_chars)?;
        if rev_now.load(AtomicOrd::Relaxed) != job.rev {
            return Ok(Vec::new());
        }
        generated_accepted.reserve(generated.len());
        for (gi, g) in generated.iter().enumerate() {
            let dup = pool.iter().any(|s| s.item.candidate.text == g.text);
            let ok_len = generated_length_plausible(&g.text, job.kana_len, allow_prefix);
            let ok_kata = !job.katakana_mode || is_katakana_text(&g.text);
            let ok_read = ok_len
                && ok_kata
                && generated_reading_consistent(
                    &g.text,
                    &job.reading,
                    allow_prefix,
                    job.dict.as_deref(),
                );
            generated_accepted.push(ok_read);
            if !dup && ok_read && g.log_prob.is_finite() {
                let mut pen = o_pen + if gi > 0 { 0.8 } else { 0.0 };
                let g_chars = utf8_char_count(&g.text);
                if job.kana_len >= 3 {
                    pen += 1.0;
                }
                if job.kana_len >= 4 && g_chars >= job.kana_len {
                    pen += 0.9;
                }
                let base_looks_clean = job
                    .base_costs
                    .first()
                    .is_some_and(|&c0| c0 < (job.kana_len as i32) * 2800 + 4500);
                if base_looks_clean && job.kana_len >= 3 && g_chars < job.kana_len {
                    pen += 2.2;
                }
                pool.push(Scored {
                    item: Item {
                        candidate: Candidate::new(g.text.clone()),
                        base_idx: None,
                        reading: job.reading.clone(),
                        learnable: !job.pending_non_n && !allow_prefix && !job.reading.is_empty(),
                    },
                    score_span: g.text.clone(),
                    score: g.log_prob - pen,
                });
            }
        }
    }

    let mut order: Vec<usize> = (0..pool.len()).collect();
    order.sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));

    if use_cond && !eff_after.is_empty() && order.len() > 1 {
        let n_aft = order.len().min(6);
        let after_slice = [eff_after.clone()];
        for &idx in &order[..n_aft] {
            if rev_now.load(AtomicOrd::Relaxed) != job.rev {
                return Ok(Vec::new());
            }
            let full_ctx = format!("{}{}", score_ctx, pool[idx].score_span);
            let vals = model.plain(&full_ctx, &after_slice)?;
            if let Some(&val) = vals.first().filter(|v| v.is_finite()) {
                pool[idx].score += val;
            }
        }
        order[..n_aft].sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));
    }

    let k_pl = plain_count(paths);
    let mut plain_scores: HashMap<String, f32> = HashMap::new();
    if use_cond
        && k_pl > 0
        && order.len() > 1
        && (plain_weight(paths, false) > 0.0 || plain_weight(paths, true) > 0.0)
    {
        let n_pl = order.len().min(k_pl as usize);
        let best: Vec<String> = order[..n_pl]
            .iter()
            .map(|&idx| pool[idx].item.candidate.text.clone())
            .collect();
        let pl = model.plain(&score_ctx, &best)?;
        for (j, &val) in pl.iter().enumerate() {
            if val.is_finite() {
                plain_scores.insert(best[j].clone(), val);
                let idx = order[j];
                pool[idx].score += plain_weight(paths, pool[idx].item.base_idx.is_none()) * val;
            }
        }
        order[..n_pl].sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));
    }

    if let Some(d) = dump {
        d.ranked = true;
        d.touch = job.touch;
        d.conversion = false;
        d.alone = alone;
        d.kana_len = job.kana_len as i32;
        d.reading = job.reading.clone();
        d.context = job.context.clone();
        for (i, text) in job.base_texts.iter().enumerate() {
            let act_pos = active_base_idx.iter().position(|&ai| ai == i);
            let is_scored = act_pos.is_some();
            let cond_val = act_pos
                .and_then(|pos| raw_scores.get(pos).copied())
                .unwrap_or(0.0);
            d.base.push(JapaneseRankBaseCandidate {
                index: job.base_indices[i] as i32,
                text: text.clone(),
                lattice_cost: job.base_costs.get(i).copied().unwrap_or(0),
                learned: job.base_learned.get(i).copied().unwrap_or(false),
                my_word: job.base_my_word.get(i).copied().unwrap_or(false),
                scored: is_scored,
                cond: cond_val,
                plain: plain_scores.get(text).copied().unwrap_or(0.0),
            });
        }
        for (i, g) in generated.iter().enumerate() {
            let accepted = generated_accepted.get(i).copied().unwrap_or(false);
            d.generated.push(JapaneseRankGenCandidate {
                index: i as i32,
                text: g.text.clone(),
                cond: g.log_prob,
                plain: plain_scores.get(&g.text).copied().unwrap_or(0.0),
                accepted,
            });
        }
    }

    let mut items_opt: Vec<Option<Item>> = pool.into_iter().map(|s| Some(s.item)).collect();
    let mut out = Vec::with_capacity(order.len());
    for idx in order {
        if let Some(it) = items_opt[idx].take() {
            out.push(it);
        }
    }
    Ok(out)
}
