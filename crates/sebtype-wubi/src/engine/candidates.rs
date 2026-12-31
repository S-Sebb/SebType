//! Candidate assembly, optional Pinyin fallback (混输), and LM tie-breaking for [`WubiEngine`].

use std::collections::{HashMap, HashSet};
use std::mem;

use sebtype_core::{Candidate, Engine, Field, Key, Lang, RecentContext};

use super::pinyin_detect::{is_exact_pinyin, is_leading_z_pinyin, is_z_prefixed_pinyin};
use super::{LmCache, WubiEngine, LM_MAX_SCORED, LM_RANK_WEIGHT, MAX_CONTEXT_BYTES, SESSION_BOOST};
use crate::dict::{is_all_han, is_valid_wubi_code, is_valid_wubi_pattern, unpack_code};

/// Origin metadata when a candidate was produced by the Pinyin fallback engine.
#[derive(Clone, Debug)]
pub(super) struct PinyinOrigin {
    pub query: String,
    pub index: i32,
}

#[derive(Clone, Debug)]
pub(super) struct WubiCandidate {
    pub text: String,
    pub comment: String,
    pub code: String,
    pub learned: bool,
    pub my_word: bool,
    pub dynamic_boosted: bool,
    pub pinyin: Option<PinyinOrigin>,
}

impl WubiCandidate {
    pub(super) fn is_from_pinyin(&self) -> bool {
        self.pinyin.is_some()
    }
}

/// Effective frequency assigned to a learned novel 4-key word based on its commit count,
/// allowing it to outrank rare/low-frequency static collisions (e.g. `tmwy -> 微信` over `笍`)
/// without displacing high-frequency canonical dictionary words on a single commit.
fn learned_effective_freq(commits: i32) -> u16 {
    let c = commits.clamp(1, 10) as u16;
    18_000 + c * 3_000
}

impl WubiEngine {
    fn display_key(&self, simplified_text: &str) -> String {
        if self.traditional {
            self.to_traditional(simplified_text)
        } else {
            simplified_text.to_owned()
        }
    }

    fn push_unique_cand(
        &self,
        seen: &mut HashSet<String>,
        my_word_simp: &mut HashSet<String>,
        cands: &mut Vec<WubiCandidate>,
        c: WubiCandidate,
    ) {
        if c.text.is_empty() {
            return;
        }
        if !self.traditional {
            if c.my_word {
                if !my_word_simp.insert(self.to_simplified(&c.text)) {
                    return;
                }
            } else if !my_word_simp.is_empty()
                && my_word_simp.contains(&self.to_simplified(&c.text))
            {
                return;
            }
        }
        let key = self.display_key(&c.text);
        if seen.insert(key) {
            cands.push(c);
        }
    }

    pub(super) fn effective_lm_context(&self) -> String {
        if self.field != Field::Text {
            return String::new();
        }
        if self.recent_scope.is_empty() {
            return self.context_before.clone();
        }
        let Some(ref recent) = self.recent else {
            return self.context_before.clone();
        };
        let rec = self.to_simplified(&recent.recent_text(&self.recent_scope, MAX_CONTEXT_BYTES));
        RecentContext::compose_context(&rec, &self.context_before, MAX_CONTEXT_BYTES)
    }

    fn simplified_code_hint(&self, simplified_text: &str) -> String {
        if let Some(rev) = self.dict.lookup_reverse(simplified_text) {
            return rev.short_code;
        }
        self.dict.encode_phrase(simplified_text)
    }

    pub(super) fn reverse_code_hint(&self, simplified_text: &str) -> String {
        if self.traditional {
            let trad = self.to_traditional(simplified_text);
            if trad != simplified_text {
                if let Some(rev) = self.dict.lookup_reverse(&trad) {
                    return rev.short_code;
                }
            }
        }
        self.simplified_code_hint(simplified_text)
    }

    pub(super) fn sync_pinyin_fallback_context(&mut self) {
        if !self.pinyin_active() {
            return;
        }
        let simp = if self.field != Field::Text {
            String::new()
        } else {
            self.effective_lm_context()
                .trim_end_matches('\n')
                .to_owned()
        };
        if let Some(ref mut pf) = self.pinyin_fallback {
            pf.set_context(&simp, "", false);
        }
    }

