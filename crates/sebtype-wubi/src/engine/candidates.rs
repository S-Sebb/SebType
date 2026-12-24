//! Candidate assembly, optional Pinyin fallback (混输), and LM tie-breaking for [`WubiEngine`].

use std::collections::HashSet;
use std::mem;

use sebtype_core::{Candidate, Engine, Field, Key, Lang, RecentContext};

use super::pinyin_detect::{is_exact_pinyin, is_leading_z_pinyin, is_z_prefixed_pinyin};
use super::{WubiEngine, LM_MAX_SCORED, LM_RANK_WEIGHT, MAX_CONTEXT_BYTES, SESSION_BOOST};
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
    pub pinyin: Option<PinyinOrigin>,
}

impl WubiCandidate {
    pub(super) fn is_from_pinyin(&self) -> bool {
        self.pinyin.is_some()
    }
}

fn push_unique(seen: &mut HashSet<String>, cands: &mut Vec<WubiCandidate>, c: WubiCandidate) {
    if !c.text.is_empty() && seen.insert(c.text.clone()) {
        cands.push(c);
    }
}

impl WubiEngine {
    pub(super) fn effective_lm_context(&self) -> String {
        if self.field != Field::Text || self.recent_scope.is_empty() {
            return self.context_before.clone();
        }
        let Some(ref recent) = self.recent else {
            return self.context_before.clone();
        };
        let rec = self.to_simplified(&recent.recent_text(&self.recent_scope, MAX_CONTEXT_BYTES));
        RecentContext::compose_context(&rec, &self.context_before, MAX_CONTEXT_BYTES)
    }

    pub(super) fn reverse_code_hint(&self, simplified_text: &str) -> String {
        if let Some(rev) = self.dict.lookup_reverse(simplified_text) {
            return rev.short_code;
        }
        self.dict.encode_phrase(simplified_text)
    }

