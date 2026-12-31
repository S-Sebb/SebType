//! Candidate list merging, learned-word precedence pinning, stale-tap protection, context
//! tracking, and job scheduling for [`JapaneseModel`]. Apache-2.0, SebType.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering as AtomicOrd;

use sebtype_core::{trace::TraceSection, Field, Keys, Lang, LIST_WAIT};

use crate::dict::{has_kana_text, hiragana_to_katakana, is_katakana_text, utf8_char_count};
use crate::lattice::BunsetsuSegment;

use super::state::{
    all_japanese_text, beam_width, has_ascii_alpha, has_japanese_text, is_japanese_char,
    kana_count, score_count, tail_utf8_chars, Item, Job, JobKind, WorkerShared, CONTEXT_BYTES,
    DEFAULT_CTX_SCORE_COST_WINDOW_LONG_PC, DEFAULT_CTX_SCORE_COST_WINDOW_LONG_TOUCH,
    DEFAULT_CTX_SCORE_COST_WINDOW_SHORT_PC, DEFAULT_CTX_SCORE_COST_WINDOW_SHORT_TOUCH,
    DEFAULT_SCORE_COST_WINDOW_PC, DEFAULT_SCORE_COST_WINDOW_TOUCH, LM_CONTEXT_KEEP_CHARS,
    LM_CONTEXT_MAX_CHARS, RE_LOOKUP_CANDIDATES,
};
use super::JapaneseModel;

fn internal_ja_prefix_diff_kana(sa: &[BunsetsuSegment], sb: &[BunsetsuSegment]) -> Option<usize> {
    let min_len = sa.len().min(sb.len());
    if min_len < 2 {
        return None;
    }
    let mut pref = 0usize;
    while pref < min_len
        && sa[pref].reading == sb[pref].reading
        && sa[pref].surface == sb[pref].surface
    {
        pref += 1;
    }
    if pref == 0 || !sa[..pref].iter().any(|s| has_japanese_text(&s.surface)) {
        return None;
    }
    let mut suff = 0usize;
    while pref + suff < min_len
        && sa[sa.len() - 1 - suff].reading == sb[sb.len() - 1 - suff].reading
        && sa[sa.len() - 1 - suff].surface == sb[sb.len() - 1 - suff].surface
    {
        suff += 1;
    }
    let diff_kana: usize = sa[pref..sa.len() - suff]
        .iter()
        .map(|s| kana_count(&s.reading))
        .sum();
    Some(diff_kana)
}

fn shared_ja_prefix_chars(a: &str, b: &str) -> usize {
    let mut count = 0usize;
    for (ca, cb) in a.chars().zip(b.chars()) {
        if ca != cb {
            break;
        }
        if is_japanese_char(ca as u32) {
            count += 1;
        }
    }
    count
}

impl JapaneseModel {
    pub(super) fn invalidate_shown(&mut self) {
        self.shown.clear();
        self.shown_rev = None;
        self.model_shown = false;
        self.shown_composing = false;
        self.shown_input.clear();
        self.shown_preedit.clear();
        self.shown_field = self.field;
        self.shown_context.clear();
    }

    pub(super) fn remember(&mut self, committed: &str) {
        if committed.is_empty() || self.field == Field::Password {
            return;
        }
        self.context.push_str(committed);
        self.trim_context();
        self.lm_context.push_str(committed);
        if utf8_char_count(&self.lm_context) > LM_CONTEXT_MAX_CHARS {
            self.lm_context = tail_utf8_chars(&self.lm_context, LM_CONTEXT_KEEP_CHARS);
        }
    }

    pub(super) fn trim_context(&mut self) {
        if self.context.len() <= CONTEXT_BYTES {
            return;
        }
        let mut cut = self.context.len() - CONTEXT_BYTES;
        while cut < self.context.len() && !self.context.is_char_boundary(cut) {
            cut += 1;
        }
        self.context.drain(..cut);
    }

    pub(super) fn collect(&mut self) {
        let base_commit = self.base.as_engine_mut().take_commit();
        self.commit.push_str(&base_commit);
        self.remember(&base_commit);
    }

