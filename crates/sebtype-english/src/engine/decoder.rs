//! QWERTY spatial decoding, multi-lexicon lookup, candidate list assembly, and LM job dispatch.
//! Apache-2.0, SebType.

use std::collections::HashMap;
use std::sync::atomic::Ordering as AtomicOrdering;

use sebtype_core::storage::now_unix_sec;
use sebtype_core::{Field, Lang};

use crate::decoder::{
    normalized_score, suggest_en_dict, suggest_memory_trie, CandidateKind, ContextBoostCallback,
    DecoderWord, FreqCallback, ProximityMap, MAX_RESULTS,
};
use crate::dict::{EnDict, MAX_WORD_LENGTH};
use crate::store::{EnHistoryStore, EnPersonalStore, NgramContext};
use crate::unicode::{has_internal_upper_latin, utf8_decode, utf8_encode};

use super::async_lm::{RankJob, RankKind};
use super::text::{
    add_result, ascii_apostrophes_str, ascii_apostrophes_vec, curly_apostrophes, in_capitals,
    is_intentional_mixed_case, is_letter, is_single_lower_title_shape, is_tech_restraint_before,
    lower_case, lower_case_word, ngram_context, upper_case, with_case, word_only_in_tech_tokens,
    EMAIL_DOMAINS,
};
use super::{EnglishEngine, AUTOCORRECT_THRESHOLD, CONTEXT_CHARS};

impl EnglishEngine {
    pub(super) fn after_at(&self) -> &str {
        let start = self
            .context
            .rfind([' ', '\t', '\n', '\r'])
            .map_or(0, |i| i + 1);
        let word = &self.context[start..];
        match word.rfind('@') {
            Some(at) => &word[at + 1..],
            None => "",
        }
    }

    pub(super) fn at_email(&self) -> bool {
        let start = self
            .context
            .rfind([' ', '\t', '\n', '\r'])
            .map_or(0, |i| i + 1);
        let word = &self.context[start..];
        if self.field == Field::Plain {
            return word.contains('@');
        }
        let Some(at) = word.rfind('@') else {
            return false;
        };
        if at == 0 || word[..at].contains('@') {
            return false;
        }
        let prev = word.as_bytes()[at - 1];
        prev.is_ascii_alphanumeric() || matches!(prev, b'.' | b'_' | b'-' | b'+')
    }

    pub(super) fn domains_for(&self, typed: &str) -> Vec<String> {
        let lower = lower_case_word(typed);
        EMAIL_DOMAINS
            .iter()
            .filter(|&&d| d.starts_with(&lower) && lower != d)
            .map(|&d| d.to_owned())
            .collect()
    }

    pub(super) fn list(&mut self) -> Vec<String> {
        if !self.holding() {
            self.shown = self.current_list();
            self.shown_correction = self.correction;
            self.shown_composing = self.composing_now();
            self.shown_gen = self
                .shared
                .mutex
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .gen;
        }
        self.shown.clone()
    }

    fn known(&self, word: &str) -> bool {
        let small = lower_case_word(word);
        let mut cps = utf8_decode(&small);
        if !cps.is_empty() {
            cps[0] = upper_case(cps[0]);
        }
        let titled = utf8_encode(&cps);
        for w in [word, small.as_str(), titled.as_str()] {
            if self.main.has(w) || self.history.has(w) || self.personal.has(w) {
                return true;
            }
        }
        false
    }

    fn current_list(&mut self) -> Vec<String> {
        if self.composing_now() {
            self.take_ranking();
            return self.strip.clone();
        }
        self.domains = self.at_email();
        if self.domains {
            let suffix = self.after_at().to_owned();
            return self.domains_for(&suffix);
        }
        if self.field != Field::Text || !self.main.valid() {
            return Vec::new();
        }
        let mut words: Vec<String> = Vec::new();
        {
            let st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            if st.next_gen == Some(st.gen) {
                for w in &st.next {
                    if self.known(&w.word) {
                        words.push(w.word.clone());
                    }
                }
            }
        }
        if words.is_empty() && !self.paths.user_dir.is_empty() {
            let ctx = ngram_context(&ascii_apostrophes_str(&self.context));
            let now = now_unix_sec();
            for w in self.history.predict(&ctx, MAX_RESULTS, now) {
                if !words.contains(&w.word) {
                    words.push(w.word);
                }
            }
        }
        words.retain(|w| !self.main.offensive(w) && !self.main.offensive(&lower_case_word(w)));
        words
    }

