//! Candidate merging, preedit alignment, selection/teaching, context sync, and async job dispatch.

use std::collections::HashSet;
use std::ffi::CStr;
use std::sync::atomic::Ordering as AtomicOrdering;
use std::time::Instant;

use sebtype_core::trace::TraceSection;
use sebtype_core::{Candidate, Engine, Field, Keys, Lang, Preedit, RecentContext, LIST_WAIT};

use super::readings::{
    exact_syllable_counts, normalize_jqxy_v, preedit_matches_exact_input,
    preedit_matches_exact_nine_key,
};
use super::types::{
    active_preedit_text, han, is_latin_rime_first, locked_prefix_text, syllable_list, syllables,
    whole_input, whole_input_mask, ChineseRankDump, DumpRimeCandidate, Item, Job, BEAM,
    CONTEXT_BYTES, MAX_FIXES, SCORED, SCORED_CTX_SHORT, SCORED_CTX_TWO, SCORED_PC,
    SCORED_PC_CTX_SHORT, TEACH_CANDIDATES,
};
use super::Chinese;

impl Chinese {
    pub(super) fn should_keep_rime_first(
        &self,
        first_rime: &Candidate,
        model_top: Option<&Item>,
        active_input: &str,
        locked_prefix: &str,
    ) -> bool {
        if is_latin_rime_first(first_rime) {
            return true;
        }
        if !first_rime.learned {
            return false;
        }
        if !self.effective_lm_context().chars().any(han) && !locked_prefix.chars().any(han) {
            return true;
        }
        let Some(top) = model_top else {
            return true;
        };
        if top.misread
            || top.candidate.partial
            || top.candidate.sentence
            || top.candidate.text.is_empty()
        {
            return true;
        }
        let top_len = top.candidate.text.chars().count();
        let rime0_len = first_rime.text.chars().count();
        if top_len == rime0_len || !top.candidate.text.chars().all(han) {
            return true;
        }
        if top.rime.is_none() || !top.exact_split {
            return true;
        }
        if self.keys != Keys::NineKey && exact_syllable_counts(active_input).count_ones() < 2 {
            return true;
        }
        false
    }

    pub(super) fn effective_lm_context(&self) -> String {
        if self.field != Field::Text || self.recent_scope.is_empty() {
            return self.context.clone();
        }
        let Some(ref recent) = self.recent else {
            return self.context.clone();
        };
        let rec = recent.recent_text(&self.recent_scope, CONTEXT_BYTES);
        RecentContext::compose_context(&rec, &self.context, CONTEXT_BYTES)
    }

    pub(super) fn sync_base_context(&self, after: &str, selection: bool) {
        let eff = if self.field == Field::Password {
            String::new()
        } else if self.field == Field::Text && !self.recent_scope.is_empty() {
            if let Some(ref recent) = self.recent {
                let rec = recent.recent_text(&self.recent_scope, 64);
                RecentContext::compose_context(&rec, &self.context, 64)
            } else {
                self.context.clone()
            }
        } else {
            self.context.clone()
        };
        let tail = RecentContext::utf8_tail(&eff, 64);
        let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
        let simp = if tail.is_empty() {
            String::new()
        } else {
            rime.to_simplified(&tail)
        };
        rime.set_context(&simp, after, selection);
    }

    pub(super) fn current_active_input(rime: &mut dyn Engine, p: &Preedit) -> String {
        let locked = locked_prefix_text(p);
        let inp = rime.active_input();
        if !locked.is_empty() && inp == rime.input() {
            let extracted: String = active_preedit_text(p)
                .chars()
                .filter(|&c| c.is_ascii_lowercase() || ('2'..='9').contains(&c) || c == '\'')
                .collect();
            if !extracted.is_empty() {
                return extracted;
            }
        }
        inp
    }

    pub(super) fn preedit_for_model_text(&self, simplified: &str) -> Preedit {
        let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
        let mut base = rime.preedit();
        if base.segments.last().is_none_or(|s| !s.highlight) || self.keys == Keys::NineKey {
            return base;
        }
        let active_input = Self::current_active_input(rime.as_mut(), &base);
        let old_active = base.segments.last().unwrap().text.clone();
        let cps: Vec<char> = simplified.chars().collect();
        if cps.is_empty() || cps.len() > 16 || !cps.iter().copied().all(han) {
            return base;
        }
        let mut rds: Vec<Vec<String>> = Vec::with_capacity(cps.len());
        for (idx, &cp) in cps.iter().enumerate() {
            let mut r = rime.char_readings(cp);
            if r.is_empty() {
                return base;
            }
            if cp == '儿' && idx > 0 && !r.iter().any(|s| s == "r") {
                r.push("r".to_owned());
            }
            if r.iter().any(|s| s == "nve") && !r.iter().any(|s| s == "nue") {
                r.push("nue".to_owned());
            }
            if r.iter().any(|s| s == "lve") && !r.iter().any(|s| s == "lue") {
                r.push("lue".to_owned());
            }
            rds.push(r);
        }
        drop(rime);

        let Some(spaced) = reconstruct_model_preedit(&old_active, &active_input, &rds) else {
            return base;
        };
        if spaced != old_active {
            let locked_bytes: usize = base.segments[..base.segments.len() - 1]
                .iter()
                .map(|s| s.text.len())
                .sum();
            if base.cursor > locked_bytes as i32 {
                let old_off = (base.cursor as usize) - locked_bytes;
                if old_off >= old_active.len() {
                    base.cursor = (locked_bytes + spaced.len()) as i32;
                } else {
                    let target_letters = old_active
                        .bytes()
                        .take(old_off)
                        .filter(|b| b.is_ascii_lowercase())
                        .count();
                    let mut seen_letters = 0usize;
                    let mut new_off = 0usize;
                    for &b in spaced.as_bytes() {
                        if seen_letters >= target_letters {
                            break;
                        }
                        if b.is_ascii_lowercase() {
                            seen_letters += 1;
                        }
                        new_off += 1;
                    }
                    base.cursor = (locked_bytes + new_off) as i32;
                }
            }
            base.segments.last_mut().unwrap().text = spaced;
        }
        base
    }