    pub(super) fn sync_pinyin_fallback_context(&mut self) {
        if self.pinyin_fallback.is_none() {
            return;
        }
        let eff = if self.field != Field::Password {
            if !self.context_before.is_empty() {
                self.context_before.clone()
            } else if self.field == Field::Text && !self.recent_scope.is_empty() {
                self.recent
                    .as_ref()
                    .map(|r| r.recent_text(&self.recent_scope, 64))
                    .unwrap_or_default()
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        let simp = if eff.is_empty() {
            String::new()
        } else {
            self.to_simplified(&eff)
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
        if self.pinyin_fallback.is_none() || query.is_empty() || max_results <= 0 {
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
            let hint = self.reverse_code_hint(&pc.text);
            out.push(WubiCandidate {
                text: pc.text,
                comment: hint.clone(),
                code: hint,
                learned: pc.learned,
                my_word: false,
                pinyin: Some(PinyinOrigin {
                    query: query.to_owned(),
                    index: i as i32,
                }),
            });
        }
        (out, preedit_text, exhausted)
    }

    fn apply_lm_tie_break(&mut self, exact_dict: &mut Vec<WubiCandidate>) {
        if self.lm_score.is_none() || self.raw_input.len() != 4 || exact_dict.len() < 2 {
            return;
        }
        let eff_ctx = self.effective_lm_context();
        if eff_ctx.is_empty() {
            return;
        }
        let n = exact_dict.len().min(LM_MAX_SCORED);
        let texts: Vec<String> = exact_dict[..n].iter().map(|c| c.text.clone()).collect();
        let scores = (self.lm_score.as_mut().unwrap())(&eff_ctx, &texts);
        if scores.len() != n {
            return;
        }

        let mut session_weights = vec![0.0f32; n];
        if self.field == Field::Text && self.learning && !self.recent_scope.is_empty() {
            if let Some(ref recent) = self.recent {
                for (i, sw) in session_weights.iter_mut().enumerate() {
                    let simp = &exact_dict[i].text;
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
                    *sw = w;
                }
            }
        }

        let mut ranked: Vec<(usize, f32)> = (0..n)
            .map(|i| {
                let lp = if scores[i].is_finite() {
                    scores[i]
                } else {
                    -1e6
                };
                let prior = -LM_RANK_WEIGHT * (1.0 + i as f32).ln();
                let rec = SESSION_BOOST * session_weights[i];
                (i, lp + prior + rec)
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

        let mut old = mem::take(exact_dict);
        let mut slots: Vec<Option<WubiCandidate>> = old.drain(..n).map(Some).collect();
        let mut reordered = Vec::with_capacity(n + old.len());
        for (orig_idx, _) in ranked {
            if let Some(c) = slots[orig_idx].take() {
                reordered.push(c);
            }
        }
        reordered.extend(old);
        *exact_dict = reordered;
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
            self.populate_pure_wubi(target, &mut seen, &mut cands);
            return;
        }

        // Case 3: Pure Wubi 'z' wildcard pattern (2..=4 letters containing 'z').
        let z_pinyin_mode = self.pinyin_fallback.is_some()
            && !has_apos
            && (is_leading_z_pinyin(&self.raw_input) || is_z_prefixed_pinyin(&self.raw_input));
        if !self.force_pinyin_mode
            && !z_pinyin_mode
            && has_wildcard
            && !has_apos
            && self.raw_input.len() <= 4
            && is_valid_wubi_pattern(&self.raw_input)
        {
            self.populate_wildcard(target, &mut seen, &mut cands);
            return;
        }

        // Case 4: Pinyin fallback / 混输.
        if self.pinyin_fallback.is_some() {
            let (py_query, stripped_z) = if is_z_prefixed_pinyin(&self.raw_input) {
                (self.raw_input[1..].to_owned(), true)
            } else {
                (self.raw_input.clone(), false)
            };
            let (py_cands, mut py_pre, py_exhausted) =
                self.query_pinyin_fallback(&py_query, target + 4, true);
            if stripped_z && !py_pre.is_empty() {
                py_pre = format!("z {py_pre}");
            }
            self.pinyin_preedit = py_pre;
            for pc in py_cands {
                push_unique(&mut seen, &mut cands, pc);
            }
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
        cands: &mut Vec<WubiCandidate>,
    ) {
        let user_exact = self.store.lookup_exact(&self.raw_input);

        // 2a. Explicit My words stay pinned at rank 0.
        for m in user_exact.iter().filter(|m| m.my_word) {
            push_unique(
                seen,
                cands,
                WubiCandidate {
                    text: m.text.clone(),
                    comment: String::new(),
                    code: m.code.clone(),
                    learned: true,
                    my_word: true,
                    pinyin: None,
                },
            );
        }

        // 2b. Load all fixed dictionary exact matches before lower-priority candidates.
        let mut exact_dict: Vec<WubiCandidate> = self
            .dict
            .lookup_exact(&self.raw_input, usize::MAX)
            .into_iter()
            .filter(|m| !seen.contains(m.text))
            .map(|m| WubiCandidate {
                text: m.text.to_owned(),
                comment: String::new(),
                code: self.raw_input.clone(),
                learned: false,
                my_word: false,
                pinyin: None,
            })
            .collect();
        self.apply_lm_tie_break(&mut exact_dict);
        for c in exact_dict {
            push_unique(seen, cands, c);
        }

        // 2c. Novel learned / user words not already in the fixed dictionary.
        for m in user_exact.iter().filter(|m| !m.my_word) {
            push_unique(
                seen,
                cands,
                WubiCandidate {
                    text: m.text.clone(),
                    comment: String::new(),
                    code: m.code.clone(),
                    learned: m.learned,
                    my_word: false,
                    pinyin: None,
                },
            );
        }

        // 2d. Secondary Pinyin 混输 candidates for valid 2..=4 letter Pinyin.
        let mut py_exhausted = true;
        if self.pinyin_fallback.is_some() && is_exact_pinyin(&self.raw_input) {
            let py_rem = (target - cands.len() as i32).max(0);
            let py_budget = (py_rem + seen.len() as i32 + 4).max(self.page_size.max(8));
            let raw = self.raw_input.clone();
            let (py_cands, _, exh) = self.query_pinyin_fallback(&raw, py_budget, false);
            py_exhausted = exh;
            for pc in py_cands {
                if is_all_han(&pc.text) {
                    push_unique(seen, cands, pc);
                }
            }
        }

        // 2e. Prefix completions for 1..=3 letter Wubi codes (showing "~suffix" hint).
        let mut prefix_exhausted = true;
        if self.raw_input.len() < 4 && py_exhausted && (cands.len() as i32) < target {
            let rem = (target - cands.len() as i32) as usize;
            let raw_len = self.raw_input.len();
            for m in self.store.lookup_prefix(&self.raw_input, rem + seen.len()) {
                let hint = if m.code.len() > raw_len {
                    format!("~{}", &m.code[raw_len..])
                } else {
                    String::new()
                };
                push_unique(
                    seen,
                    cands,
                    WubiCandidate {
                        text: m.text,
                        comment: hint,
                        code: m.code,
                        learned: m.learned,
                        my_word: m.my_word,
                        pinyin: None,
                    },
                );
            }
            let dict_budget = (target as usize) + seen.len();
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
                push_unique(
                    seen,
                    cands,
                    WubiCandidate {
                        text: m.text.to_owned(),
                        comment: hint,
                        code: full_code,
                        learned: false,
                        my_word: false,
                        pinyin: None,
                    },
                );
            }
        }

        self.cands_exhausted = py_exhausted && prefix_exhausted && (cands.len() as i32) < target;
        self.cands = mem::take(cands);
    }

    fn populate_wildcard(
        &mut self,
        target: i32,
        seen: &mut HashSet<String>,
        cands: &mut Vec<WubiCandidate>,
    ) {
        let wild_budget = (target as usize) + seen.len();
        for m in self.store.lookup_wildcard(&self.raw_input, wild_budget) {
            push_unique(
                seen,
                cands,
                WubiCandidate {
                    text: m.text,
                    comment: m.code.clone(),
                    code: m.code,
                    learned: m.learned,
                    my_word: m.my_word,
                    pinyin: None,
                },
            );
        }
        let dict_wild = self.dict.lookup_wildcard(&self.raw_input, wild_budget);
        let wild_exhausted = dict_wild.len() < wild_budget;
        for m in dict_wild {
            if (cands.len() as i32) >= target {
                break;
            }
            let code = unpack_code(m.code_key);
            push_unique(
                seen,
                cands,
                WubiCandidate {
                    text: m.text.to_owned(),
                    comment: code.clone(),
                    code,
                    learned: false,
                    my_word: false,
                    pinyin: None,
                },
            );
        }
        self.cands_exhausted = wild_exhausted && (cands.len() as i32) < target;
        self.cands = mem::take(cands);
    }

    pub(super) fn to_public_candidate(&self, c: &WubiCandidate, is_first: bool) -> Candidate {
        Candidate {
            text: if self.traditional {
                self.to_traditional(&c.text)
            } else {
                c.text.clone()
            },
            comment: c.comment.clone(),
            learned: is_first && c.learned,
            sentence: false,
            partial: false,
        }
    }
}