    #[allow(clippy::too_many_arguments)]
    fn query_lexicons(
        &self,
        input: &[u32],
        context: &NgramContext,
        now: i64,
        has_hist_ctx: bool,
        session_boosts: &HashMap<String, f32>,
        personal_hits: &mut Vec<DecoderWord>,
        history_hits: &mut Vec<DecoderWord>,
    ) -> Vec<DecoderWord> {
        let hist_freq_closure = |w: &str, f: u8| self.history.context_freq(context, w, f, now);
        let hist_freq_cb: FreqCallback<'_> = &hist_freq_closure;
        let dict_boost_closure = |w: &str| -> f32 {
            let mut boost = 0.0f32;
            if has_hist_ctx {
                let cf = self.history.context_freq(context, w, 0, now);
                if cf > 0 {
                    boost = boost.max((cf as f32 / 250.0).min(1.0));
                }
            }
            if !session_boosts.is_empty() {
                let lw = w.to_ascii_lowercase();
                if let Some(&sw) = session_boosts.get(&lw) {
                    boost = boost.max(0.85 * sw);
                }
            }
            boost
        };
        let dict_ctx_boost: Option<ContextBoostCallback<'_>> =
            if has_hist_ctx || !session_boosts.is_empty() {
                Some(&dict_boost_closure)
            } else {
                None
            };
        suggest_all_lexicons(
            &self.main,
            &self.personal,
            &self.history,
            &self.prox,
            input,
            &self.xs,
            &self.ys,
            hist_freq_cb,
            dict_ctx_boost,
            personal_hits,
            history_hits,
        )
    }