    pub(super) fn catch_up(&mut self, name: &CStr) {
        {
            let _trace = TraceSection::new(name);
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            let outcome = if st.result_rev == self.rev {
                c"ready"
            } else if !st.holding(self.rev) {
                c"skipped"
            } else {
                let deadline = st.wait_from.unwrap() + LIST_WAIT;
                while st.coming(self.rev) {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    let (guard, res) = self
                        .shared
                        .done
                        .wait_timeout(st, deadline.saturating_duration_since(now))
                        .unwrap_or_else(|e| e.into_inner());
                    st = guard;
                    if res.timed_out() {
                        break;
                    }
                }
                if st.coming(self.rev) {
                    c"late"
                } else {
                    c"waited"
                }
            };
            let _mark = TraceSection::new(outcome);
        }
        let ps = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .page_size()
            .max(1);
        self.list(ps + 1, true);
    }

    pub(super) fn list(&mut self, max: i32, allow_hold: bool) {
        let model: Option<Vec<Item>>;
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            self.shown_result = self.shared.results.load(AtomicOrdering::SeqCst);
            if st.result_rev == self.rev {
                model = Some(st.result.clone());
            } else if allow_hold
                && self.keys != Keys::NineKey
                && self.shown_lock_gen == self.lock_gen
                && st.holding(self.rev)
            {
                self.held_until = st.wait_from.map(|wf| wf + LIST_WAIT);
                return;
            } else {
                model = None;
            }
            self.held_until = None;
            if !st.coming(self.rev) {
                st.wait_from = None;
            }
        }

        // Over-fetch from the base engine by the number of deferred model items so omitting
        // deferred full-span candidates once prefixes begin never leaves `shown` shorter than `max`.
        let deferred_count = model
            .as_ref()
            .map_or(0, |m| m.iter().filter(|it| it.deferred).count() as i32);
        let fetch_max = max.saturating_add(deferred_count);

        let (raw_page_size, rime, pre_now, composing_now, active_inp_now) = {
            let mut eng = self.rime.lock().unwrap_or_else(|e| e.into_inner());
            let ps = eng.page_size();
            let cands = eng.candidates(fetch_max.max(2 * ps));
            let pre = eng.preedit();
            let comp = eng.composing();
            let inp = Self::current_active_input(eng.as_mut(), &pre);
            (ps, cands, pre, comp, inp)
        };

        let page_size = raw_page_size.max(1);
        let page_end_at = (page_size - 1) as usize;
        let misread_after = (2 * raw_page_size).max(0) as usize;

        let mut items: Vec<Item> = Vec::new();
        let mut misread: Vec<Item> = Vec::new();
        let mut after_page: Vec<Item> = Vec::new();
        let mut deferred: Vec<Item> = Vec::new();
        let mut page_end: Vec<Item> = Vec::new();
        let mut deferred_rime: Vec<i32> = Vec::new();

        let pc_mode = !self.next_words;
        // Cap the base-engine presence check to a fixed head window (at most 32) so list(33)
        // and list(128) always produce identical candidate ordering in the 32-candidate prefix.
        let rime_presence_len = rime.len().min(misread_after.max(32));
        let in_rime_head =
            |text: &str| -> bool { rime[..rime_presence_len].iter().any(|c| c.text == text) };
        let has_kept_rime = model.as_ref().is_some_and(|m| {
            m.iter()
                .any(|it| it.rime.is_some() && !it.deferred && !it.misread && !it.after_page1)
        });

        let push_item = |items: &mut Vec<Item>,
                         page_end: &mut Vec<Item>,
                         after_page: &mut Vec<Item>,
                         deferred: &mut Vec<Item>,
                         it: Item| {
            items.push(it);
            if !page_end.is_empty() && items.len() >= page_end_at {
                items.append(page_end);
            }
            if items.len() >= page_size as usize {
                if !after_page.is_empty() {
                    items.append(after_page);
                }
                if !deferred.is_empty() {
                    items.append(deferred);
                }
            }
        };

        let same_stem_on_page1 = |items: &[Item], text: &str| -> bool {
            let mut count = 0usize;
            let mut last_byte = 0usize;
            for (b, _) in text.char_indices() {
                last_byte = b;
                count += 1;
            }
            if count < 3 {
                return false;
            }
            let stem = &text[..last_byte];
            items.iter().take(page_size as usize).any(|ex| {
                let mut ex_cnt = 0usize;
                let mut ex_last = 0usize;
                for (b, _) in ex.candidate.text.char_indices() {
                    ex_last = b;
                    ex_cnt += 1;
                }
                ex_cnt == count && &ex.candidate.text[..ex_last] == stem
            })
        };

