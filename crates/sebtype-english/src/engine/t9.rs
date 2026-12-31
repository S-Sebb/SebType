//! 9-key (T9) English decoding, casing, preedit formatting, and LM reranking dispatch.
//! Apache-2.0, SebType.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::Ordering as AtomicOrdering;

use sebtype_core::storage::now_unix_sec;
use sebtype_core::Keys;

use crate::decoder::{
    t9_letters, t9_step_matches, t9_suggest_en_dict, t9_suggest_memory_trie, T9Candidate, T9Step,
};
use crate::dict::{EnDict, MAX_WORD_LENGTH};
use crate::unicode::{utf8_decode, utf8_encode, utf8_encode_cp};

use super::async_lm::{RankJob, RankKind};
use super::text::{
    ascii_apostrophe, ascii_apostrophes_str, ascii_apostrophes_vec, is_non_sentence_period,
    lower_case, lower_case_word, ngram_context, upper_case,
};
use super::EnglishEngine;

fn is_plain_title_case(word: &str) -> bool {
    let cps = utf8_decode(word);
    cps.len() > 1 && cps[0] != lower_case(cps[0]) && cps[1..].iter().all(|&c| c == lower_case(c))
}

/// For apostrophe-suffixed T9 completions (e.g. `good's` vs `Good's`), prefer the lowercase form
/// only when its lowercase base stem is at least as frequent in `main` as the TitleCase stem
/// (so `good` 168 >= `Good` 115 keeps `good'`/`good's`, while proper nouns like `John's` stay
/// capitalized).
fn prefer_lower_apostrophe_stem(main: &EnDict, lower_word: &str, title_word: &str) -> bool {
    let (Some((lower_stem, _)), Some((title_stem, _))) =
        (lower_word.split_once('\''), title_word.split_once('\''))
    else {
        return false;
    };
    if lower_stem.is_empty() || title_stem.is_empty() {
        return false;
    }
    let stem_freq = |s: &str| {
        let info = main.lookup(&utf8_decode(s));
        if info.found && !info.not_a_word && !info.offensive {
            info.freq
        } else {
            0
        }
    };
    let lf = stem_freq(lower_stem);
    lf > 0 && lf >= stem_freq(title_stem)
}

fn apply_t9_case(word: &str, steps: &[T9Step]) -> String {
    if steps.is_empty() || word.is_empty() {
        return word.to_owned();
    }
    if !steps.iter().any(|s| s.upper) {
        return word.to_owned();
    }
    let all_upper = steps.len() > 1 && steps.iter().all(|s| s.upper || s.literal == b'\'' as u32);
    let mut cps = utf8_decode(word);
    if all_upper {
        for c in &mut cps {
            *c = upper_case(*c);
        }
        return utf8_encode(&cps);
    }
    if steps[0].upper {
        // Preserve internal capitals (e.g. `iPhone`, `SebType`) when only the first tap was capitalized.
        if !(cps.len() > 1 && cps[1..].iter().any(|&c| c != lower_case(c))) && !cps.is_empty() {
            cps[0] = upper_case(cps[0]);
        }
    }
    // Preserve explicit literal uppercase taps in mixed predictive/literal input (e.g. 4355 + 'O' -> hellO).
    let mut k = 0usize;
    for step in steps {
        if k >= cps.len() {
            break;
        }
        if step.literal != b'\'' as u32 && ascii_apostrophe(cps[k]) == b'\'' as u32 {
            k += 1;
            if k >= cps.len() {
                break;
            }
        }
        if step.literal != 0 && step.upper {
            cps[k] = upper_case(cps[k]);
        }
        k += 1;
    }
    utf8_encode(&cps)
}

fn t9_literal_string(steps: &[T9Step], best_prefix: &str) -> String {
    let all_literal = steps.iter().all(|s| s.literal != 0);
    if all_literal {
        let mut cps = Vec::with_capacity(steps.len());
        for s in steps {
            cps.push(if s.upper {
                upper_case(s.literal)
            } else {
                s.literal
            });
        }
        return utf8_encode(&cps);
    }
    let prefix_cps = utf8_decode(best_prefix);
    let mut out = Vec::with_capacity(steps.len());
    let mut p_idx = 0usize;
    for step in steps {
        if step.literal != 0 {
            out.push(step.literal);
            if step.literal != b'\'' as u32 {
                while p_idx < prefix_cps.len()
                    && ascii_apostrophe(prefix_cps[p_idx]) == b'\'' as u32
                {
                    p_idx += 1;
                }
            }
            if p_idx < prefix_cps.len() {
                p_idx += 1;
            }
        } else if p_idx < prefix_cps.len() {
            while p_idx < prefix_cps.len() && prefix_cps[p_idx] == b'\'' as u32 {
                p_idx += 1;
            }
            if p_idx < prefix_cps.len() && t9_step_matches(step, prefix_cps[p_idx]) {
                out.push(lower_case(prefix_cps[p_idx]));
                p_idx += 1;
            } else {
                let ls = t9_letters(step.digit);
                let first = ls.as_bytes().first().copied().unwrap_or(step.digit);
                out.push(first as u32);
            }
        } else {
            let ls = t9_letters(step.digit);
            let first = ls.as_bytes().first().copied().unwrap_or(step.digit);
            out.push(first as u32);
        }
    }
    apply_t9_case(&utf8_encode(&out), steps)
}