    pub(super) fn decode_typed(&mut self) {
        self.decode_pending = false;
        let letters = ascii_apostrophes_vec(&self.typed);
        let typed = utf8_encode(&letters);
        self.correction = false;
        self.model_strip = false;
        self.strip.clear();

        // Inside an email domain after "@": domain completions, never a correction.
        self.domains = self.at_email();
        if self.domains {
            let mut query = self.after_at().to_owned();
            query.push_str(&typed);
            self.strip = self.domains_for(&query);
            return;
        }
        if !self.main.valid() {
            return;
        }

        let context = ngram_context(&ascii_apostrophes_str(&self.context));
        let now = now_unix_sec();
        let has_hist_ctx = self.history.has_context(&context);
        let mut session_boosts: HashMap<String, f32> =
            if self.field == Field::Text && self.learning && !self.recent_scope.is_empty() {
                self.recent
                    .as_ref()
                    .map(|r| r.session_weights(&self.recent_scope, Some(Lang::English)))
                    .unwrap_or_default()
            } else {
                HashMap::new()
            };
        if session_boosts.is_empty() {
            self.session_suppressed.clear();
        } else {
            self.session_suppressed
                .retain(|k, _| session_boosts.contains_key(&lower_case_word(k)));
            if !self.session_suppressed.is_empty() {
                if let Some(ref recent) = self.recent {
                    let mut checked_lower: Vec<String> = Vec::new();
                    for k in self.session_suppressed.keys() {
                        let wl = lower_case_word(k);
                        if !session_boosts.contains_key(&wl) || checked_lower.contains(&wl) {
                            continue;
                        }
                        checked_lower.push(wl.clone());
                        let any_unsuppressed = recent
                            .matching_entries(&self.recent_scope, &wl, 8, Some(Lang::English))
                            .into_iter()
                            .filter(|e| lower_case_word(&ascii_apostrophes_str(&e.text)) == wl)
                            .any(|e| {
                                let exact = ascii_apostrophes_str(&e.text);
                                let sup = self.session_suppressed.get(&exact).copied().unwrap_or(0);
                                e.count > sup
                            });
                        if !any_unsuppressed {
                            session_boosts.remove(&wl);
                        }
                    }
                }
            }
        }

        let mut personal_hits: Vec<DecoderWord> = Vec::new();
        let mut history_hits: Vec<DecoderWord> = Vec::new();
        let results = self.query_lexicons(
            &letters,
            &context,
            now,
            has_hist_ctx,
            &session_boosts,
            &mut personal_hits,
            &mut history_hits,
        );

        let typed_lower: Vec<u32> = letters.iter().map(|&c| lower_case(c)).collect();
        self.shortcuts.clear();
        self.shortcut_spelling.clear();
        for w in &self.personal_words {
            let sc_lower: Vec<u32> = ascii_apostrophes_vec(&utf8_decode(&w.shortcut))
                .into_iter()
                .map(lower_case)
                .collect();
            if sc_lower == typed_lower {
                let ascii_w = ascii_apostrophes_str(&w.word);
                if !self.shortcuts.contains(&ascii_w) {
                    self.shortcuts.push(ascii_w.clone());
                }
                self.shortcut_spelling
                    .entry(ascii_w)
                    .or_insert_with(|| w.word.clone());
            }
        }
        if let Some(first) = results.first() {
            if first.kind == CandidateKind::Shortcut && !self.shortcuts.contains(&first.word) {
                self.shortcuts.push(first.word.clone());
            }
        }

        let typed_lower_text = lower_case_word(&typed);
        let typed_known =
            self.main.has(&typed) || self.personal.has(&typed) || self.history.has(&typed);
        let typed_camel = is_intentional_mixed_case(&letters)
            && (!is_single_lower_title_shape(&letters) || typed_known);
        let main_has_lower = self.main.has(&typed_lower_text);
        let exact_main_acronym = in_capitals(&letters) && self.main.has(&typed);

        // 1-commit same-app SessionCache entity supply and autocorrect shield.
        let mut session_words: Vec<String> = Vec::new();
        let mut session_exact = false;
        if self.field == Field::Text
            && self.learning
            && !self.recent_scope.is_empty()
            && !typed_lower_text.is_empty()
        {
            if let Some(ref recent) = self.recent {
                let mut recent_text_cache: Option<String> = None;
                for m in recent.matching_entries(
                    &self.recent_scope,
                    &typed_lower_text,
                    6,
                    Some(Lang::English),
                ) {
                    let w = ascii_apostrophes_str(&m.text);
                    let wcps = utf8_decode(&w);
                    if wcps.len() < 2 || wcps.len() >= MAX_WORD_LENGTH {
                        continue;
                    }
                    if !wcps.iter().all(|&c| is_letter(c) || c == b'\'' as u32) {
                        continue;
                    }
                    let wl = lower_case_word(&w);
                    if !wl.starts_with(&typed_lower_text) {
                        continue;
                    }
                    // Skip words that only entered SessionCache via technical/code delimiter tokens
                    // (`foo_teh`, `foo-teh`, `@teh`) so they never shield later prose typos.
                    // Keyed case-sensitively to match `RecentContext::matching_entries`'s `m.text`
                    // so technical `foo_teh` does not suppress a genuine standalone `Teh`.
                    let sup = self.session_suppressed.get(&w).copied().unwrap_or(0);
                    if m.count <= sup {
                        continue;
                    }
                    let recent_text = recent_text_cache.get_or_insert_with(|| {
                        recent.recent_text(&self.recent_scope, CONTEXT_CHARS)
                    });
                    if word_only_in_tech_tokens(&w, &self.context, recent_text) {
                        continue;
                    }
                    // Never allow one-shot arbitrary mixed-case typos (`TeH`, `HeLo`, `WrOlD`) or
                    // unknown single-letter-prefix TitleCase typos (`wRold`, `hEllp`, `tHier`) to
                    // poison the session cache or hijack later spellings.
                    let w_all_upper = in_capitals(&wcps);
                    let w_internal_mixed = has_internal_upper_latin(&wcps) && !w_all_upper;
                    let w_known =
                        self.main.has(&w) || self.personal.has(&w) || self.history.has(&w);
                    if w_internal_mixed
                        && !w_known
                        && (!is_intentional_mixed_case(&wcps) || is_single_lower_title_shape(&wcps))
                    {
                        continue;
                    }
                    if self.main.offensive(&w) || self.main.offensive(&wl) {
                        continue;
                    }
                    if wl == typed_lower_text {
                        session_exact = true;
                    }
                    if !session_words.contains(&w) {
                        session_words.push(w);
                    }
                }
            }
        }

        // Non-LM autocorrect rule (used before the model loads or if a ranking times out).
        let mut committed = typed.clone();
        let mut strip: Vec<String> = Vec::new();
        let mut typed_found = session_exact;
        for w in &results {
            if w.word == typed {
                typed_found = true;
            } else {
                if exact_main_acronym && w.kind == CandidateKind::Whitelist {
                    continue;
                }
                if typed_camel
                    && lower_case_word(&w.word) == typed_lower_text
                    && !is_intentional_mixed_case(&utf8_decode(&w.word))
                {
                    continue;
                }
                if !strip.contains(&w.word) {
                    strip.push(w.word.clone());
                }
            }
        }
        if typed_lower_text.len() >= 2 {
            let mut added_user = 0usize;
            for hits in [&personal_hits, &history_hits] {
                for w in hits {
                    if added_user >= 2 {
                        break;
                    }
                    if !is_intentional_mixed_case(&utf8_decode(&w.word)) {
                        continue;
                    }
                    let wl = lower_case_word(&w.word);
                    if wl == typed_lower_text
                        || !wl.starts_with(&typed_lower_text)
                        || self.main.has(&w.word)
                    {
                        continue;
                    }
                    if !strip.contains(&w.word) {
                        let pos = strip.len().min(1 + added_user);
                        strip.insert(pos, w.word.clone());
                        added_user += 1;
                    }
                }
            }
        }
        for sw in &session_words {
            if lower_case_word(sw) != typed_lower_text && !strip.contains(sw) {
                strip.push(sw.clone());
            }
        }
        if let (Some(first), Some(strip_first)) = (results.first(), strip.first()) {
            let whitelisted = first.kind == CandidateKind::Whitelist && !exact_main_acronym;
            let first_is_main_camel =
                self.main.has(&first.word) && is_intentional_mixed_case(&utf8_decode(&first.word));
            let preserve_mixed = typed_camel && !first_is_main_camel;
            let allowed = whitelisted
                || (letters.len() > 1 && !typed_found && !preserve_mixed && !exact_main_acronym);
            let strong = whitelisted
                || (first.appropriate_for_autocorrect
                    && normalized_score(&letters, &first.word, first.score)
                        >= AUTOCORRECT_THRESHOLD);
            if allowed && first.kind != CandidateKind::Shortcut && strong {
                committed = strip_first.clone();
            }
        }
        self.show(strip, committed);

        if !self.shared.model_ready.load(AtomicOrdering::Acquire)
            || letters.is_empty()
            || letters.len() >= MAX_WORD_LENGTH
        {
            return;
        }

        let lowered = if typed != typed_lower_text {
            self.query_lexicons(
                &typed_lower,
                &context,
                now,
                has_hist_ctx,
                &session_boosts,
                &mut personal_hits,
                &mut history_hits,
            )
        } else {
            Vec::new()
        };

        let ranked: &[DecoderWord] = if typed != typed_lower_text {
            &lowered
        } else {
            &results
        };

        let user_has = |w: &str| self.history.has(w) || self.personal.has(w);
        let all_caps = |w: &str| in_capitals(&utf8_decode(w));
        let pick_user_case = |pool: &[DecoderWord], has_fn: &dyn Fn(&str) -> bool| -> String {
            let mut mixed_match = String::new();
            let mut plain_match = String::new();
            for dw in pool {
                let w = &dw.word;
                if lower_case_word(w) != typed_lower_text || all_caps(w) || !has_fn(w) {
                    continue;
                }
                if is_intentional_mixed_case(&utf8_decode(w)) {
                    if mixed_match.is_empty() {
                        mixed_match = w.clone();
                    }
                } else if plain_match.is_empty() {
                    plain_match = w.clone();
                }
            }
            if !mixed_match.is_empty() {
                return with_case(&mixed_match, &letters);
            }
            if !plain_match.is_empty() {
                return if typed_camel {
                    typed.clone()
                } else {
                    with_case(&plain_match, &letters)
                };
            }
            String::new()
        };

        let mut learned = String::new();
        if !self.main.has(&typed) {
            if self.personal.has(&typed) {
                learned = typed.clone();
            } else if !main_has_lower {
                learned = pick_user_case(&personal_hits, &|w| self.personal.has(w));
            }
            if learned.is_empty() && self.history.has(&typed) {
                if !typed_camel && !main_has_lower {
                    for dw in &history_hits {
                        if lower_case_word(&dw.word) == typed_lower_text
                            && is_intentional_mixed_case(&utf8_decode(&dw.word))
                            && self.history.has(&dw.word)
                        {
                            learned = with_case(&dw.word, &letters);
                            break;
                        }
                    }
                }
                if learned.is_empty() {
                    learned = typed.clone();
                }
            }
            if learned.is_empty() && !main_has_lower {
                learned = pick_user_case(&history_hits, &|w| self.history.has(w));
                if learned.is_empty() && session_exact {
                    let mut mixed_session = String::new();
                    let mut plain_session = String::new();
                    for w in &session_words {
                        if lower_case_word(w) != typed_lower_text {
                            continue;
                        }
                        if w == &typed {
                            learned = typed.clone();
                            break;
                        }
                        if all_caps(w) {
                            continue;
                        }
                        if is_intentional_mixed_case(&utf8_decode(w)) {
                            if mixed_session.is_empty() {
                                mixed_session = w.clone();
                            }
                        } else if plain_session.is_empty() {
                            plain_session = w.clone();
                        }
                    }
                    if learned.is_empty() {
                        if !mixed_session.is_empty() {
                            learned = with_case(&mixed_session, &letters);
                        } else if !plain_session.is_empty() {
                            learned = if typed_camel {
                                typed.clone()
                            } else {
                                with_case(&plain_session, &letters)
                            };
                        } else {
                            learned = typed.clone();
                        }
                    }
                }
            }
        }

        let score_against: &[u32] = if typed != typed_lower_text {
            &typed_lower
        } else {
            &letters
        };

        let stray = letters.len() > 1 && letters[1..].iter().any(|&c| c != lower_case(c));
        let mut main_camel_exact = String::new();
        let mut has_main_camel_cand = false;
        if stray && learned.is_empty() && !self.main.has(&typed) && !all_caps(&typed) {
            for (i, r) in ranked.iter().enumerate() {
                if !is_intentional_mixed_case(&utf8_decode(&r.word)) || !self.main.has(&r.word) {
                    continue;
                }
                if lower_case_word(&r.word) == typed_lower_text {
                    if main_camel_exact.is_empty() {
                        main_camel_exact = r.word.clone();
                    }
                    has_main_camel_cand = true;
                    break;
                }
                if i == 0
                    && normalized_score(score_against, &r.word, r.score) >= AUTOCORRECT_THRESHOLD
                {
                    has_main_camel_cand = true;
                }
            }
        }

        let read_small = learned.is_empty()
            && !self.main.has(&typed)
            && stray
            && !typed_camel
            && !all_caps(&typed)
            && main_has_lower;
        let read_main_camel = learned.is_empty() && stray && !main_camel_exact.is_empty();
        let cased: &[u32] = if read_small { &typed_lower } else { &letters };
        let word = if !learned.is_empty() {
            learned.clone()
        } else if read_main_camel {
            main_camel_exact
        } else {
            utf8_encode(cased)
        };
        let word_camel = is_intentional_mixed_case(&utf8_decode(&word));
        let has_in_ranked = |w: &str| ranked.iter().any(|r| r.word == w);

        let preserve_typed =
            !learned.is_empty() || exact_main_acronym || (typed_camel && !has_main_camel_cand);
        let mut lm_candidates: Vec<sebtype_lm::Candidate> = Vec::new();
        let mut typed_is_word = false;

        for w in ranked {
            let same = w.word == word || with_case(&w.word, cased) == word;
            typed_is_word |= same;
            if self.shortcuts.contains(&w.word) {
                continue;
            }
            if exact_main_acronym && w.kind == CandidateKind::Whitelist {
                continue;
            }
            let small = lower_case_word(&w.word);
            if !same
                && small == typed_lower_text
                && !is_intentional_mixed_case(&utf8_decode(&w.word))
                && (typed_camel || (word_camel && !self.main.has(&w.word)))
            {
                continue;
            }
            if !same
                && small != w.word
                && !all_caps(&w.word)
                && small.contains('\'')
                && has_in_ranked(&small)
            {
                continue;
            }
            lm_candidates.push(sebtype_lm::Candidate {
                word: if same { word.clone() } else { w.word.clone() },
                decoder_score: normalized_score(score_against, &w.word, w.score),
                learned: !same
                    && small.starts_with(&typed_lower_text)
                    && !self.main.has(&w.word)
                    && user_has(&w.word),
            });
        }

        // Keep up to 2 learned/personal mixed-case exact-prefix completions inside sebtype_lm's scored pool.
        if typed_lower_text.len() >= 2 {
            let mut user_promoted = 0usize;
            let mut user_insert_pos = lm_candidates.len().min(1);
            let mut ensure_prefix_candidate = |dw: &DecoderWord| {
                if user_promoted >= 2 {
                    return;
                }
                if !is_intentional_mixed_case(&utf8_decode(&dw.word)) {
                    return;
                }
                let wl = lower_case_word(&dw.word);
                if wl == typed_lower_text
                    || !wl.starts_with(&typed_lower_text)
                    || self.main.has(&dw.word)
                    || !user_has(&dw.word)
                {
                    return;
                }
                if self.shortcuts.contains(&dw.word) {
                    return;
                }
                for i in 0..lm_candidates.len() {
                    if lower_case_word(&lm_candidates[i].word) != wl {
                        continue;
                    }
                    if lm_candidates[i].word != dw.word {
                        return;
                    }
                    if i > user_insert_pos {
                        let cand = lm_candidates.remove(i);
                        lm_candidates.insert(user_insert_pos, cand);
                        user_insert_pos += 1;
                    } else {
                        user_insert_pos = user_insert_pos.max(i + 1);
                    }
                    user_promoted += 1;
                    return;
                }
                lm_candidates.insert(
                    user_insert_pos,
                    sebtype_lm::Candidate::learned(
                        dw.word.clone(),
                        normalized_score(score_against, &dw.word, dw.score),
                    ),
                );
                user_insert_pos += 1;
                user_promoted += 1;
            };
            for dw in &personal_hits {
                ensure_prefix_candidate(dw);
            }
            for dw in &history_hits {
                ensure_prefix_candidate(dw);
            }
        }

        // Inject up to 2 recent SessionCache prefix completions near the front.
        let mut injected = 0usize;
        let mut insert_pos = lm_candidates.len().min(1);
        for sw in &session_words {
            if injected >= 2 {
                break;
            }
            let sw_lower = lower_case_word(sw);
            if sw_lower == typed_lower_text {
                continue;
            }
            if lm_candidates
                .iter()
                .any(|c| lower_case_word(&c.word) == sw_lower)
            {
                continue;
            }
            lm_candidates.insert(
                insert_pos,
                sebtype_lm::Candidate {
                    word: sw.clone(),
                    decoder_score: 1.0,
                    learned: !self.main.has(sw),
                },
            );
            insert_pos += 1;
            injected += 1;
        }

        let lm_ctx = self.effective_lm_context();
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        let gen = st.gen;
        st.rank_wanted = Some(RankJob {
            context: lm_ctx,
            gen,
            kind: RankKind::Qwerty {
                typed: word,
                candidates: lm_candidates,
                typed_is_word,
                typed_is_learned: preserve_typed,
            },
        });
        st.rank_pending = true;
        self.shared.wake.notify_all();
    }