        let model_present = model.is_some();
        let model_top_len = model
            .as_ref()
            .and_then(|m| {
                m.iter().find(|it| {
                    !it.deferred
                        && !it.misread
                        && !it.after_page1
                        && !it.candidate.partial
                        && !it.candidate.text.is_empty()
                        && it.candidate.text.chars().all(han)
                })
            })
            .map_or(0, |it| it.candidate.text.chars().count());
        if let Some(m) = model {
            for mut it in m {
                if let Some(ri) = it.rime.filter(|&ri| (ri as usize) < rime.len()) {
                    it.candidate.learned = rime[ri as usize].learned;
                }
                let exceeds_top_len =
                    model_top_len >= 2 && it.candidate.text.chars().count() > model_top_len;
                if it.deferred
                    && !(it.rime == Some(0)
                        && !exceeds_top_len
                        && !rime.is_empty()
                        && (rime[0].learned || !has_kept_rime))
                {
                    if let Some(ri) = it.rime {
                        deferred_rime.push(ri);
                    }
                    if items.len() >= page_size as usize {
                        items.push(it);
                    } else {
                        deferred.push(it);
                    }
                } else if it.page_end {
                    if items.len() >= page_end_at {
                        items.push(it);
                    } else {
                        page_end.push(it);
                    }
                } else if it.after_page1 && !in_rime_head(&it.candidate.text) {
                    if items.len() >= page_size as usize {
                        items.push(it);
                    } else {
                        after_page.push(it);
                    }
                } else if it.misread && !in_rime_head(&it.candidate.text) {
                    misread.push(it);
                } else {
                    push_item(
                        &mut items,
                        &mut page_end,
                        &mut after_page,
                        &mut deferred,
                        it,
                    );
                }
            }
        }

        let n_syls = syllables(&active_preedit_text(&pre_now));
        let list_exact_mask = if self.keys != Keys::NineKey {
            exact_syllable_counts(&active_inp_now)
        } else {
            0
        };
        let list_valid_mask = {
            let base = if n_syls > 0 && n_syls < 64 {
                1u64 << n_syls
            } else {
                0
            };
            if list_exact_mask.count_ones() >= 2 {
                list_exact_mask | base
            } else {
                base
            }
        };
        let mut after: Option<usize> = None;
        if !misread.is_empty() {
            for (i, c) in rime.iter().enumerate().take(misread_after) {
                if !c.partial && whole_input_mask(&c.text, list_valid_mask) {
                    after = Some(i);
                } else if after.is_some() {
                    break;
                }
            }
        }
        // On touch keyboards, keep `misread` items off Page 1 (slots #1..#page_size) so
        // speculative guesses never hijack clean exact words while still surfacing at Page 2+.
        // On PC keyboards, preserve the original `3`-item floor and flush `misread` before
        // prefixes start so full-span typo corrections are never dropped when fewer than
        // `page_size` exact full-span items exist.
        let misread_min_items = if pc_mode {
            3usize.min(rime.len())
        } else {
            (page_size as usize).min(rime.len())
        };
        let add_misread = |items: &mut Vec<Item>,
                           page_end: &mut Vec<Item>,
                           after_page: &mut Vec<Item>,
                           deferred: &mut Vec<Item>,
                           misread: &mut Vec<Item>| {
            for m in misread.drain(..) {
                push_item(items, page_end, after_page, deferred, m);
            }
        };
        let top_full_len = if model_present {
            items
                .first()
                .filter(|it| {
                    !it.candidate.partial
                        && !it.candidate.text.is_empty()
                        && it.candidate.text.chars().all(han)
                })
                .map(|it| it.candidate.text.chars().count())
                .unwrap_or_else(|| if after.is_some() { n_syls } else { 0 })
        } else {
            0
        };
        let finish_full_span_tier = |items: &mut Vec<Item>,
                                     page_end: &mut Vec<Item>,
                                     after_page: &mut Vec<Item>,
                                     misread: &mut Vec<Item>,
                                     deferred: &mut Vec<Item>,
                                     entered_prefixes: bool,
                                     end_of_list: bool| {
            items.append(page_end);
            if end_of_list && entered_prefixes {
                // Never flush full-span items at the end of the list after shorter prefixes.
                misread.clear();
                after_page.clear();
                deferred.clear();
                return;
            }
            if pc_mode {
                // PC mode enforces strictly non-increasing candidate character length across pages:
                // flush full-span `misread` items before shorter prefixes begin, and drop any
                // remaining deferred/after_page full-span items once prefixes start.
                add_misread(items, page_end, after_page, deferred, misread);
                if items.len() >= page_size as usize {
                    items.append(after_page);
                } else {
                    after_page.clear();
                }
                if end_of_list {
                    items.append(deferred);
                } else {
                    deferred.clear();
                }
            } else if items.len() >= page_size as usize || end_of_list {
                add_misread(items, page_end, after_page, deferred, misread);
                items.append(after_page);
                items.append(deferred);
            } else {
                // Touch mode enforces the same monotonic length ordering once prefixes begin:
                // drop queued synthetic `deferred` clones and `after_page` items rather than
                // flushing them after shorter/1-char prefixes. Only keep at most 1 top `misread`
                // before prefixes when `rime` has no full-span exact match (`after.is_none()`),
                // keeping clean exact words/sentences free of Page-1 hijacks and clutter.
                after_page.clear();
                deferred.clear();
                if after.is_none() {
                    if let Some(top_misread) = misread.drain(..).next() {
                        push_item(items, page_end, after_page, deferred, top_misread);
                    }
                } else {
                    misread.clear();
                }
            }
        };

