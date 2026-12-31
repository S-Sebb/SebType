//! Word committing, history learning, autocorrect revert, and cursor-based word reopening for
//! `EnglishEngine`. Apache-2.0, SebType.

use sebtype_core::storage::now_unix_sec;
use sebtype_core::{Field, Lang, RecentContext};

use crate::dict::MAX_WORD_LENGTH;
use crate::store::LearnUndo;
use crate::unicode::{has_internal_upper_latin, utf8_decode, utf8_encode};

use super::text::{
    ascii_apostrophe, ascii_apostrophes_str, in_capitals, is_intentional_mixed_case,
    is_leading_apostrophe_contraction, is_letter, is_non_sentence_period,
    is_single_lower_title_shape, is_tech_restraint_before, lower_case, lower_case_word,
    ngram_context,
};
use super::EnglishEngine;

pub(super) struct Correction {
    pub(super) typed: Vec<u32>,
    pub(super) xs: Vec<i32>,
    pub(super) ys: Vec<i32>,
    pub(super) committed: String,
    pub(super) undo: Option<LearnUndo>,
    pub(super) separator: String,
}

impl EnglishEngine {
    pub(super) fn space_ends_sentence(&self) -> bool {
        if !self.context.ends_with(' ') || self.context.len() < 2 {
            return false;
        }
        let Some(ch) = self.context[..self.context.len() - 1].chars().next_back() else {
            return false;
        };
        let c = ch as u32;
        is_letter(c)
            || (b'0' as u32..=b'9' as u32).contains(&c)
            || matches!(c, 0x29 | 0x5d | 0x7d | 0x22 | 0x27)
    }

    pub(super) fn typed_changed(&mut self) {
        self.changed();
        self.decode_pending = true;
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        st.rank_pending = false;
        st.rank_wanted = None;
    }

    #[inline]
    pub(super) fn composing_now(&self) -> bool {
        !self.typed.is_empty() || !self.t9_steps.is_empty()
    }

    #[inline]
    pub(super) fn typed_starts_with_apostrophe(&self) -> bool {
        self.typed
            .first()
            .is_some_and(|&c| ascii_apostrophe(c) == b'\'' as u32)
    }

    #[inline]
    pub(super) fn typed_ends_with_apostrophe(&self) -> bool {
        self.typed
            .last()
            .is_some_and(|&c| ascii_apostrophe(c) == b'\'' as u32)
    }

    pub(super) fn current_preedit_text(&self) -> String {
        if self.t9_composing() {
            self.t9_preedit.clone()
        } else {
            utf8_encode(&self.typed)
        }
    }

    pub(super) fn note_session_commit(&mut self, word: &str, suppressed: bool) {
        if self.field != Field::Text || !self.learning || self.recent_scope.is_empty() {
            return;
        }
        let ascii = ascii_apostrophes_str(word);
        let trimmed = ascii.trim_matches('\'');
        if trimmed.len() < 2 {
            return;
        }
        let key = trimmed.to_owned();
        if !suppressed && !self.session_suppressed.contains_key(&key) {
            return;
        }
        if self.session_suppressed.contains_key(&key) {
            let live = self.recent.as_ref().is_some_and(|r| {
                r.matching_entries(&self.recent_scope, &key, 8, Some(Lang::English))
                    .iter()
                    .any(|e| ascii_apostrophes_str(&e.text) == key)
            });
            if !live {
                self.session_suppressed.remove(&key);
            }
        }
        if suppressed {
            *self.session_suppressed.entry(key).or_insert(0) += 1;
        }
    }

    pub(super) fn commit_typed(&mut self) {
        self.commit_typed_with_next(0);
    }

    pub(super) fn commit_typed_with_next(&mut self, next_c: u32) {
        self.leave_tail();
        if self.t9_composing() {
            let text = self.t9_preedit.clone();
            self.reset_word();
            self.commit.push_str(&text);
            self.context.push_str(&text);
            return;
        }
        if self.typed.is_empty() {
            return;
        }
        let typed = utf8_encode(&self.typed);
        let tech_before = self
            .context
            .as_bytes()
            .last()
            .copied()
            .is_some_and(is_tech_restraint_before);
        let tech_after = next_c != 0 && next_c <= 0x7f && is_tech_restraint_before(next_c as u8);
        self.note_session_commit(&typed, tech_before || tech_after);
        self.reset_word();
        self.commit.push_str(&typed);
        self.context.push_str(&typed);
    }