    pub(super) fn show(&mut self, mut strip: Vec<String>, mut committed: String) {
        let typed = utf8_encode(&self.typed);
        let letters = ascii_apostrophes_str(&typed);
        let before = self.context.as_bytes().last().copied().unwrap_or(b' ');
        if !self.autocorrect || self.resumed || is_tech_restraint_before(before) {
            if committed != letters
                && lower_case_word(&committed) == lower_case_word(&letters)
                && is_intentional_mixed_case(&utf8_decode(&committed))
                && !strip.contains(&committed)
            {
                strip.insert(0, committed);
            }
            committed = letters.clone();
        }
        let ps = self.personal.spellings();
        let spelt = |w: &str| -> String {
            if w == letters {
                return typed.clone();
            }
            if let Some(saved) = self.shortcut_spelling.get(w) {
                return with_case(saved, &self.typed);
            }
            if let Some(saved) = ps.get(w) {
                return with_case(saved, &self.typed);
            }
            if typed != letters {
                with_case(&curly_apostrophes(w), &self.typed)
            } else {
                with_case(w, &self.typed)
            }
        };
        for w in &mut strip {
            *w = spelt(w);
        }
        committed = spelt(&committed);
        self.strip.clear();
        self.correction = committed != typed;
        if self.correction {
            self.strip.push(committed);
        }
        self.strip.push(typed.clone());
        for w in strip {
            if w != typed && !self.strip.contains(&w) {
                self.strip.push(w);
            }
        }
    }