        if after.is_none() && (pc_mode || items.len() >= page_size as usize) {
            add_misread(
                &mut items,
                &mut page_end,
                &mut after_page,
                &mut deferred,
                &mut misread,
            );
        }
        let mut entered_prefixes = false;
        for (i, rc) in rime.iter().enumerate() {
            if rc.partial && !entered_prefixes {
                entered_prefixes = true;
                finish_full_span_tier(
                    &mut items,
                    &mut page_end,
                    &mut after_page,
                    &mut misread,
                    &mut deferred,
                    true,
                    false,
                );
            }
            let rime_idx = i as i32;
            if deferred_rime.contains(&rime_idx) {
                if !misread.is_empty()
                    && after.is_none_or(|a| i >= a)
                    && items.len() >= misread_min_items
                {
                    add_misread(
                        &mut items,
                        &mut page_end,
                        &mut after_page,
                        &mut deferred,
                        &mut misread,
                    );
                }
                continue;
            }
            let already_present = items.iter().any(|it| it.rime == Some(rime_idx))
                || page_end.iter().any(|it| it.rime == Some(rime_idx));
            if !already_present {
                let matched_own = items
                    .iter_mut()
                    .chain(page_end.iter_mut())
                    .chain(deferred.iter_mut())
                    .find(|it| it.rime.is_none() && it.candidate.text == rc.text);
                if let Some(same) = matched_own {
                    same.rime = Some(rime_idx);
                    same.candidate.comment = rc.comment.clone();
                    same.candidate.learned = rc.learned;
                } else if model_present
                    && !entered_prefixes
                    && items.len() < page_size as usize
                    && !rc.partial
                    && rc.sentence
                    && (same_stem_on_page1(&items, &rc.text)
                        || (top_full_len >= 2 && rc.text.chars().count() > top_full_len))
                {
                    // Defer unscored base-engine synthetic tail-char clones and extra-char
                    // abbr-expanded sentences (`char_count > n_syls` / `top_full_len`) off Page 1.
                    deferred.push(Item {
                        candidate: rc.clone(),
                        rime: Some(rime_idx),
                        simplified: String::new(),
                        misread: false,
                        after_page1: false,
                        deferred: true,
                        page_end: false,
                        exact_split: false,
                        code: String::new(),
                    });
                } else {
                    push_item(
                        &mut items,
                        &mut page_end,
                        &mut after_page,
                        &mut deferred,
                        Item {
                            candidate: rc.clone(),
                            rime: Some(rime_idx),
                            simplified: String::new(),
                            misread: false,
                            after_page1: false,
                            deferred: false,
                            page_end: false,
                            exact_split: false,
                            code: String::new(),
                        },
                    );
                }
            }
            if !misread.is_empty()
                && after.is_none_or(|a| i >= a)
                && items.len() >= misread_min_items
            {
                add_misread(
                    &mut items,
                    &mut page_end,
                    &mut after_page,
                    &mut deferred,
                    &mut misread,
                );
            }
        }
        finish_full_span_tier(
            &mut items,
            &mut page_end,
            &mut after_page,
            &mut misread,
            &mut deferred,
            entered_prefixes,
            true,
        );

        // Deduplicate final emitted candidates by surface `candidate.text` (especially important
        // in Traditional mode where distinct Simplified/Traditional entries convert to identical
        // Traditional text).
        let mut seen_texts: HashSet<String> = HashSet::with_capacity(items.len());
        let mut deduped: Vec<Item> = Vec::with_capacity(items.len());
        for it in items {
            if seen_texts.insert(it.candidate.text.clone()) {
                deduped.push(it);
            } else if it.rime == Some(0) {
                if let Some(ex) = deduped
                    .iter_mut()
                    .find(|ex| ex.candidate.text == it.candidate.text)
                {
                    if ex.rime.is_none() {
                        ex.rime = Some(0);
                        ex.candidate.learned = it.candidate.learned;
                    }
                }
            }
        }
        items = deduped;

        let locked_pfx_now = locked_prefix_text(&pre_now);
        if model_present
            && !rime.is_empty()
            && self.should_keep_rime_first(
                &rime[0],
                items.first(),
                &active_inp_now,
                &locked_pfx_now,
            )
        {
            if let Some(at) = items.iter().position(|it| it.rime == Some(0)) {
                items[..=at].rotate_right(1);
            }
        }