    pub(super) fn commit_word(&mut self, word: &str, picked: bool) -> Option<LearnUndo> {
        let tech_before = !picked
            && self
                .context
                .as_bytes()
                .last()
                .copied()
                .is_some_and(is_tech_restraint_before);
        self.note_session_commit(word, tech_before);
        let undo = self.learn_word(word, picked);
        self.reset_word();
        self.commit.push_str(word);
        self.context.push_str(word);
        undo
    }

    fn learn_word(&mut self, typed: &str, picked: bool) -> Option<LearnUndo> {
        let word = ascii_apostrophes_str(typed);
        let word_cps = utf8_decode(&word);
        if !self.learning
            || self.paths.user_dir.is_empty()
            || !self.main.valid()
            || word.is_empty()
            || word_cps.len() >= MAX_WORD_LENGTH
        {
            return None;
        }
        if !word_cps.iter().any(|&c| is_letter(c)) {
            return None;
        }
        if word.starts_with('\'') && !is_leading_apostrophe_contraction(&word) {
            return None;
        }
        if !picked
            && self
                .context
                .as_bytes()
                .last()
                .copied()
                .is_some_and(is_tech_restraint_before)
        {
            return None;
        }
        let lower_word = lower_case_word(&word);
        if self.main.offensive(&word) || self.main.offensive(&lower_word) {
            return None;
        }
        let mut learned = word.clone();
        let end = self
            .context
            .as_bytes()
            .iter()
            .rposition(|&b| b != b' ' && b != b'\t');
        let sentence_start = match end {
            None => true,
            Some(idx) => {
                let b = self.context.as_bytes()[idx];
                b == b'\n'
                    || b == b'!'
                    || b == b'?'
                    || (b == b'.' && !is_non_sentence_period(&self.context, idx))
            }
        };
        let all_upper = in_capitals(&word_cps);
        let intentional_mixed = is_intentional_mixed_case(&word_cps);
        let single_lower_title = is_single_lower_title_shape(&word_cps);
        let internal_mixed = has_internal_upper_latin(&word_cps) && !all_upper;
        let known = self.main.has(&word) || self.history.has(&word) || self.personal.has(&word);
        if internal_mixed && (!intentional_mixed || single_lower_title) && !picked && !known {
            return None;
        }
        let keep_mixed = (intentional_mixed && (!single_lower_title || known || picked))
            || (internal_mixed && picked);
        if sentence_start && !keep_mixed && (self.main.has(&lower_word) || (!known && !all_upper)) {
            learned = lower_word.clone();
        }
        let ctx = ngram_context(&ascii_apostrophes_str(&self.context));
        self.history.learn_with_undo(
            &ctx,
            &learned,
            known || picked,
            now_unix_sec(),
            keep_mixed && !self.main.has(&lower_word),
        )
    }

    pub(super) fn revert(&mut self, last: Correction) -> bool {
        if !self.paths.user_dir.is_empty() {
            if let Some(undo) = last.undo {
                self.history.rollback_learn(undo);
            }
        }
        let typed = utf8_encode(&last.typed);
        self.edit.delete_before =
            (last.committed.chars().count() + last.separator.chars().count()) as i32;
        let drop_bytes = (last.committed.len() + last.separator.len()).min(self.context.len());
        let mut new_len = self.context.len() - drop_bytes;
        while new_len > 0 && !self.context.is_char_boundary(new_len) {
            new_len -= 1;
        }
        self.context.truncate(new_len);
        if last.separator == " " {
            self.typed = last.typed;
            self.xs = last.xs;
            self.ys = last.ys;
            self.resumed = true;
            self.phantom_space = true;
            self.typed_changed();
        } else {
            self.commit.push_str(&typed);
            self.commit.push_str(&last.separator);
            self.context.push_str(&typed);
            self.context.push_str(&last.separator);
            self.changed();
        }
        true
    }