    pub(super) fn list(&mut self, max: i32, allow_hold: bool) {
        let mut model_items: Option<Vec<Item>> = None;
        let mut res_kind = JobKind::List;
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            self.shown_result = self.shared.results.load(AtomicOrd::Relaxed);
            if st.result_rev == Some(self.rev)
                && !matches!(st.result.kind, JobKind::Conversion | JobKind::Prime)
            {
                model_items = Some(st.result.items.clone());
                res_kind = st.result.kind;
            } else if allow_hold
                && WorkerShared::holding(&st, self.rev)
                && !matches!(st.asked_kind, JobKind::Conversion | JobKind::Prime)
            {
                self.held_until = st.wait_from.map(|t| t + LIST_WAIT);
                return;
            }
            self.held_until = None;
            if !WorkerShared::coming(&st, self.rev) {
                st.wait_from = None;
            }
        }

        let ps = self.base.as_engine_mut().page_size().max(6);
        let fetch = max.max(ps * 2);
        let base = self.base.as_engine_mut().candidates(fetch);
        let mut items: Vec<Item> =
            Vec::with_capacity(base.len() + model_items.as_ref().map_or(0, Vec::len));

        if let Some(m_items) = model_items.as_ref() {
            if res_kind == JobKind::NextWords {
                let mut seen: HashSet<String> = HashSet::new();
                for (i, bc) in base.iter().enumerate() {
                    if bc.learned && seen.insert(bc.text.clone()) {
                        items.push(Item {
                            candidate: bc.clone(),
                            base_idx: Some(i),
                            reading: String::new(),
                            learnable: false,
                        });
                    }
                }
                for mi in m_items {
                    if !seen.insert(mi.candidate.text.clone()) {
                        continue;
                    }
                    let mut mi = mi.clone();
                    for (i, bc) in base.iter().enumerate() {
                        if bc.text == mi.candidate.text {
                            mi.base_idx = Some(i);
                            mi.candidate.comment = bc.comment.clone();
                            break;
                        }
                    }
                    items.push(mi);
                }
                for (i, bc) in base.iter().enumerate() {
                    if seen.insert(bc.text.clone()) {
                        items.push(Item {
                            candidate: bc.clone(),
                            base_idx: Some(i),
                            reading: String::new(),
                            learnable: false,
                        });
                    }
                }
            } else {
                let mut seen: HashSet<String> = HashSet::new();
                for mi in m_items {
                    if mi.candidate.text.is_empty() || !seen.insert(mi.candidate.text.clone()) {
                        continue;
                    }
                    let mut mi = mi.clone();
                    match mi.base_idx {
                        None => {
                            for (i, bc) in base.iter().enumerate() {
                                if bc.text == mi.candidate.text {
                                    mi.base_idx = Some(i);
                                    mi.candidate.comment = bc.comment.clone();
                                    mi.candidate.learned = bc.learned;
                                    break;
                                }
                            }
                        }
                        Some(bidx) if bidx < base.len() => {
                            let bc = &base[bidx];
                            mi.candidate.comment = bc.comment.clone();
                            mi.candidate.learned = bc.learned;
                        }
                        _ => {}
                    }
                    items.push(mi);
                }
                for (i, bc) in base.iter().enumerate() {
                    if seen.insert(bc.text.clone()) {
                        items.push(Item {
                            candidate: bc.clone(),
                            base_idx: Some(i),
                            reading: String::new(),
                            learnable: false,
                        });
                    }
                }
                // Preserve ALL leading learned / My-words precedence from base ahead of unlearned LM suggestions
                let composing = self.base.as_engine_mut().composing();
                let cur_input = if composing {
                    self.base.as_engine_mut().input()
                } else {
                    String::new()
                };
                let alt = self.base.as_engine_mut().alternate();
                let kata_pin_only = alt && has_kana_text(&cur_input);
                let exact_kata = if kata_pin_only {
                    hiragana_to_katakana(&cur_input)
                } else {
                    String::new()
                };
                let mut dst = 0usize;
                for (bi, bc) in base.iter().enumerate() {
                    if !bc.learned {
                        break;
                    }
                    if kata_pin_only && bc.text != exact_kata && !is_katakana_text(&bc.text) {
                        break;
                    }
                    if let Some(rel) = items[dst..].iter().position(|it| it.base_idx == Some(bi)) {
                        let pos = dst + rel;
                        items[dst..=pos].rotate_right(1);
                        dst += 1;
                    }
                }
            }
        } else {
            let mut seen: HashSet<String> = HashSet::new();
            for (i, bc) in base.iter().enumerate() {
                if seen.insert(bc.text.clone()) {
                    items.push(Item {
                        candidate: bc.clone(),
                        base_idx: Some(i),
                        reading: String::new(),
                        learnable: false,
                    });
                }
            }
        }