        self.shown = items;
        self.shown_rev = self.rev;
        self.shown_lock_gen = self.lock_gen;
        self.shown_composing = composing_now;
        self.shown_input = active_inp_now;
        self.shown_preedit = pre_now.text();
        self.model_shown = model_present;
    }

    fn corrections(rime: &mut dyn Engine, input: &str) -> Vec<(String, bool, bool, bool)> {
        let _trace = TraceSection::new(c"SebType zh fixes");
        let mut out = Vec::with_capacity(MAX_FIXES);
        for c in rime.corrections(input, MAX_FIXES as i32) {
            if !c.text.is_empty()
                && c.text.chars().all(han)
                && !out.iter().any(|(t, _, _, _)| *t == c.text)
            {
                let spatial = c.comment == "spatial";
                out.push((c.text, c.sentence, c.learned, spatial));
                if out.len() >= MAX_FIXES {
                    break;
                }
            }
        }
        out
    }

    pub(super) fn pick(&mut self, index: i32) {
        if index < 0 {
            return;
        }
        if (index as usize) >= self.shown.len() {
            {
                let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
                rime.select_at(index);
            }
            self.changed();
            return;
        }
        let mut item = self.shown[index as usize].clone();
        if self.shown_rev != self.rev {
            let (composing_now, cur_pre, cur_input, cands) = {
                let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
                let comp = rime.composing();
                let pre = rime.preedit();
                let inp = Self::current_active_input(rime.as_mut(), &pre);
                let cs = rime.candidates(TEACH_CANDIDATES);
                (comp, pre, inp, cs)
            };
            if (self.shown_composing && !composing_now) || self.shown_lock_gen != self.lock_gen {
                return;
            }
            if self.keys == Keys::NineKey
                && (self.shown_input != cur_input || self.shown_preedit != cur_pre.text())
            {
                return;
            }
            item.rime = cands
                .iter()
                .position(|c| c.text == item.candidate.text)
                .map(|pos| pos as i32);
            if self.shown_input != cur_input {
                item.code.clear();
            }
        }
        let composing_now = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        let _trace = TraceSection::new(c"SebType zh pick");
        let _mark = TraceSection::new(if !composing_now {
            c"next word"
        } else if !self.model_shown {
            c"rime"
        } else if item.rime.is_some() {
            c"model: rime's"
        } else {
            c"model: own"
        });
        if let Some(ri) = item.rime {
            self.rime
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .select_at(ri);
        } else if composing_now {
            self.teach(&item);
        } else {
            self.commit.push_str(&item.candidate.text);
            let txt = item.candidate.text.clone();
            self.remember(&txt);
        }
        self.changed();
    }

    fn teach(&mut self, item: &Item) {
        let want = &item.candidate.text;
        let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
        let locked_prefix = locked_prefix_text(&rime.preedit());
        let mut left = want.as_str();
        let mut taught = false;
        if self.learning && !item.code.is_empty() {
            rime.learn(&item.code, &item.simplified);
        } else if self.learning {
            for _ in 0..32 {
                if left.is_empty() || !rime.composing() {
                    break;
                }
                let cands = rime.candidates(TEACH_CANDIDATES);
                // Iterate in reverse so `max_by_key` (which returns the last tie) picks the first longest match.
                let best = cands
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, c)| !c.text.is_empty() && left.starts_with(&c.text))
                    .max_by_key(|(_, c)| c.text.len())
                    .map(|(i, c)| (i as i32, c.text.len()));
                let Some((best_idx, best_size)) = best else {
                    break;
                };
                rime.select_at(best_idx);
                left = &left[best_size..];
                if !rime.composing() {
                    taught = left.is_empty();
                }
            }
        }
        let _ = rime.take_commit();
        if !taught {
            rime.clear();
        }
        drop(rime);
        let full_commit = format!("{locked_prefix}{want}");
        self.commit.push_str(&full_commit);
        self.remember(&full_commit);
    }

    pub(super) fn remember(&mut self, committed: &str) {
        if committed.is_empty() || self.field == Field::Password {
            return;
        }
        self.context.push_str(committed);
        self.trim_context();
    }

    pub(super) fn trim_context(&mut self) {
        if self.context.len() <= CONTEXT_BYTES {
            return;
        }
        let bytes = self.context.as_bytes();
        let mut cut = bytes.len() - CONTEXT_BYTES;
        while cut < bytes.len() && (bytes[cut] & 0xc0) == 0x80 {
            cut += 1;
        }
        self.context.drain(..cut);
    }

    pub(super) fn collect(&mut self) {
        let rime_commit = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_commit();
        self.commit.push_str(&rime_commit);
        self.remember(&rime_commit);
    }

    pub(super) fn changed(&mut self) {
        self.collect();
        self.sync_base_context("", false);
        self.rev = self.rev.wrapping_add(1);
        self.model_shown = false;
        self.highlight = 0;

        let want_dump = self.on_dump.is_some() && self.dump_active.as_ref().is_none_or(|f| f());

        let (composing, latin, traditional) = {
            let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
            (rime.composing(), rime.latin(), rime.alternate())
        };
        let text = self.field == Field::Text && !latin;

        let mut job = Job {
            rev: self.rev,
            context: self.context.clone(),
            traditional,
            ..Default::default()
        };

        if composing {
            let eff_ctx = self.effective_lm_context();
            let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
            let p = rime.preedit();
            let has_active = p.segments.last().is_some_and(|s| s.highlight);
            let locked_prefix = locked_prefix_text(&p);
            let active_pre = active_preedit_text(&p);
            job.context = eff_ctx;
            if !locked_prefix.is_empty() {
                job.context.push_str(&locked_prefix);
            }
            job.input = Self::current_active_input(rime.as_mut(), &p);
            let n = syllables(&active_pre);
            let alpha_input = job
                .input
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'\'');
            let nine_key_input = self.keys == Keys::NineKey
                && !alpha_input
                && job
                    .input
                    .bytes()
                    .all(|b| (b'2'..=b'9').contains(&b) || b == b'\'');
            let has_han_ctx = job.context.chars().any(han);
            let mut default_scored = if !self.next_words { SCORED_PC } else { SCORED };
            if has_han_ctx && alpha_input && !nine_key_input && (1..=3).contains(&n) {
                default_scored = if !self.next_words {
                    SCORED_PC_CTX_SHORT
                } else if n == 2 {
                    SCORED_CTX_TWO
                } else {
                    SCORED_CTX_SHORT
                };
            } else if has_han_ctx && nine_key_input && job.input.len() <= 5 {
                default_scored = SCORED_CTX_TWO;
            }
            let scored = if self.score_count > 0 {
                self.score_count
            } else {
                default_scored
            };
            if !text || !has_active || job.input.is_empty() || (!alpha_input && !nine_key_input) {
                let dump_opt = want_dump.then(|| {
                    let page_size = rime.page_size();
                    let fetch = 13.max(self.dump_score_count).max(2 * page_size);
                    let base = rime.candidates(fetch);
                    ChineseRankDump {
                        ranked: false,
                        alone: !job.context.chars().any(han),
                        word: false,
                        syllables: n as i32,
                        letters: job.input.bytes().filter(|&b| b != b'\'').count() as i32,
                        page_size,
                        score_count: scored,
                        beam: if self.beam > 0 {
                            self.beam
                        } else if self.beam < 0 {
                            0
                        } else {
                            BEAM
                        },
                        max_gen_syllables: self.max_gen_syllables,
                        traditional: job.traditional,
                        rime: base
                            .into_iter()
                            .enumerate()
                            .map(|(i, c)| {
                                let whole = !c.partial && whole_input(&c.text, n);
                                DumpRimeCandidate {
                                    index: i as i32,
                                    simplified: c.text.clone(),
                                    text: c.text,
                                    whole,
                                    learned: c.learned,
                                    sentence: c.sentence,
                                    scored: false,
                                    cond: 0.0,
                                    plain: 0.0,
                                }
                            })
                            .collect(),
                        generated: Vec::new(),
                        fix: None,
                    }
                });
                drop(rime);
                self.want(None);
                if let (Some(d), Some(ref cb)) = (dump_opt, &self.on_dump) {
                    cb(&d);
                }
                return;
            }

            job.nine_key = nine_key_input;
            job.fuzzy_mask = rime.fuzzy_pinyin();
            job.syllables = syllable_list(&active_pre);
            let raw_letters: String = job.input.chars().filter(|&c| c != '\'').collect();
            let exact_mask = if !job.nine_key && alpha_input {
                exact_syllable_counts(&job.input)
            } else {
                0
            };
            let has_alt_exact_splits = exact_mask.count_ones() >= 2;
            let valid_counts_mask = {
                let base = if n > 0 && n < 64 { 1u64 << n } else { 0 };
                if has_alt_exact_splits {
                    exact_mask | base
                } else {
                    base
                }
            };
            job.exact_counts_mask = exact_mask;
            job.has_alt_exact_splits = has_alt_exact_splits;

            let rime_cands = rime.candidates(scored);
            let is_whole = |c: &Candidate| -> bool {
                if job.nine_key {
                    !c.partial && !c.text.is_empty() && c.text.chars().all(han)
                } else {
                    !c.partial && whole_input(&c.text, n)
                }
            };
            let is_exact_word = |eng: &mut dyn Engine, idx: usize, c: &Candidate| -> bool {
                if c.partial || c.sentence || c.text.is_empty() || !c.text.chars().all(han) {
                    return false;
                }
                let pre_active = active_preedit_text(&eng.preedit_for(idx as i32));
                let char_cnt = c.text.chars().count();
                if job.nine_key {
                    preedit_matches_exact_nine_key(&pre_active, &job.input, char_cnt)
                } else {
                    preedit_matches_exact_input(&pre_active, &job.input, char_cnt)
                }
            };
            let is_exact_alt_split = |eng: &mut dyn Engine, idx: usize, c: &Candidate| -> bool {
                if !has_alt_exact_splits
                    || c.partial
                    || c.sentence
                    || !whole_input_mask(&c.text, exact_mask)
                    || c.text.chars().count() == n
                {
                    return false;
                }
                let pre_active = active_preedit_text(&eng.preedit_for(idx as i32));
                preedit_matches_exact_input(&pre_active, &job.input, c.text.chars().count())
            };
            let pull_pure_sent =
                !job.nine_key && rime_cands.first().is_some_and(|c| c.sentence) && n == 3;
            let pull_ctx_homophone = !job.nine_key
                && rime_cands.first().is_some_and(|c| !c.sentence)
                && has_han_ctx
                && (2..=3).contains(&n);
            let alt_cap = if has_han_ctx { 4usize } else { 2usize };
            let mut saw_partial = false;
            let mut primary_pulled = 0usize;
            let mut alt_pulled = 0usize;
            for (i, rc) in rime_cands.iter().enumerate() {
                if rc.partial {
                    saw_partial = true;
                }
                if is_whole(rc) {
                    let exact_w = if job.nine_key || has_alt_exact_splits {
                        is_exact_word(rime.as_mut(), i, rc)
                    } else {
                        !rc.sentence
                    };
                    job.rime.push(rc.text.clone());
                    job.rime_index.push(i as i32);
                    job.rime_sentence.push(rc.sentence);
                    job.rime_learned.push(rc.learned);
                    job.rime_alt_split.push(false);
                    job.rime_exact_word.push(exact_w);
                    job.rime_extra.push(pull_ctx_homophone && saw_partial);
                    primary_pulled += 1;
                } else if alt_pulled < alt_cap && is_exact_alt_split(rime.as_mut(), i, rc) {
                    job.rime.push(rc.text.clone());
                    job.rime_index.push(i as i32);
                    job.rime_sentence.push(rc.sentence);
                    job.rime_learned.push(rc.learned);
                    job.rime_alt_split.push(true);
                    job.rime_exact_word.push(true);
                    job.rime_extra.push(false);
                    alt_pulled += 1;
                }
            }
            let need_more_primary =
                (pull_pure_sent || pull_ctx_homophone) && (primary_pulled as i32) < scored;
            let need_more_alt =
                has_han_ctx && has_alt_exact_splits && !job.nine_key && alt_pulled < alt_cap;
            // On short 9-key inputs with Han context (e.g. `983` = yue/yu'e, `9426` = xian/xi'an),
            // 1-char homophones precede 2-char exact full-span words past slot `scored`; pull up to
            // 3 verified alternate-length exact full-span words from the already-cached decode window.
            let nine_key_base_len = if job.nine_key {
                job.rime
                    .iter()
                    .enumerate()
                    .find(|(idx, _)| job.rime_exact_word[*idx])
                    .map(|(_, t)| t.chars().count())
                    .unwrap_or(0)
            } else {
                0
            };
            let nine_key_has_alt = job.nine_key
                && nine_key_base_len > 0
                && job.rime.iter().enumerate().any(|(idx, t)| {
                    job.rime_exact_word[idx] && t.chars().count() != nine_key_base_len
                });
            let need_more_nk_alt = has_han_ctx
                && job.nine_key
                && job.input.len() <= 5
                && nine_key_base_len > 0
                && !nine_key_has_alt;
            if need_more_primary || need_more_alt || need_more_nk_alt {
                let fetch_more = if need_more_nk_alt {
                    36.max(scored + 24)
                } else if pull_ctx_homophone || need_more_alt {
                    (scored + 14).max(24)
                } else {
                    scored.max(14)
                };
                let mut nk_alt_pulled = 0usize;
                let more = rime.candidates(fetch_more);
                for (i, mc) in more.iter().enumerate().skip(rime_cands.len()) {
                    if mc.partial {
                        saw_partial = true;
                    }
                    let want_primary = (pull_pure_sent || pull_ctx_homophone)
                        && (primary_pulled as i32) < scored
                        && is_whole(mc)
                        && (!pull_ctx_homophone || !mc.sentence);
                    let want_alt = need_more_alt
                        && alt_pulled < alt_cap
                        && !mc.partial
                        && is_exact_alt_split(rime.as_mut(), i, mc);
                    let want_nk_alt = need_more_nk_alt
                        && nk_alt_pulled < 3
                        && !mc.partial
                        && mc.text.chars().count() != nine_key_base_len
                        && is_exact_word(rime.as_mut(), i, mc);
                    if want_primary {
                        let exact_w = if has_alt_exact_splits {
                            is_exact_word(rime.as_mut(), i, mc)
                        } else {
                            !mc.sentence
                        };
                        job.rime.push(mc.text.clone());
                        job.rime_index.push(i as i32);
                        job.rime_sentence.push(mc.sentence);
                        job.rime_learned.push(mc.learned);
                        job.rime_alt_split.push(false);
                        job.rime_exact_word.push(exact_w);
                        job.rime_extra.push(pull_ctx_homophone && saw_partial);
                        primary_pulled += 1;
                    } else if want_alt {
                        job.rime.push(mc.text.clone());
                        job.rime_index.push(i as i32);
                        job.rime_sentence.push(mc.sentence);
                        job.rime_learned.push(mc.learned);
                        job.rime_alt_split.push(true);
                        job.rime_exact_word.push(true);
                        job.rime_extra.push(false);
                        alt_pulled += 1;
                    } else if want_nk_alt {
                        job.rime.push(mc.text.clone());
                        job.rime_index.push(i as i32);
                        job.rime_sentence.push(mc.sentence);
                        job.rime_learned.push(mc.learned);
                        job.rime_alt_split.push(true);
                        job.rime_exact_word.push(true);
                        job.rime_extra.push(false);
                        nk_alt_pulled += 1;
                    }
                    if (!need_more_primary || (primary_pulled as i32) >= scored)
                        && (!need_more_alt || alt_pulled >= alt_cap || mc.partial)
                        && (!need_more_nk_alt || nk_alt_pulled >= 3 || mc.partial)
                    {
                        break;
                    }
                }
            }
            job.word = rime_cands
                .first()
                .is_some_and(|c| !c.sentence && is_whole(c));
            job.has_whole_word = !job.nine_key
                && n >= 2
                && rime_cands
                    .iter()
                    .any(|c| !c.sentence && !c.partial && whole_input(&c.text, n));
            if !job.nine_key && rime.corrects() {
                job.page_size = rime.page_size();
                job.fixes = Self::corrections(rime.as_mut(), &job.input);
            }
            if self.learning && !self.recent_scope.is_empty() {
                if let Some(ref recent) = self.recent {
                    for t in &job.rime {
                        let simp = if t.is_ascii() {
                            t.clone()
                        } else {
                            rime.to_simplified(t)
                        };
                        let w1 = recent
                            .recency_weight(&self.recent_scope, t, Some(Lang::Chinese))
                            .max(recent.recency_weight(&self.recent_scope, t, Some(Lang::Wubi)));
                        let w2 = if simp != *t {
                            recent
                                .recency_weight(&self.recent_scope, &simp, Some(Lang::Chinese))
                                .max(recent.recency_weight(
                                    &self.recent_scope,
                                    &simp,
                                    Some(Lang::Wubi),
                                ))
                        } else {
                            0.0
                        };
                        let w = w1.max(w2);
                        if w > 0.0 {
                            job.session_weights
                                .entry(simp)
                                .and_modify(|cur| *cur = cur.max(w))
                                .or_insert(w);
                        }
                    }
                    if !job.nine_key && !raw_letters.is_empty() {
                        for m in recent.matching_entries(
                            &self.recent_scope,
                            &raw_letters,
                            6,
                            Some(Lang::Chinese),
                        ) {
                            let simp = if m.text.is_ascii() {
                                m.text.clone()
                            } else {
                                rime.to_simplified(&m.text)
                            };
                            if !whole_input_mask(&simp, valid_counts_mask) {
                                continue;
                            }
                            job.session_weights
                                .entry(simp.clone())
                                .and_modify(|cur| *cur = cur.max(m.weight))
                                .or_insert(m.weight);
                            let already_in_rime = job.rime.iter().any(|rt| {
                                let rs = if rt.is_ascii() {
                                    rt.clone()
                                } else {
                                    rime.to_simplified(rt)
                                };
                                rs == simp
                            });
                            let already_injected = job.session_inject.iter().any(|si| si.0 == simp);
                            if !already_in_rime && !already_injected && job.session_inject.len() < 3
                            {
                                job.session_inject.push((simp, m.weight));
                            }
                        }
                    }
                }
            }
            if want_dump {
                job.dump = true;
                job.score_count = scored;
                if job.page_size <= 0 {
                    job.page_size = rime.page_size();
                }
                let fetch = 13.max(self.dump_score_count).max(2 * job.page_size);
                let dump_cands = rime.candidates(fetch);
                job.dump_rime = dump_cands
                    .into_iter()
                    .enumerate()
                    .map(|(i, fc)| {
                        let w = is_whole(&fc) || is_exact_alt_split(rime.as_mut(), i, &fc);
                        DumpRimeCandidate {
                            index: i as i32,
                            simplified: fc.text.clone(),
                            text: fc.text,
                            whole: w,
                            learned: fc.learned,
                            sentence: fc.sentence,
                            scored: false,
                            cond: 0.0,
                            plain: 0.0,
                        }
                    })
                    .collect();
            }
            drop(rime);
        } else if !text || !self.next_words || self.context.ends_with('\n') {
            self.shown.clear();
            self.shown_rev = self.rev;
            self.shown_composing = false;
            self.shown_input.clear();
            self.shown_preedit.clear();
            self.held_until = None;
            self.want(None);
            return;
        } else if !self.context.is_empty() {
            job.context = self.effective_lm_context();
        }
        self.want(Some(job));
    }

    pub(super) fn want(&mut self, job: Option<Job>) {
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        let asked = job.is_some();
        st.wanted = job;
        self.shared.rev_now.store(self.rev, AtomicOrdering::SeqCst);
        if !asked {
            st.wait_from = None;
            return;
        }
        st.asked_rev = self.rev;
        if st.wait_from.is_none() {
            st.wait_from = Some(Instant::now());
        }
        let before = self.shared.results.load(AtomicOrdering::SeqCst);
        self.shared.wake.notify_all();
        if self.synchronous {
            while !((st.result_rev == self.rev
                && self.shared.results.load(AtomicOrdering::SeqCst) != before)
                || (!st.loading && !st.model))
            {
                st = self.shared.done.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

fn reconstruct_model_preedit(
    old_active: &str,
    active_input: &str,
    rds: &[Vec<String>],
) -> Option<String> {
    let mut letters = String::with_capacity(old_active.len());
    for c in old_active.chars() {
        if c.is_ascii_lowercase() {
            letters.push(c);
        } else if c != ' ' && c != '\'' {
            return None;
        }
    }
    if letters.is_empty() || rds.is_empty() {
        return None;
    }

    let mut ai_letters = String::with_capacity(active_input.len());
    let mut breaks = Vec::new();
    for c in active_input.chars() {
        if c == '\'' {
            if !ai_letters.is_empty() {
                breaks.push(ai_letters.len());
            }
        } else if c.is_ascii_lowercase() {
            ai_letters.push(c);
        }
    }
    let active_matches = ai_letters == letters;
    let mut must_break = vec![false; letters.len() + 1];
    if active_matches {
        for b in breaks {
            if b > 0 && b < letters.len() {
                must_break[b] = true;
            }
        }
    }

    // Normalize `j/q/x/y + v` BEFORE stripping `'` / spaces so `x'v` never merges into `xu`.
    let norm_src = if active_matches {
        active_input
    } else {
        old_active
    };
    let norm_letters: String = normalize_jqxy_v(norm_src)
        .chars()
        .filter(|c| c.is_ascii_lowercase())
        .collect();
    if norm_letters.len() != letters.len() {
        return None;
    }

    let mut parts: Vec<String> = Vec::with_capacity(rds.len());
    let mut steps = 0i32;
    #[allow(clippy::too_many_arguments)]
    fn dfs(
        rds: &[Vec<String>],
        letters: &str,
        norm_letters: &str,
        must_break: &[bool],
        idx: usize,
        pos: usize,
        parts: &mut Vec<String>,
        steps: &mut i32,
    ) -> bool {
        *steps += 1;
        if *steps > 256 {
            return false;
        }
        if idx == rds.len() {
            return pos == letters.len();
        }
        for r in &rds[idx] {
            let end = pos + r.len();
            if !r.is_empty()
                && end <= norm_letters.len()
                && norm_letters[pos..].starts_with(r.as_str())
                && !must_break[(pos + 1)..end].iter().any(|&b| b)
            {
                parts.push(letters[pos..end].to_owned());
                if dfs(
                    rds,
                    letters,
                    norm_letters,
                    must_break,
                    idx + 1,
                    end,
                    parts,
                    steps,
                ) {
                    return true;
                }
                parts.pop();
            }
        }
        false
    }
    if !dfs(
        rds,
        &letters,
        &norm_letters,
        &must_break,
        0,
        0,
        &mut parts,
        &mut steps,
    ) {
        return None;
    }
    let mut spaced = parts.join(" ");
    let trailing_quote =
        (active_matches && active_input.ends_with('\'')) || old_active.ends_with('\'');
    if trailing_quote {
        spaced.push('\'');
    }
    Some(spaced)
}

#[cfg(test)]
mod tests {
    use super::reconstruct_model_preedit;

    #[test]
    fn reconstruct_model_preedit_preserves_trailing_quote_and_blocks_cross_quote_jqxy_v() {
        // `xi'an'` must keep trailing `'` even when `old_active` omitted it.
        let rds_xian = vec![vec!["xi".to_owned()], vec!["an".to_owned()]];
        assert_eq!(
            reconstruct_model_preedit("xi an", "xi'an'", &rds_xian).as_deref(),
            Some("xi an'")
        );
        assert_eq!(
            reconstruct_model_preedit("xian", "xi'an'", &rds_xian).as_deref(),
            Some("xi an'")
        );

        // `x'v` must NOT normalize across `'` into `xu`.
        let rds_xu = vec![vec!["xu".to_owned()]];
        assert_eq!(reconstruct_model_preedit("x v", "x'v", &rds_xu), None);
        // Contiguous `xv` still normalizes to `xu` while preserving typed `xv`.
        assert_eq!(
            reconstruct_model_preedit("xv", "xv", &rds_xu).as_deref(),
            Some("xv")
        );
    }
}