fn t9_digit_string(steps: &[T9Step]) -> String {
    let mut out = String::with_capacity(steps.len());
    for s in steps {
        if s.digit != 0 {
            out.push(s.digit as char);
        } else if s.literal != 0 {
            out.push_str(&utf8_encode_cp(s.literal));
        }
    }
    out
}

fn t9_prefix_of(word: &str, steps: &[T9Step]) -> String {
    let cps = utf8_decode(word);
    let mut out = Vec::with_capacity(steps.len() + 2);
    let mut k = 0usize;
    for step in steps {
        if k >= cps.len() {
            break;
        }
        if step.literal != b'\'' as u32 {
            while k < cps.len() && ascii_apostrophe(cps[k]) == b'\'' as u32 {
                out.push(cps[k]);
                k += 1;
            }
            if k >= cps.len() {
                break;
            }
        }
        out.push(cps[k]);
        k += 1;
    }
    utf8_encode(&out)
}

impl EnglishEngine {
    #[inline]
    pub(super) fn t9_active(&self) -> bool {
        self.keys_mode == Keys::NineKey
    }

    #[inline]
    pub(super) fn t9_composing(&self) -> bool {
        !self.t9_steps.is_empty()
    }

    fn spelt_t9(&self, w: &str) -> String {
        if let Some(saved) = self.shortcut_spelling.get(w) {
            return saved.clone();
        }
        if let Some(saved) = self.personal.spellings().get(w) {
            return apply_t9_case(saved, &self.t9_steps);
        }
        apply_t9_case(w, &self.t9_steps)
    }

    pub(super) fn show_t9(&mut self, ranked_main: &[String], tail: &[String]) {
        let mut ranked_words: Vec<String> = Vec::new();
        let push_to = |dst: &mut Vec<String>, w: String| {
            if !w.is_empty() && !dst.contains(&w) {
                dst.push(w);
            }
        };

        if self.t9_all_literal {
            let lit_lower = lower_case_word(&self.t9_literal);
            let mut promoted = false;
            for w in ranked_main {
                let sw = self.spelt_t9(w);
                if lower_case_word(&sw) == lit_lower {
                    push_to(&mut ranked_words, sw);
                    promoted = true;
                    break;
                }
            }
            if !promoted {
                push_to(&mut ranked_words, self.t9_literal.clone());
            }
            for w in ranked_main {
                push_to(&mut ranked_words, self.spelt_t9(w));
            }
            push_to(&mut ranked_words, self.t9_literal.clone());
        } else {
            for w in ranked_main {
                push_to(&mut ranked_words, self.spelt_t9(w));
            }
        }

        if self.t9_all_literal || !self.t9_exact.is_empty() {
            self.t9_preedit = ranked_words
                .first()
                .cloned()
                .unwrap_or_else(|| self.t9_literal.clone());
        } else if !ranked_words.is_empty() && !self.t9_completions.is_empty() {
            self.t9_preedit = t9_prefix_of(&ranked_words[0], &self.t9_steps);
        } else {
            self.t9_preedit = self.t9_literal.clone();
        }

        self.strip.clear();
        if let Some(first) = ranked_words.first() {
            push_to(&mut self.strip, first.clone());
        }
        let shortcuts_snapshot = self.shortcuts.clone();
        for s in &shortcuts_snapshot {
            let sp = self.spelt_t9(s);
            push_to(&mut self.strip, sp);
        }
        for w in ranked_words.iter().skip(1) {
            push_to(&mut self.strip, w.clone());
        }
        for w in tail {
            let sp = self.spelt_t9(w);
            push_to(&mut self.strip, sp);
        }
        if self.t9_exact.is_empty() && !self.t9_literal.is_empty() {
            push_to(&mut self.strip, self.t9_literal.clone());
        }
        if self.t9_exact.is_empty() && !self.t9_all_literal {
            let digits = t9_digit_string(&self.t9_steps);
            if !digits.is_empty() {
                push_to(&mut self.strip, digits);
            }
        }
        if self.strip.is_empty() && !self.t9_literal.is_empty() {
            self.strip.push(self.t9_literal.clone());
        }

        self.correction = self
            .strip
            .first()
            .is_some_and(|first| first == &self.t9_preedit);
    }