    pub(super) fn decision(&mut self) -> String {
        if self.t9_composing() {
            if self.decode_pending {
                self.decode_pending = false;
                self.t9_dispatch_lm();
            }
            self.take_ranking_for_space();
            return self.t9_preedit.clone();
        }
        if self.decode_pending {
            self.decode_typed();
        }
        self.take_ranking_for_space();
        if self.correction {
            self.strip.first().cloned().unwrap_or_default()
        } else {
            utf8_encode(&self.typed)
        }
    }
}

fn record_decoder_hit(dst: &mut Vec<DecoderWord>, w: &DecoderWord) {
    for e in dst.iter_mut() {
        if e.word == w.word {
            if w.score > e.score {
                *e = w.clone();
            }
            return;
        }
    }
    dst.push(w.clone());
}

#[allow(clippy::too_many_arguments)]
fn suggest_all_lexicons(
    main: &EnDict,
    personal: &EnPersonalStore,
    history: &EnHistoryStore,
    prox: &ProximityMap,
    input: &[u32],
    xs: &[i32],
    ys: &[i32],
    hist_freq_cb: FreqCallback<'_>,
    dict_ctx_boost: Option<ContextBoostCallback<'_>>,
    p_hits: &mut Vec<DecoderWord>,
    h_hits: &mut Vec<DecoderWord>,
) -> Vec<DecoderWord> {
    let mut out = Vec::new();
    for w in suggest_en_dict(main, prox, input, xs, ys, MAX_RESULTS, dict_ctx_boost) {
        add_result(&mut out, w, MAX_RESULTS);
    }
    let mut personal_mixed_by_lower: HashMap<String, String> = HashMap::new();
    if !personal.empty() {
        for w in suggest_memory_trie(personal.trie(), prox, input, xs, ys, None, MAX_RESULTS) {
            record_decoder_hit(p_hits, &w);
            if is_intentional_mixed_case(&utf8_decode(&w.word)) {
                personal_mixed_by_lower
                    .entry(lower_case_word(&w.word))
                    .or_insert_with(|| w.word.clone());
            }
            add_result(&mut out, w, MAX_RESULTS);
        }
    }
    if !history.trie().empty() {
        for mut w in suggest_memory_trie(
            history.trie(),
            prox,
            input,
            xs,
            ys,
            Some(hist_freq_cb),
            MAX_RESULTS,
        ) {
            if !main.has(&w.word) && !is_intentional_mixed_case(&utf8_decode(&w.word)) {
                if let Some(mixed) = personal_mixed_by_lower.get(&lower_case_word(&w.word)) {
                    w.word = mixed.clone();
                }
            }
            record_decoder_hit(h_hits, &w);
            add_result(&mut out, w, MAX_RESULTS);
        }
    }
    out
}