        self.shown = items;
        self.shown_rev = Some(self.rev);
        self.shown_composing = self.base.as_engine_mut().composing();
        self.shown_input = self.base.as_engine_mut().input();
        self.shown_preedit = self.base.as_engine_mut().preedit().text();
        self.shown_field = self.field;
        self.shown_context = self.context.clone();
        self.model_shown = model_items.is_some();
    }

    pub(super) fn pick(&mut self, index: i32) {
        if index < 0 || self.field == Field::Password {
            return;
        }
        let now_composing = self.base.as_engine_mut().composing();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());

        if (index as usize) >= self.shown.len() {
            if self.shown_rev != Some(self.rev) {
                return;
            }
            self.base.as_engine_mut().select_at(index);
            self.changed(false, is_touch, false);
            return;
        }
        let mut item = self.shown[index as usize].clone();
        if self.shown_rev != Some(self.rev) {
            if self.shown_field != self.field || self.shown_composing != now_composing {
                return;
            }
            if self.shown_composing
                && (self.shown_input != self.base.as_engine_mut().input()
                    || self.shown_preedit != self.base.as_engine_mut().preedit().text())
            {
                return;
            }
            if !self.shown_composing && self.shown_context != self.context {
                return;
            }
            let base = self.base.as_engine_mut().candidates(RE_LOOKUP_CANDIDATES);
            item.base_idx = base.iter().position(|c| c.text == item.candidate.text);
        }

        let _trace = TraceSection::new(c"SebType ja pick");
        if let Some(base_idx) = item.base_idx {
            self.base.as_engine_mut().select_at(base_idx as i32);
        } else if now_composing {
            let read = if !item.reading.is_empty() {
                item.reading.clone()
            } else if let Some(b) = self.base.as_bridge() {
                b.full_reading()
            } else {
                self.base.as_engine_mut().input()
            };
            let has_pending_non_n = self
                .base
                .as_bridge()
                .is_some_and(|b| b.has_pending_romaji() && b.pending_romaji() != "n");
            let record_learn = self.learning && item.learnable && !has_pending_non_n;
            if let Some(b) = self.base.as_bridge_mut() {
                b.commit_lm_candidate(&read, &item.candidate.text, record_learn);
            } else {
                if record_learn && !read.is_empty() {
                    self.base.as_engine_mut().learn(&read, &item.candidate.text);
                }
                self.base.as_engine_mut().clear();
                self.commit.push_str(&item.candidate.text);
                self.remember(&item.candidate.text);
            }
        } else if let Some(b) = self.base.as_bridge_mut() {
            b.commit_lm_candidate("", &item.candidate.text, false);
        } else {
            self.commit.push_str(&item.candidate.text);
            self.remember(&item.candidate.text);
        }
        self.changed(false, is_touch, false);
    }

    pub(super) fn changed(
        &mut self,
        entered_conversion: bool,
        is_touch: bool,
        from_set_context: bool,
    ) {
        self.collect();
        self.rev += 1;
        self.model_shown = false;
        self.highlight = 0;

        let latin = self.base.as_engine_mut().latin();
        let allow_lm = self.field == Field::Text
            && !latin
            && (!self.base.as_bridge().is_some_and(|b| b.is_touch()) || self.keys == Keys::Kana);
        let want_dump =
            self.paths.on_dump.is_some() && self.paths.dump_active.as_ref().is_none_or(|f| f());

        if !allow_lm {
            self.want(None);
            return;
        }

        // 1. PC Conversion mode
        if self.base.has_bridge() && !is_touch {
            let eff_ctx = self.effective_lm_context();
            if from_set_context && !self.base.as_engine_mut().composing() && !eff_ctx.is_empty() {
                self.want(Some(Job {
                    kind: JobKind::Prime,
                    rev: self.rev,
                    context: eff_ctx,
                    typed: String::new(),
                    reading: String::new(),
                    kana_len: 0,
                    touch: false,
                    pending_non_n: false,
                    katakana_mode: false,
                    dump: false,
                    conversions: Vec::new(),
                    base_texts: Vec::new(),
                    base_indices: Vec::new(),
                    base_costs: Vec::new(),
                    base_learned: Vec::new(),
                    base_my_word: Vec::new(),
                    session_weights: HashMap::new(),
                    session_inject: Vec::new(),
                    dict: None,
                }));
                return;
            }
            if !entered_conversion {
                self.want(None);
                return;
            }
            let reading = self.base.as_bridge().unwrap().full_reading();
            let k_len = kana_count(&reading);
            if reading.is_empty() || k_len == 0 {
                self.want(None);
                return;
            }
            let katakana_mode = self.base.as_engine_mut().alternate() && has_kana_text(&reading);
            let exact_kata = if katakana_mode {
                hiragana_to_katakana(&reading)
            } else {
                String::new()
            };
            let has_ja_ctx = has_japanese_text(&eff_ctx);
            let mut k = score_count(&self.paths, false);
            if self.paths.score_count <= 0 && (k_len <= 5 || (has_ja_ctx && k_len <= 6)) {
                k = k.max(5);
            }
            let mut convs = self.base.as_bridge().unwrap().n_best_conversions(k);
            if self.paths.score_count <= 0
                && k < 6
                && convs.first().is_some_and(|c| c.segments.len() >= 2)
            {
                convs = self.base.as_bridge().unwrap().n_best_conversions(6);
            }
            if katakana_mode {
                convs.retain(|c| c.text == exact_kata || is_katakana_text(&c.text));
            }
            if convs.is_empty() || convs[0].learned || convs[0].my_word {
                self.want(None);
                return;
            }
            let broken_fallback = convs[0].has_fallback
                && k_len >= 6
                && convs[0].total_cost > (k_len as i32) * 2400 + 3000;
            if beam_width(&self.paths, false) == 0
                && ((k_len > 4 && has_ascii_alpha(&reading)) || broken_fallback)
            {
                self.want(None);
                return;
            }

            let mut session_weights: HashMap<String, f32> = HashMap::new();
            let mut session_inject: Vec<(String, f32)> = Vec::new();
            if self.learning && !self.recent_scope.is_empty() {
                if let Some(ref recent) = self.recent {
                    for c in &convs {
                        let w = recent.recency_weight(
                            &self.recent_scope,
                            &c.text,
                            Some(Lang::Japanese),
                        );
                        if w > 0.0 {
                            session_weights.insert(c.text.clone(), w);
                        }
                    }
                    for m in recent.matching_entries(
                        &self.recent_scope,
                        &reading,
                        4,
                        Some(Lang::Japanese),
                    ) {
                        if m.reading != reading || !all_japanese_text(&m.text) {
                            continue;
                        }
                        if katakana_mode && m.text != exact_kata && !is_katakana_text(&m.text) {
                            continue;
                        }
                        let cur = session_weights.entry(m.text.clone()).or_insert(0.0);
                        *cur = cur.max(m.weight);
                        let in_convs = convs.iter().any(|c| c.text == m.text);
                        let in_inj = session_inject.iter().any(|(t, _)| t == &m.text);
                        if !in_convs && !in_inj && session_inject.len() < 2 {
                            session_inject.push((m.text, m.weight));
                        }
                    }
                }
            }

            let default_pc_margin = if !has_ja_ctx {
                DEFAULT_SCORE_COST_WINDOW_PC
            } else if k_len <= 6 {
                DEFAULT_CTX_SCORE_COST_WINDOW_SHORT_PC
            } else {
                DEFAULT_CTX_SCORE_COST_WINDOW_LONG_PC
            };
            let mut competitive = Vec::with_capacity(convs.len());
            let mut it = convs.into_iter();
            let first = it.next().unwrap();
            let cost0 = first.total_cost;
            competitive.push(first);
            for c in it {
                let win_margin = if self.paths.confidence_margin > 0 {
                    self.paths.confidence_margin
                } else if has_ja_ctx {
                    default_pc_margin
                } else if let Some(diff_kana) =
                    internal_ja_prefix_diff_kana(&competitive[0].segments, &c.segments)
                {
                    if diff_kana <= 6 {
                        DEFAULT_CTX_SCORE_COST_WINDOW_SHORT_PC
                    } else {
                        DEFAULT_CTX_SCORE_COST_WINDOW_LONG_PC
                    }
                } else {
                    DEFAULT_SCORE_COST_WINDOW_PC
                };
                if c.total_cost - cost0 <= win_margin || session_weights.contains_key(&c.text) {
                    competitive.push(c);
                }
            }
            if beam_width(&self.paths, false) == 0
                && competitive.len() < 2
                && session_inject.is_empty()
            {
                self.want(None);
                return;
            }
            self.want(Some(Job {
                kind: JobKind::Conversion,
                rev: self.rev,
                context: eff_ctx,
                typed: reading.clone(),
                reading,
                kana_len: k_len,
                touch: false,
                pending_non_n: false,
                katakana_mode,
                dump: want_dump,
                conversions: competitive,
                base_texts: Vec::new(),
                base_indices: Vec::new(),
                base_costs: Vec::new(),
                base_learned: Vec::new(),
                base_my_word: Vec::new(),
                session_weights,
                session_inject,
                dict: self.base.as_bridge().and_then(|b| b.dict()),
            }));
            return;
        }

        // 2. Touch mode (or mock Engine fallback)
        if self.base.as_engine_mut().composing() {
            if self.base.as_bridge().is_some_and(|b| b.in_conversion()) {
                self.want(None);
                return;
            }
            let (typed, reading, pend) = if let Some(b) = self.base.as_bridge() {
                (b.lm_typed_input(), b.full_reading(), b.pending_romaji())
            } else {
                let inp = self.base.as_engine_mut().input();
                (inp.clone(), inp, String::new())
            };
            let k_len = kana_count(&reading);
            let pending_non_n = !pend.is_empty() && pend != "n";
            if typed.is_empty() || k_len == 0 {
                self.want(None);
                return;
            }
            if pending_non_n && (pend.len() > 1 || k_len > 6) {
                self.want(None);
                return;
            }

            let katakana_mode = self.base.as_engine_mut().alternate() && has_kana_text(&reading);
            let exact_kata = if katakana_mode {
                hiragana_to_katakana(&reading)
            } else {
                String::new()
            };
            let eligible_text = |text: &str| -> bool {
                if !all_japanese_text(text) {
                    return false;
                }
                if !katakana_mode {
                    return true;
                }
                text == exact_kata || is_katakana_text(text)
            };

            let mut k = score_count(&self.paths, true);
            if self.paths.score_count <= 0 && k_len <= 5 {
                k = k.max(6);
            }

            let mut job = Job {
                kind: JobKind::List,
                rev: self.rev,
                context: self.effective_lm_context(),
                typed,
                reading: reading.clone(),
                kana_len: k_len,
                touch: is_touch,
                pending_non_n,
                katakana_mode,
                dump: want_dump,
                conversions: Vec::new(),
                base_texts: Vec::new(),
                base_indices: Vec::new(),
                base_costs: Vec::new(),
                base_learned: Vec::new(),
                base_my_word: Vec::new(),
                session_weights: HashMap::new(),
                session_inject: Vec::new(),
                dict: self.base.as_bridge().and_then(|b| b.dict()),
            };

            if let Some(b) = self.base.as_bridge() {
                let base_list = b.current_base_list((k + 4).max(12));
                for (i, c) in base_list.into_iter().enumerate() {
                    if job.base_texts.len() as i32 >= k {
                        break;
                    }
                    if eligible_text(&c.text) {
                        job.base_texts.push(c.text);
                        job.base_indices.push(i);
                        job.base_costs.push(c.cost);
                        job.base_learned.push(c.learned);
                        job.base_my_word.push(c.my_word);
                    }
                }
                if katakana_mode
                    && job.base_texts.len() < 2
                    && (beam_width(&self.paths, true) == 0 || !(2..=5).contains(&k_len))
                {
                    self.want(None);
                    return;
                }
            } else {
                let base_list = self.base.as_engine_mut().candidates((k + 4).max(12));
                for (i, c) in base_list.into_iter().enumerate() {
                    if job.base_texts.len() as i32 >= k {
                        break;
                    }
                    if eligible_text(&c.text) {
                        job.base_texts.push(c.text);
                        job.base_indices.push(i);
                        job.base_costs.push(0);
                        job.base_learned.push(c.learned);
                        job.base_my_word.push(false);
                    }
                }
            }

            if self.learning && !self.recent_scope.is_empty() {
                if let Some(ref recent) = self.recent {
                    for t in &job.base_texts {
                        let w = recent.recency_weight(&self.recent_scope, t, Some(Lang::Japanese));
                        if w > 0.0 {
                            job.session_weights.insert(t.clone(), w);
                        }
                    }
                    for m in recent.matching_entries(
                        &self.recent_scope,
                        &reading,
                        4,
                        Some(Lang::Japanese),
                    ) {
                        if !eligible_text(&m.text) {
                            continue;
                        }
                        let cur = job.session_weights.entry(m.text.clone()).or_insert(0.0);
                        *cur = cur.max(m.weight);
                        let in_base = job.base_texts.iter().any(|t| t == &m.text);
                        let in_inj = job.session_inject.iter().any(|(t, _)| t == &m.text);
                        if !in_base && !in_inj && job.session_inject.len() < 3 {
                            job.session_inject.push((m.text, m.weight));
                        }
                    }
                }
            }

            let has_touch_ja_ctx = has_japanese_text(&job.context);
            let default_touch_margin = if !has_touch_ja_ctx {
                DEFAULT_SCORE_COST_WINDOW_TOUCH
            } else if k_len <= 6 {
                DEFAULT_CTX_SCORE_COST_WINDOW_SHORT_TOUCH
            } else {
                DEFAULT_CTX_SCORE_COST_WINDOW_LONG_TOUCH
            };
            if self.base.has_bridge() && k_len >= 6 && job.base_costs.len() >= 2 {
                let mut ct = vec![job.base_texts[0].clone()];
                let mut ci = vec![job.base_indices[0]];
                let mut cc = vec![job.base_costs[0]];
                let mut cl = vec![job.base_learned[0]];
                let mut cm = vec![job.base_my_word[0]];
                for i in 1..job.base_texts.len() {
                    let touch_win_margin = if self.paths.confidence_margin > 0 {
                        self.paths.confidence_margin
                    } else if has_touch_ja_ctx {
                        default_touch_margin
                    } else if shared_ja_prefix_chars(&job.base_texts[0], &job.base_texts[i]) >= 2 {
                        if k_len <= 6 {
                            DEFAULT_CTX_SCORE_COST_WINDOW_SHORT_TOUCH
                        } else {
                            DEFAULT_CTX_SCORE_COST_WINDOW_LONG_TOUCH
                        }
                    } else {
                        DEFAULT_SCORE_COST_WINDOW_TOUCH
                    };
                    if job.base_costs[i] - job.base_costs[0] <= touch_win_margin
                        || job.session_weights.contains_key(&job.base_texts[i])
                    {
                        ct.push(job.base_texts[i].clone());
                        ci.push(job.base_indices[i]);
                        cc.push(job.base_costs[i]);
                        cl.push(job.base_learned[i]);
                        cm.push(job.base_my_word[i]);
                    }
                }
                job.base_texts = ct;
                job.base_indices = ci;
                job.base_costs = cc;
                job.base_learned = cl;
                job.base_my_word = cm;
                if job.base_texts.len() < 2 && job.session_inject.is_empty() {
                    self.want(None);
                    return;
                }
                if k_len >= 10 && !pending_non_n && job.session_inject.is_empty() {
                    job.conversions = self
                        .base
                        .as_bridge()
                        .unwrap()
                        .n_best_conversions(job.base_texts.len() as i32);
                }
            }

            self.want(Some(job));
            return;
        }

        // 3. Empty composition: zero-query next words or KV-cache prime
        if self.paths.next_words && !self.lm_context.is_empty() && !self.lm_context.ends_with('\n')
        {
            let base_list = self.base.as_engine_mut().candidates(12);
            let base_texts: Vec<String> = base_list
                .into_iter()
                .filter(|c| all_japanese_text(&c.text))
                .map(|c| c.text)
                .collect();
            self.want(Some(Job {
                kind: JobKind::NextWords,
                rev: self.rev,
                context: self.effective_lm_context(),
                typed: String::new(),
                reading: String::new(),
                kana_len: 0,
                touch: is_touch,
                pending_non_n: false,
                katakana_mode: false,
                dump: false,
                conversions: Vec::new(),
                base_texts,
                base_indices: Vec::new(),
                base_costs: Vec::new(),
                base_learned: Vec::new(),
                base_my_word: Vec::new(),
                session_weights: HashMap::new(),
                session_inject: Vec::new(),
                dict: None,
            }));
            return;
        }
        if from_set_context {
            let eff_ctx = self.effective_lm_context();
            if !eff_ctx.is_empty() {
                self.want(Some(Job {
                    kind: JobKind::Prime,
                    rev: self.rev,
                    context: eff_ctx,
                    typed: String::new(),
                    reading: String::new(),
                    kana_len: 0,
                    touch: false,
                    pending_non_n: false,
                    katakana_mode: false,
                    dump: false,
                    conversions: Vec::new(),
                    base_texts: Vec::new(),
                    base_indices: Vec::new(),
                    base_costs: Vec::new(),
                    base_learned: Vec::new(),
                    base_my_word: Vec::new(),
                    session_weights: HashMap::new(),
                    session_inject: Vec::new(),
                    dict: None,
                }));
                return;
            }
        }

        self.want(None);
    }
}
