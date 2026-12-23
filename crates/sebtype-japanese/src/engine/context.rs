//! Surrounding-text context synchronization and previous-word POS/entry resolution for
//! [`JapaneseEngine`]. Apache-2.0, SebType.

use sebtype_core::Field;

use crate::dict::{encode_reading, is_hiragana, is_katakana, next_codepoint, TRIE_LEAF_BIT};
use crate::lattice::PrevContext;
use crate::store::POS_NOUN;

use super::{JapaneseEngine, State};

impl JapaneseEngine {
    pub(super) fn is_sentence_end_cp(cp: u32) -> bool {
        matches!(
            cp,
            0x3002 | 0xFF01 | 0xFF1F | 0x21 | 0x3F | 0x2E | 0x2C | 0x0A | 0x0D
        )
    }

    pub(super) fn ends_with_sentence_punct(s: &str) -> bool {
        let Some(last) = s.chars().next_back() else {
            return true;
        };
        Self::is_sentence_end_cp(last as u32)
    }

    pub(super) fn prev_ctx(&self) -> PrevContext<'_> {
        if self.field == Field::Password {
            return PrevContext::default();
        }
        if self.last_committed_surface.is_empty()
            && self.last_committed_rid == 0
            && self.last_committed_entry_id == u32::MAX
        {
            return PrevContext::default();
        }
        if !self.last_committed_surface.is_empty()
            && Self::ends_with_sentence_punct(&self.last_committed_surface)
        {
            return PrevContext::default();
        }
        PrevContext {
            rid: self.last_committed_rid,
            entry_id: self.last_committed_entry_id,
            surface: &self.last_committed_surface,
        }
    }

    fn clear_last_n_best(&mut self) {
        self.last_n_best_reading.clear();
        self.last_n_best_prev_rid = 0;
        self.last_n_best_prev_entry_id = u32::MAX;
        self.last_n_best_prev_surface.clear();
        self.last_n_best.clear();
        self.last_n_best_k = 0;
    }

    fn is_kanji_cp(cp: u32) -> bool {
        (0x4E00..=0x9FFF).contains(&cp)
            || (0x3400..=0x4DBF).contains(&cp)
            || (0xF900..=0xFAFF).contains(&cp)
            || cp == 0x3005
    }

    fn is_standalone_particle(cp: u32) -> bool {
        matches!(
            char::from_u32(cp),
            Some('は' | 'が' | 'を' | 'に' | 'で' | 'と' | 'へ' | 'の' | 'も' | 'や' | 'か')
        )
    }

    fn refresh_for_context_change(&mut self) {
        self.clear_last_n_best();
        if self.state == State::Conversion && !self.segments.is_empty() {
            self.segments[0].candidates_built = false;
        }
        if self.touch {
            if self.state == State::Conversion {
                self.refresh_touch_conversion_list();
            } else if matches!(self.state, State::Precomposition | State::Composition) {
                self.refresh_touch_list();
            }
        } else if matches!(self.state, State::Composition | State::Prediction) {
            let was_prediction = self.state == State::Prediction;
            self.refresh_suggestions();
            if was_prediction {
                if self.suggestions.is_empty() {
                    self.state = State::Composition;
                    self.pred_cursor = -1;
                } else {
                    self.state = State::Prediction;
                    self.pred_cursor = 0;
                }
            }
        }
    }

    pub(super) fn sync_prev_context_from_before(&mut self) {
        let old_surface = self.last_committed_surface.clone();
        let old_rid = self.last_committed_rid;
        let old_entry_id = self.last_committed_entry_id;

        let finish = |this: &mut Self| {
            if this.last_committed_surface != old_surface
                || this.last_committed_rid != old_rid
                || this.last_committed_entry_id != old_entry_id
            {
                this.refresh_for_context_change();
            }
        };

        let same_before = self.has_synced_before && self.before == self.last_synced_before;
        self.last_synced_before = self.before.clone();
        self.has_synced_before = true;

        if self.before.is_empty() || Self::ends_with_sentence_punct(&self.before) {
            self.last_committed_surface.clear();
            self.last_committed_rid = 0;
            self.last_committed_entry_id = u32::MAX;
            self.last_committed_from_own_commit = false;
            finish(self);
            return;
        }
        if same_before {
            return;
        }
        if self.last_committed_from_own_commit
            && !self.last_committed_surface.is_empty()
            && self.before.ends_with(&self.last_committed_surface)
        {
            let mut attached_to_stem = false;
            if self.before.len() > self.last_committed_surface.len() {
                let prefix = &self.before[..self.before.len() - self.last_committed_surface.len()];
                if let (Some(prev_ch), Some(first_ch)) = (
                    prefix.chars().next_back(),
                    self.last_committed_surface.chars().next(),
                ) {
                    let single_char_hira = first_ch.len_utf8() == self.last_committed_surface.len()
                        && is_hiragana(first_ch as u32);
                    let prev_cp = prev_ch as u32;
                    if single_char_hira
                        && (Self::is_kanji_cp(prev_cp) || is_katakana(prev_cp))
                        && !Self::is_standalone_particle(first_ch as u32)
                    {
                        attached_to_stem = true;
                    }
                }
            }
            if !attached_to_stem {
                return;
            }
        }
        self.last_committed_surface.clear();
        self.last_committed_rid = 0;
        self.last_committed_entry_id = u32::MAX;
        self.last_committed_from_own_commit = false;

        let mut tail_start = self.before.len().saturating_sub(32);
        while tail_start < self.before.len() && !self.before.is_char_boundary(tail_start) {
            tail_start += 1;
        }
        let tail = &self.before[tail_start..];
        let mut char_offs = Vec::new();
        let mut cps = Vec::new();
        let mut pos = 0usize;
        while pos < tail.len() {
            char_offs.push(pos);
            cps.push(next_codepoint(tail, &mut pos));
        }
        char_offs.push(tail.len());
        if cps.is_empty() {
            finish(self);
            return;
        }

        let is_sep = |cp: u32| {
            Self::is_sentence_end_cp(cp)
                || cp == ' ' as u32
                || cp == '\t' as u32
                || cp == 0x3000
                || cp == 0x3001
        };

        // 1. Check JaStore transitions for longest trailing 1..4 char suffix
        let mut token_count = 0usize;
        while token_count < 4
            && token_count < cps.len()
            && !is_sep(cps[cps.len() - 1 - token_count])
        {
            token_count += 1;
        }
        for len in (1..=token_count).rev() {
            let start_idx = cps.len() - len;
            let cand = &tail[char_offs[start_idx]..];
            if !self.store.lookup_next(cand, 1).is_empty() {
                self.last_committed_surface = cand.to_owned();
                break;
            }
        }

        // 2. Resolve trailing 1..4 hiragana particle/word via ja.dict TRIE
        if !self.dict.valid() {
            finish(self);
            return;
        }
        let mut hira_count = 0usize;
        while hira_count < cps.len() && is_hiragana(cps[cps.len() - 1 - hira_count]) {
            hira_count += 1;
        }
        let max_len = hira_count.min(4);
        let mut ids = Vec::new();
        for len in (1..=max_len).rev() {
            let start_idx = cps.len() - len;
            let has_before = start_idx > 0;
            let before_cp = if has_before { cps[start_idx - 1] } else { 0 };
            if len == 1 {
                if has_before
                    && (Self::is_kanji_cp(before_cp) || is_hiragana(before_cp))
                    && !Self::is_standalone_particle(*cps.last().unwrap())
                {
                    continue;
                }
            } else if len < hira_count {
                continue;
            }
            let suf = &tail[char_offs[start_idx]..];
            if !encode_reading(suf, &mut ids) || ids.is_empty() {
                continue;
            }
            let mut cur = 0u32;
            let mut ok = true;
            for &kid in &ids {
                if (cur & TRIE_LEAF_BIT) != 0 {
                    ok = false;
                    break;
                }
                let Some(nxt) = self.dict.trie_step(cur, kid) else {
                    ok = false;
                    break;
                };
                cur = nxt;
            }
            if !ok {
                continue;
            }
            let posts = self.dict.postings_for(cur);
            let noun_lid = self.dict.lookup_user_pos(POS_NOUN).lid;
            let mut best_rid_eid = u32::MAX;
            let mut best_rid_score = 1_000_000_000i32;
            let mut best_entry_cost = 1_000_000_000i32;
            let mut best_bigr_eid = u32::MAX;
            let mut best_bigr_cost = 1_000_000_000i32;
            for eid in posts.iter() {
                if self.dict.entry_surface(eid, suf) != suf {
                    continue;
                }
                let e = self.dict.entry(eid);
                let ec = e.cost as i32;
                if ec < best_entry_cost {
                    best_entry_cost = ec;
                }
                let rid_score = ec + self.dict.conn_cost(e.rid, noun_lid);
                if rid_score < best_rid_score {
                    best_rid_score = rid_score;
                    best_rid_eid = eid;
                }
                if !self.dict.bigrams_for_entry(eid).is_empty() && ec < best_bigr_cost {
                    best_bigr_cost = ec;
                    best_bigr_eid = eid;
                }
            }
            if best_rid_eid != u32::MAX && best_entry_cost <= 2500 {
                let e = self.dict.entry(best_rid_eid);
                self.last_committed_rid = e.rid;
                if best_bigr_eid != u32::MAX && best_bigr_cost <= best_entry_cost + 500 {
                    self.last_committed_entry_id = best_bigr_eid;
                } else {
                    self.last_committed_entry_id = best_rid_eid;
                }
                if self.last_committed_surface.is_empty() {
                    self.last_committed_surface = suf.to_owned();
                }
                break;
            }
        }
        finish(self);
    }
}