    pub(super) fn reopen(&mut self, deleted: i32) -> bool {
        if self.field != Field::Text || !self.main.valid() || self.t9_active() {
            return false;
        }
        let is_part = |c: u32| is_letter(c) || ascii_apostrophe(c) == b'\'' as u32;
        let mut reopen_start = self.context.len().saturating_sub(4 * MAX_WORD_LENGTH);
        while reopen_start < self.context.len() && !self.context.is_char_boundary(reopen_start) {
            reopen_start += 1;
        }
        let before = utf8_decode(&self.context[reopen_start..]);
        let mut start = before.len();
        while start > 0 && is_part(before[start - 1]) {
            start -= 1;
        }
        let mut word: Vec<u32> = before[start..].to_vec();

        let mut after_end_byte = self.after.len().min(4 * MAX_WORD_LENGTH);
        while after_end_byte > 0 && !self.after.is_char_boundary(after_end_byte) {
            after_end_byte -= 1;
        }
        let after_cps = utf8_decode(&self.after[..after_end_byte]);
        let mut end = 0usize;
        while end < after_cps.len() && is_part(after_cps[end]) {
            end += 1;
        }
        while end > 0 && !is_letter(after_cps[end - 1]) {
            end -= 1;
        }
        word.extend_from_slice(&after_cps[..end]);

        let leading = word
            .iter()
            .position(|&c| is_letter(c))
            .unwrap_or(word.len());
        let tail = end;
        let head = word.len() - tail;
        if leading == word.len() || leading > head || word.len() >= MAX_WORD_LENGTH {
            return false;
        }
        word.drain(..leading);

        let head_bytes = utf8_encode(&word[..word.len() - tail]).len();
        let tail_bytes = utf8_encode(&after_cps[..end]).len();
        let new_ctx_len = self.context.len().saturating_sub(head_bytes);
        self.context.truncate(new_ctx_len);
        self.after.drain(..tail_bytes.min(self.after.len()));

        self.edit.recompose = true;
        self.edit.compose_before = (head - leading) as i32 + deleted;
        self.edit.compose_after = tail as i32;
        self.typed = word;
        self.xs.clear();
        self.ys.clear();
        for &c in &self.typed {
            let (x, y) = self.prox.key_center(lower_case(ascii_apostrophe(c)));
            self.xs.push(x);
            self.ys.push(y);
        }
        self.tail = tail;
        self.resumed = true;
        self.load_model();
        self.typed_changed();
        true
    }

    pub(super) fn reopen_before_deleted(&mut self) -> bool {
        if self.selection
            || self.context.len() < 2
            || self
                .after
                .chars()
                .next()
                .is_some_and(|ch| is_letter(ch as u32))
        {
            return false;
        }
        let last = *self.context.as_bytes().last().unwrap();
        if last >= 0x80 || is_letter(last as u32) || last == b'\'' {
            return false;
        }
        self.context.pop();
        if self.reopen(1) {
            return true;
        }
        self.context.push(last as char);
        false
    }

    pub(super) fn leave_tail(&mut self) {
        if self.tail == 0 {
            return;
        }
        let keep = self.typed.len().saturating_sub(self.tail);
        let tail_text = utf8_encode(&self.typed[keep..]);
        self.after.insert_str(0, &tail_text);
        self.typed.truncate(keep);
        self.xs.truncate(keep);
        self.ys.truncate(keep);
        self.tail = 0;
        self.edit.recompose = true;
        self.edit.compose_before = self.typed.len() as i32;
        self.edit.compose_after = 0;
        if self.typed.is_empty() {
            self.reset_word();
        } else {
            self.typed_changed();
        }
    }

    pub(super) fn reset_word(&mut self) {
        self.typed.clear();
        self.xs.clear();
        self.ys.clear();
        self.strip.clear();
        self.t9_steps.clear();
        self.t9_exact.clear();
        self.t9_completions.clear();
        self.t9_preedit.clear();
        self.t9_literal.clear();
        self.t9_best_prefix.clear();
        self.t9_all_literal = false;
        self.correction = false;
        self.decode_pending = false;
        self.resumed = false;
        self.phantom_space = false;
        self.after_pick = false;
        self.after_join_punct = None;
        self.tail = 0;
        self.last_correction = None;
        self.last_double_space_period = false;
        self.last_space = None;
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        st.rank_pending = false;
        st.rank_wanted = None;
    }

    pub(super) fn drop_last_char(&mut self) {
        RecentContext::pop_last_utf8_char(&mut self.context);
    }
}