    fn query_pinyin_fallback(
        &mut self,
        query: &str,
        max_results: i32,
        capture_preedit: bool,
    ) -> (Vec<WubiCandidate>, String, bool) {
        if !self.pinyin_active() || query.is_empty() || max_results <= 0 {
            return (Vec::new(), String::new(), true);
        }
        self.sync_pinyin_fallback_context();
        let mut preedit_text = String::new();
        let py_cands = {
            let pf = self.pinyin_fallback.as_mut().unwrap();
            pf.set_field(Field::Text);
            pf.set_alternate(false);
            pf.clear();
            for b in query.bytes() {
                pf.key(&Key::press(b as u32, 0));
            }
            pf.settle();
            if capture_preedit {
                preedit_text = pf.preedit().text();
            }
            let cands = pf.candidates(max_results);
            pf.clear();
            let _ = pf.take_commit();
            let _ = pf.take_edit();
            cands
        };
        let exhausted = (py_cands.len() as i32) < max_results;

        let mut out = Vec::with_capacity(py_cands.len());
        for (i, pc) in py_cands.into_iter().enumerate() {
            if pc.text.is_empty() || pc.text == query {
                continue;
            }
            let comment_hint = self.reverse_code_hint(&pc.text);
            let learn_code = if self.traditional {
                self.simplified_code_hint(&pc.text)
            } else {
                comment_hint.clone()
            };
            out.push(WubiCandidate {
                text: pc.text,
                comment: comment_hint,
                code: learn_code,
                learned: pc.learned,
                my_word: false,
                dynamic_boosted: false,
                pinyin: Some(PinyinOrigin {
                    query: query.to_owned(),
                    index: i as i32,
                }),
            });
        }
        (out, preedit_text, exhausted)
    }

    fn score_lm_cached(&mut self, eff_ctx: &str, pool: &[WubiCandidate]) -> Option<Vec<f32>> {
        if let Some(ref cache) = self.lm_cache {
            if cache.raw_input == self.raw_input
                && cache.eff_ctx == eff_ctx
                && cache.texts.len() == pool.len()
                && cache
                    .texts
                    .iter()
                    .zip(pool.iter())
                    .all(|(a, b)| a == &b.text)
            {
                return Some(cache.scores.clone());
            }
        }
        let texts: Vec<String> = pool.iter().map(|c| c.text.clone()).collect();
        let scores = (self.lm_score.as_mut()?)(eff_ctx, &texts);
        if scores.len() != pool.len() {
            return None;
        }
        self.lm_cache = Some(LmCache {
            raw_input: self.raw_input.clone(),
            eff_ctx: eff_ctx.to_owned(),
            texts,
            scores: scores.clone(),
        });
        Some(scores)
    }