    pub(super) fn t9_decode_now(&mut self) {
        self.changed();
        self.decode_pending = true;
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.rank_pending = false;
            st.rank_wanted = None;
        }
        self.model_strip = false;
        self.domains = false;
        self.shortcuts.clear();
        self.shortcut_spelling.clear();
        self.t9_exact.clear();
        self.t9_completions.clear();
        self.t9_all_literal = self.t9_steps.iter().all(|s| s.literal != 0);

        let mut best_prefix = self.t9_best_prefix.clone();
        if self.t9_steps.len() < MAX_WORD_LENGTH {
            best_prefix.clear();
            for w in &self.personal_words {
                let sc = ascii_apostrophes_vec(&utf8_decode(&w.shortcut));
                if sc.len() != self.t9_steps.len() {
                    continue;
                }
                if sc
                    .iter()
                    .zip(&self.t9_steps)
                    .all(|(&cp, step)| t9_step_matches(step, cp))
                {
                    let key = ascii_apostrophes_str(&w.word);
                    if !self.shortcuts.contains(&key) {
                        self.shortcuts.push(key.clone());
                    }
                    self.shortcut_spelling
                        .entry(key)
                        .or_insert_with(|| w.word.clone());
                }
            }

            let any_upper = self.t9_steps.iter().any(|s| s.upper);
            let main_dict = &self.main;
            let mut exact_by_word: BTreeMap<String, T9Candidate> = BTreeMap::new();
            let mut comp_by_lower: BTreeMap<String, T9Candidate> = BTreeMap::new();
            let mut merge = |cands: Vec<T9Candidate>, shortcuts: &mut Vec<String>| {
                for c in cands {
                    if c.shortcut {
                        if !shortcuts.contains(&c.word) {
                            shortcuts.push(c.word);
                        }
                        continue;
                    }
                    let is_exact = c.exact;
                    let (bucket, key) = if is_exact {
                        (&mut exact_by_word, c.word.clone())
                    } else {
                        (&mut comp_by_lower, lower_case_word(&c.word))
                    };
                    match bucket.get_mut(&key) {
                        None => {
                            bucket.insert(key, c);
                        }
                        Some(cur) => {
                            let prev_prob = cur.prob;
                            let prev_user = cur.from_user;
                            let prev_main = cur.from_main;
                            cur.from_user |= c.from_user;
                            cur.from_main |= c.from_main;
                            cur.prob = prev_prob.max(c.prob);
                            if c.from_user && !prev_main {
                                cur.word = c.word;
                            } else if !is_exact && !any_upper && !prev_user && !c.from_user {
                                if c.word == key
                                    && is_plain_title_case(&cur.word)
                                    && prefer_lower_apostrophe_stem(main_dict, &c.word, &cur.word)
                                {
                                    cur.word = c.word;
                                } else if cur.word == key
                                    && is_plain_title_case(&c.word)
                                    && prefer_lower_apostrophe_stem(main_dict, &cur.word, &c.word)
                                {
                                    // Preserve lowercase form when the lowercase base stem is at
                                    // least as frequent as the TitleCase stem (e.g. `good's`).
                                } else if c.prob > prev_prob {
                                    cur.word = c.word;
                                }
                            } else if c.prob > prev_prob {
                                cur.word = c.word;
                            }
                        }
                    }
                }
            };

            if self.main.valid() {
                let ctx = ngram_context(&ascii_apostrophes_str(&self.context));
                let now = now_unix_sec();
                let main_cands =
                    t9_suggest_en_dict(&self.main, &self.t9_steps, Some(&mut best_prefix));
                merge(main_cands, &mut self.shortcuts);
                if !self.history.trie().empty() {
                    let hist_cb = |w: &str, f: u8| self.history.context_freq(&ctx, w, f, now);
                    let hist_cands = t9_suggest_memory_trie(
                        self.history.trie(),
                        &self.t9_steps,
                        Some(&hist_cb),
                        Some(&mut best_prefix),
                    );
                    merge(hist_cands, &mut self.shortcuts);
                }
                if !self.personal.empty() {
                    let pers_cands = t9_suggest_memory_trie(
                        self.personal.trie(),
                        &self.t9_steps,
                        None,
                        Some(&mut best_prefix),
                    );
                    merge(pers_cands, &mut self.shortcuts);
                }
            }

            let rank_score = |c: &T9Candidate| -> i32 {
                c.prob
                    + if c.from_user && !c.from_main {
                        20
                    } else if c.from_user {
                        10
                    } else {
                        0
                    }
            };
            let starts_upper = |w: &str| {
                w.chars()
                    .next()
                    .is_some_and(|ch| ch as u32 != lower_case(ch as u32))
            };
            let mut exact_lowers: HashSet<String> = HashSet::new();
            for (_, c) in exact_by_word {
                exact_lowers.insert(lower_case_word(&c.word));
                self.t9_exact.push(c);
            }
            self.t9_exact.sort_by(|a, b| {
                rank_score(b)
                    .cmp(&rank_score(a))
                    .then_with(|| {
                        if any_upper {
                            std::cmp::Ordering::Equal
                        } else {
                            starts_upper(&a.word).cmp(&starts_upper(&b.word))
                        }
                    })
                    .then_with(|| a.word.cmp(&b.word))
            });
            for (k, c) in comp_by_lower {
                if !exact_lowers.contains(&k) {
                    self.t9_completions.push(c);
                }
            }
            self.t9_completions.sort_by(|a, b| {
                rank_score(b)
                    .cmp(&rank_score(a))
                    .then_with(|| a.word.cmp(&b.word))
            });
            self.t9_best_prefix = self
                .t9_exact
                .first()
                .map(|c| c.word.clone())
                .unwrap_or_else(|| best_prefix.clone());
        }