    fn apply_lm_tie_break(&mut self, exact_pool: &mut Vec<WubiCandidate>) {
        if self.raw_input.len() != 4 || exact_pool.len() < 2 {
            return;
        }
        let n = exact_pool.len().min(LM_MAX_SCORED);

        let mut session_weights = vec![0.0f32; n];
        let mut has_session_boost = false;
        if self.field == Field::Text && self.learning && !self.recent_scope.is_empty() {
            if let Some(ref recent) = self.recent {
                for (i, sw) in session_weights.iter_mut().enumerate() {
                    let simp = &exact_pool[i].text;
                    let mut w = recent
                        .recency_weight(&self.recent_scope, simp, Some(Lang::Wubi))
                        .max(recent.recency_weight(&self.recent_scope, simp, Some(Lang::Chinese)));
                    if self.traditional {
                        let trad = self.to_traditional(simp);
                        if trad != *simp {
                            w = w
                                .max(recent.recency_weight(
                                    &self.recent_scope,
                                    &trad,
                                    Some(Lang::Wubi),
                                ))
                                .max(recent.recency_weight(
                                    &self.recent_scope,
                                    &trad,
                                    Some(Lang::Chinese),
                                ));
                        }
                    }
                    if w > 0.0 {
                        has_session_boost = true;
                    }
                    *sw = w;
                }
            }
        }

        let eff_ctx = if self.lm_score.is_some() {
            self.effective_lm_context()
        } else {
            String::new()
        };
        let scores = if self.lm_score.is_some() && !eff_ctx.is_empty() {
            self.score_lm_cached(&eff_ctx, &exact_pool[..n])
        } else {
            None
        };

        if scores.is_none() && !has_session_boost {
            return;
        }

        let mut ranked: Vec<(usize, f32)> = (0..n)
            .map(|i| {
                let lp = match scores.as_ref() {
                    Some(s) if s[i].is_finite() => s[i],
                    Some(_) => -1e6,
                    None => 0.0,
                };
                let prior = -LM_RANK_WEIGHT * (1.0 + i as f32).ln();
                let rec = SESSION_BOOST * session_weights[i];
                (i, lp + prior + rec)
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

        let mut old = mem::take(exact_pool);
        let mut slots: Vec<Option<WubiCandidate>> = old.drain(..n).map(Some).collect();
        let mut reordered = Vec::with_capacity(n + old.len());
        for (orig_idx, _) in ranked {
            if let Some(c) = slots[orig_idx].take() {
                reordered.push(c);
            }
        }
        reordered.extend(old);
        *exact_pool = reordered;
    }

    pub(super) fn ensure_candidates(&mut self, want: i32) {
        if self.raw_input.is_empty() || want <= 0 {
            return;
        }
        if (self.cands.len() as i32) >= want || self.cands_exhausted {
            return;
        }
        let target = want.max((self.page_size * 2).max(24));
        self.cands.clear();
        self.pinyin_preedit.clear();
        self.cands_exhausted = false;

        let mut seen: HashSet<String> = HashSet::new();
        let mut my_word_simp: HashSet<String> = HashSet::new();
        let mut cands: Vec<WubiCandidate> = Vec::new();

        // Case 1: Lone 'z' waits cleanly with an auxiliary hint.
        if self.raw_input == "z" {
            self.cands_exhausted = true;
            return;
        }

        let has_wildcard = self.raw_input.contains('z');
        let has_apos = self.raw_input.contains('\'');

        // Case 2: Pure Wubi 86 code (1..=4 letters in 'a'..='y'), unless continuing a partial Pinyin selection.
        if !self.force_pinyin_mode
            && !has_wildcard
            && !has_apos
            && is_valid_wubi_code(&self.raw_input)
        {
            self.populate_pure_wubi(target, &mut seen, &mut my_word_simp, &mut cands);
            return;
        }

        // Case 3: Pure Wubi 'z' wildcard pattern (2..=4 letters containing 'z').
        let z_pinyin_mode = self.pinyin_active()
            && !has_apos
            && (is_leading_z_pinyin(&self.raw_input) || is_z_prefixed_pinyin(&self.raw_input));
        if !self.force_pinyin_mode
            && !z_pinyin_mode
            && has_wildcard
            && !has_apos
            && self.raw_input.len() <= 4
            && is_valid_wubi_pattern(&self.raw_input)
        {
            self.populate_wildcard(target, &mut seen, &mut my_word_simp, &mut cands);
            return;
        }

        // Case 4: Pinyin fallback / 混输.
        if self.pinyin_active() {
            let (py_query, stripped_z) = if is_z_prefixed_pinyin(&self.raw_input) {
                (self.raw_input[1..].to_owned(), true)
            } else {
                (self.raw_input.clone(), false)
            };
            let mut budget = target + 4;
            let mut prev_raw_len = 0usize;
            let mut py_exhausted;
            let mut py_pre = String::new();
            loop {
                let (py_cands, pre, exh) =
                    self.query_pinyin_fallback(&py_query, budget, py_pre.is_empty());
                if py_pre.is_empty() {
                    py_pre = pre;
                }
                py_exhausted = exh;
                let raw_len = py_cands.len();
                for pc in py_cands {
                    if is_all_han(&pc.text) {
                        self.push_unique_cand(&mut seen, &mut my_word_simp, &mut cands, pc);
                    }
                }
                if (cands.len() as i32) >= target
                    || py_exhausted
                    || raw_len <= prev_raw_len
                    || budget >= 1024
                {
                    break;
                }
                prev_raw_len = raw_len;
                budget = (budget * 2).min(1024);
            }
            if stripped_z && !py_pre.is_empty() {
                py_pre = format!("z {py_pre}");
            }
            self.pinyin_preedit = py_pre;
            self.cands_exhausted = py_exhausted && (cands.len() as i32) < target;
            self.cands = cands;
        } else {
            self.cands_exhausted = true;
        }
    }

    fn populate_pure_wubi(
        &mut self,
        target: i32,
        seen: &mut HashSet<String>,
        my_word_simp: &mut HashSet<String>,
        cands: &mut Vec<WubiCandidate>,
    ) {
        let user_exact = self.store.lookup_exact(&self.raw_input);

        // 2a. Explicit My words stay pinned at rank 0.
        for m in user_exact.iter().filter(|m| m.my_word) {
            self.push_unique_cand(
                seen,
                my_word_simp,
                cands,
                WubiCandidate {
                    text: m.text.clone(),
                    comment: String::new(),
                    code: m.code.clone(),
                    learned: true,
                    my_word: true,
                    dynamic_boosted: false,
                    pinyin: None,
                },
            );
        }

        // 2b. Load fixed dictionary exact matches; when opt-in dynamic frequency is enabled on
        // 2..=4 key codes, promote picked static collisions ahead of unpicked static entries
        // ordered by `(commits desc, last_time desc)` while keeping `learned = false` on static
        // dictionary entries. For 4-key codes, merge novel learned words ahead of rare/low-freq
        // static collisions and include them in the LM tie-break pool.
        let dict_raw = self.dict.lookup_exact(&self.raw_input, usize::MAX);
        let boost_map: HashMap<&str, (i32, i64)> = if self.dynamic_freq && self.raw_input.len() >= 2
        {
            user_exact
                .iter()
                .filter(|m| !m.my_word && m.learned && m.commits > 0)
                .map(|m| (m.text.as_str(), (m.commits, m.last_time)))
                .collect()
        } else {
            HashMap::new()
        };
        let mut static_entries: Vec<(WubiCandidate, u16)> = Vec::with_capacity(dict_raw.len());
        let mut static_texts: HashSet<String> = HashSet::with_capacity(dict_raw.len());
        for m in dict_raw {
            let key = self.display_key(m.text);
            if seen.contains(&key)
                || (!self.traditional
                    && !my_word_simp.is_empty()
                    && my_word_simp.contains(&self.to_simplified(m.text)))
            {
                static_texts.insert(m.text.to_owned());
                continue;
            }
            static_texts.insert(m.text.to_owned());
            static_entries.push((
                WubiCandidate {
                    text: m.text.to_owned(),
                    comment: String::new(),
                    code: self.raw_input.clone(),
                    learned: false,
                    my_word: false,
                    dynamic_boosted: boost_map.contains_key(m.text),
                    pinyin: None,
                },
                m.freq,
            ));
        }

        let mut promoted: Vec<(WubiCandidate, u16, (i32, i64))> = Vec::new();
        let mut unpicked: Vec<(WubiCandidate, u16)> = if boost_map.is_empty() {
            static_entries
        } else {
            let mut rest = Vec::with_capacity(static_entries.len());
            for (cand, freq) in static_entries {
                if let Some(&stats) = boost_map.get(cand.text.as_str()) {
                    promoted.push((cand, freq, stats));
                } else {
                    rest.push((cand, freq));
                }
            }
            promoted.sort_by(|a, b| b.2 .0.cmp(&a.2 .0).then_with(|| b.2 .1.cmp(&a.2 .1)));
            rest
        };

        let mut exact_pool: Vec<WubiCandidate> = if self.raw_input.len() == 4 {
            // Compute suffix-max over `unpicked` static entries only so a promoted static entry
            // placed at the front cannot have a later unpicked high-frequency entry mask its
            // commit count in the bucket search.
            let mut suffix_max = vec![0u16; unpicked.len()];
            let mut running = 0u16;
            for i in (0..unpicked.len()).rev() {
                running = running.max(unpicked[i].1);
                suffix_max[i] = running;
            }
            let min_promoted_commits = promoted.iter().map(|p| p.2 .0).min();
            let mut front_items: Vec<(WubiCandidate, i32, i64)> = promoted
                .into_iter()
                .map(|(c, _f, (commits, last_time))| (c, commits, last_time))
                .collect();
            let mut buckets: Vec<Vec<WubiCandidate>> = vec![Vec::new(); unpicked.len() + 1];
            for m in user_exact.iter().filter(|m| !m.my_word) {
                if static_texts.contains(&m.text) {
                    continue;
                }
                let cand = WubiCandidate {
                    text: m.text.clone(),
                    comment: String::new(),
                    code: m.code.clone(),
                    learned: m.learned,
                    my_word: false,
                    dynamic_boosted: false,
                    pinyin: None,
                };
                if min_promoted_commits.is_some_and(|mc| m.commits > mc) {
                    front_items.push((cand, m.commits, m.last_time));
                } else {
                    let eff_freq = learned_effective_freq(m.commits);
                    let pos = suffix_max.partition_point(|&s| s >= eff_freq);
                    buckets[pos].push(cand);
                }
            }
            front_items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
            let mut merged =
                Vec::with_capacity(front_items.len() + unpicked.len() + user_exact.len());
            let mut pool_seen: HashSet<String> = HashSet::new();
            let is_dup_my_word = |text: &str| {
                !self.traditional
                    && !my_word_simp.is_empty()
                    && my_word_simp.contains(&self.to_simplified(text))
            };
            for (c, _, _) in front_items {
                let key = self.display_key(&c.text);
                if !seen.contains(&key) && !is_dup_my_word(&c.text) && pool_seen.insert(key) {
                    merged.push(c);
                }
            }
            let mut unpicked_iter = unpicked.drain(..).map(|(c, _)| c);
            for mut bucket in buckets {
                for u in bucket.drain(..) {
                    let key = self.display_key(&u.text);
                    if !seen.contains(&key) && !is_dup_my_word(&u.text) && pool_seen.insert(key) {
                        merged.push(u);
                    }
                }
                if let Some(s) = unpicked_iter.next() {
                    let key = self.display_key(&s.text);
                    if !seen.contains(&key) && !is_dup_my_word(&s.text) && pool_seen.insert(key) {
                        merged.push(s);
                    }
                }
            }
            merged
        } else {
            let mut pool = Vec::with_capacity(promoted.len() + unpicked.len());
            let mut pool_seen: HashSet<String> = HashSet::new();
            for (s, _) in promoted.into_iter().map(|(c, f, _)| (c, f)).chain(unpicked) {
                let key = self.display_key(&s.text);
                if !seen.contains(&key) && pool_seen.insert(key) {
                    pool.push(s);
                }
            }
            pool
        };

        self.apply_lm_tie_break(&mut exact_pool);
        for c in exact_pool {
            self.push_unique_cand(seen, my_word_simp, cands, c);
        }

        // 2c. For 1..=3 key 简码, novel learned / user words stay after fixed short-code entries.
        if self.raw_input.len() < 4 {
            for m in user_exact.iter().filter(|m| !m.my_word) {
                self.push_unique_cand(
                    seen,
                    my_word_simp,
                    cands,
                    WubiCandidate {
                        text: m.text.clone(),
                        comment: String::new(),
                        code: m.code.clone(),
                        learned: m.learned,
                        my_word: false,
                        dynamic_boosted: false,
                        pinyin: None,
                    },
                );
            }
        }

        // 2d. Secondary Pinyin 混输 candidates for valid 2..=4 letter Pinyin.
        let mut py_exhausted = true;
        if self.pinyin_active() && is_exact_pinyin(&self.raw_input) {
            let py_rem = (target - cands.len() as i32).max(0);
            let mut py_budget = (py_rem + seen.len() as i32 + 4).max(self.page_size.max(8));
            let mut prev_raw_len = 0usize;
            let raw = self.raw_input.clone();
            loop {
                let (py_cands, _, exh) = self.query_pinyin_fallback(&raw, py_budget, false);
                py_exhausted = exh;
                let raw_len = py_cands.len();
                for pc in py_cands {
                    if is_all_han(&pc.text) {
                        self.push_unique_cand(seen, my_word_simp, cands, pc);
                    }
                }
                if (cands.len() as i32) >= target
                    || py_exhausted
                    || raw_len <= prev_raw_len
                    || py_budget >= 1024
                {
                    break;
                }
                prev_raw_len = raw_len;
                py_budget = (py_budget * 2).min(1024);
            }
        }

        // 2e. Prefix completions for 1..=3 letter Wubi codes (showing "~suffix" hint).
        // Grow raw lookup budgets iteratively so S2T dedup in Traditional mode never hides
        // remaining candidates or truncates pagination.
        let mut prefix_exhausted = true;
        if self.raw_input.len() < 4 && py_exhausted && (cands.len() as i32) < target {
            let raw_len = self.raw_input.len();
            let mut user_budget = ((target - cands.len() as i32) as usize)
                .saturating_add(seen.len())
                .max(8);
            loop {
                let user_pref = self.store.lookup_prefix(&self.raw_input, user_budget);
                let user_exhausted = user_pref.len() < user_budget;
                for m in user_pref {
                    if (cands.len() as i32) >= target {
                        break;
                    }
                    if !m.my_word && self.is_dict_exact_entry(&m.code, &m.text) {
                        continue;
                    }
                    let hint = if m.code.len() > raw_len {
                        format!("~{}", &m.code[raw_len..])
                    } else {
                        String::new()
                    };
                    self.push_unique_cand(
                        seen,
                        my_word_simp,
                        cands,
                        WubiCandidate {
                            text: m.text,
                            comment: hint,
                            code: m.code,
                            learned: m.learned,
                            my_word: m.my_word,
                            dynamic_boosted: false,
                            pinyin: None,
                        },
                    );
                }
                if (cands.len() as i32) >= target || user_exhausted {
                    break;
                }
                user_budget = user_budget.saturating_mul(2);
            }

            if (cands.len() as i32) < target {
                let mut dict_budget = (target as usize).saturating_add(seen.len()).max(8);
                loop {
                    let dict_pref = self.dict.lookup_prefix(&self.raw_input, dict_budget);
                    prefix_exhausted = dict_pref.len() < dict_budget;
                    for m in dict_pref {
                        if (cands.len() as i32) >= target {
                            break;
                        }
                        let full_code = unpack_code(m.code_key);
                        let hint = if full_code.len() > raw_len {
                            format!("~{}", &full_code[raw_len..])
                        } else {
                            String::new()
                        };
                        self.push_unique_cand(
                            seen,
                            my_word_simp,
                            cands,
                            WubiCandidate {
                                text: m.text.to_owned(),
                                comment: hint,
                                code: full_code,
                                learned: false,
                                my_word: false,
                                dynamic_boosted: false,
                                pinyin: None,
                            },
                        );
                    }
                    if (cands.len() as i32) >= target || prefix_exhausted {
                        break;
                    }
                    dict_budget = dict_budget.saturating_mul(2);
                }
            } else {
                prefix_exhausted = false;
            }
        }

        self.cands_exhausted = py_exhausted && prefix_exhausted && (cands.len() as i32) < target;
        self.cands = mem::take(cands);
    }

    fn populate_wildcard(
        &mut self,
        target: i32,
        seen: &mut HashSet<String>,
        my_word_simp: &mut HashSet<String>,
        cands: &mut Vec<WubiCandidate>,
    ) {
        let mut user_budget = (target as usize).saturating_add(seen.len()).max(8);
        loop {
            let user_wild = self.store.lookup_wildcard(&self.raw_input, user_budget);
            let user_exhausted = user_wild.len() < user_budget;
            for m in user_wild {
                if (cands.len() as i32) >= target {
                    break;
                }
                if !m.my_word && self.is_dict_exact_entry(&m.code, &m.text) {
                    continue;
                }
                self.push_unique_cand(
                    seen,
                    my_word_simp,
                    cands,
                    WubiCandidate {
                        text: m.text,
                        comment: m.code.clone(),
                        code: m.code,
                        learned: m.learned,
                        my_word: m.my_word,
                        dynamic_boosted: false,
                        pinyin: None,
                    },
                );
            }
            if (cands.len() as i32) >= target || user_exhausted {
                break;
            }
            user_budget = user_budget.saturating_mul(2);
        }

        let mut wild_exhausted = false;
        if (cands.len() as i32) < target {
            let mut dict_budget = (target as usize).saturating_add(seen.len()).max(8);
            loop {
                let dict_wild = self.dict.lookup_wildcard(&self.raw_input, dict_budget);
                wild_exhausted = dict_wild.len() < dict_budget;
                for m in dict_wild {
                    if (cands.len() as i32) >= target {
                        break;
                    }
                    let code = unpack_code(m.code_key);
                    self.push_unique_cand(
                        seen,
                        my_word_simp,
                        cands,
                        WubiCandidate {
                            text: m.text.to_owned(),
                            comment: code.clone(),
                            code,
                            learned: false,
                            my_word: false,
                            dynamic_boosted: false,
                            pinyin: None,
                        },
                    );
                }
                if (cands.len() as i32) >= target || wild_exhausted {
                    break;
                }
                dict_budget = dict_budget.saturating_mul(2);
            }
        }
        self.cands_exhausted = wild_exhausted && (cands.len() as i32) < target;
        self.cands = mem::take(cands);
    }

    pub(super) fn to_public_candidate(&self, c: &WubiCandidate) -> Candidate {
        Candidate {
            text: if self.traditional {
                self.to_traditional(&c.text)
            } else {
                c.text.clone()
            },
            comment: c.comment.clone(),
            learned: c.learned,
            sentence: false,
            partial: false,
        }
    }
}