        self.t9_literal = t9_literal_string(&self.t9_steps, &best_prefix);
        let mut main_list: Vec<String> = self.t9_exact.iter().map(|c| c.word.clone()).collect();
        let mut tail_list: Vec<String> = Vec::new();
        for c in &self.t9_completions {
            if self.t9_exact.is_empty() {
                main_list.push(c.word.clone());
            } else {
                tail_list.push(c.word.clone());
            }
        }
        self.show_t9(&main_list, &tail_list);
    }

    pub(super) fn t9_dispatch_lm(&mut self) {
        if !self.shared.model_ready.load(AtomicOrdering::Acquire)
            || self.t9_steps.is_empty()
            || self.t9_steps.len() >= MAX_WORD_LENGTH
        {
            return;
        }
        const MAX_LM_EXACT: usize = 12;
        const MAX_LM_COMPLETIONS: usize = 8;
        let pool = if !self.t9_exact.is_empty() {
            &self.t9_exact
        } else {
            &self.t9_completions
        };
        if pool.len() < 2 {
            return;
        }
        let limit = if !self.t9_exact.is_empty() {
            MAX_LM_EXACT
        } else {
            MAX_LM_COMPLETIONS
        };

        // Sentence-start capitalization reflects live on-screen `self.context` only.
        let live_end = self
            .context
            .as_bytes()
            .iter()
            .rposition(|&b| !matches!(b, b' ' | b'\n' | b'\t'));
        let cap_start = self.t9_steps[0].upper
            || match live_end {
                None => true,
                Some(idx) => {
                    let b = self.context.as_bytes()[idx];
                    b == b'\n'
                        || b == b'!'
                        || b == b'?'
                        || (b == b'.' && !is_non_sentence_period(&self.context, idx))
                }
            };

        let mut candidates = Vec::new();
        let mut tail = Vec::new();
        for (i, c) in pool.iter().enumerate() {
            if i < limit {
                candidates.push(c.clone());
            } else {
                tail.push(c.word.clone());
            }
        }
        if !self.t9_exact.is_empty() {
            for c in &self.t9_completions {
                tail.push(c.word.clone());
            }
        }
        let ctx = self.effective_lm_context();
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        let gen = st.gen;
        st.rank_wanted = Some(RankJob {
            context: ctx,
            gen,
            kind: RankKind::T9 {
                cap_start,
                candidates,
                tail,
            },
        });
        st.rank_pending = true;
        self.shared.wake.notify_all();
    }

    pub(super) fn commit_t9_decision(&mut self) {
        let learnable = !self.t9_exact.is_empty() || self.t9_all_literal;
        let chosen = self.decision();
        if learnable {
            let _ = self.commit_word(&chosen, false);
        } else {
            self.reset_word();
            self.commit.push_str(&chosen);
            self.context.push_str(&chosen);
        }
    }
}
