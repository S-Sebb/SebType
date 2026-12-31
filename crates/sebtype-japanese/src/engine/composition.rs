//! Composition lifecycle, conversion entry, segment candidate building, commit, undo, and
//! learned-candidate deletion for [`JapaneseEngine`]. Apache-2.0, SebType.

use sebtype_core::Field;

use crate::dict::utf8_char_count;
use crate::lattice::JaCandidate;
use crate::store::{LearnUndoRecord, TransitionUndoRecord};

use super::{JapaneseEngine, State, UndoSnapshot};

impl JapaneseEngine {
    pub(super) fn can_learn(&self) -> bool {
        self.learning
            && !self.no_history
            && !matches!(
                self.field,
                Field::Password | Field::Number | Field::Phone | Field::Plain
            )
    }

    pub(super) fn reset_composition(&mut self) {
        self.romaji.clear();
        self.segments.clear();
        self.suggestions.clear();
        self.focused_seg = 0;
        self.pred_cursor = -1;
        self.window_visible = false;
        self.no_history = false;
        self.forced_mode_transform = false;
        self.first_seg_boost.clear();
        self.last_n_best_reading.clear();
        self.last_n_best_no_history = false;
        self.last_n_best_katakana = false;
        self.last_n_best_prev_rid = 0;
        self.last_n_best_prev_entry_id = u32::MAX;
        self.last_n_best_prev_surface.clear();
        self.last_n_best.clear();
        self.last_n_best_k = 0;
        self.f9_cycle = 0;
        self.f10_cycle = 0;
        self.state = State::Precomposition;
    }

    pub(super) fn perform_undo(&mut self, check_context: bool, before: &str) -> bool {
        let Some(ref snap) = self.undo_snapshot else {
            return false;
        };
        if check_context && !before.ends_with(&snap.committed_text) {
            return false;
        }
        let snap = self.undo_snapshot.take().unwrap();

        self.store
            .rollback_learn(&snap.learned_records, &snap.transition_records);
        self.last_committed_surface = snap.prev_last_committed_surface;
        self.last_committed_rid = snap.prev_last_committed_rid;
        self.last_committed_entry_id = snap.prev_last_committed_entry_id;
        self.last_committed_from_own_commit = snap.prev_last_committed_from_own_commit;
        self.has_synced_before = false;

        self.edit.delete_before = snap.delete_before;
        self.edit.delete_after = snap.delete_after;
        self.romaji.restore(&snap.romaji);
        self.segments = snap.segments;
        for seg in &mut self.segments {
            seg.candidates_built = false;
        }
        self.focused_seg = snap.focused_seg;
        self.state = snap.prev_state;
        self.window_visible = !self.touch && self.state == State::Conversion;
        let mode_changed = snap.katakana_mode != self.is_katakana_mode();

        if self.state == State::Conversion && mode_changed {
            self.last_n_best_reading.clear();
            self.last_n_best.clear();
            self.last_n_best_k = 0;
            self.enter_conversion(self.no_history);
        } else if matches!(self.state, State::Composition | State::Prediction) {
            self.refresh_suggestions();
            if self.state == State::Prediction {
                if self.suggestions.is_empty() {
                    self.state = State::Composition;
                    self.pred_cursor = -1;
                } else {
                    self.pred_cursor = if mode_changed {
                        0
                    } else {
                        snap.pred_cursor
                            .max(0)
                            .min(self.suggestions.len() as i32 - 1)
                    };
                }
            }
        }
        if self.touch {
            if self.state == State::Conversion {
                self.refresh_touch_conversion_list();
            } else {
                self.refresh_touch_list();
            }
        }
        true
    }

    fn make_undo_snapshot(
        &self,
        committed_text: &str,
        prev_state: State,
        cursor_offset: i8,
    ) -> UndoSnapshot {
        let total_chars = utf8_char_count(committed_text) as i32;
        let after_chars = if cursor_offset < 0 {
            (-(cursor_offset as i32)).clamp(0, total_chars)
        } else {
            0
        };
        UndoSnapshot {
            committed_text: committed_text.to_owned(),
            delete_before: total_chars - after_chars,
            delete_after: after_chars,
            romaji: self.romaji.snapshot(),
            segments: self.segments.clone(),
            focused_seg: self.focused_seg,
            pred_cursor: self.pred_cursor,
            prev_state,
            katakana_mode: self.is_katakana_mode(),
            prev_last_committed_surface: self.last_committed_surface.clone(),
            prev_last_committed_rid: self.last_committed_rid,
            prev_last_committed_entry_id: self.last_committed_entry_id,
            prev_last_committed_from_own_commit: self.last_committed_from_own_commit,
            learned_records: Vec::new(),
            transition_records: Vec::new(),
        }
    }

    pub(super) fn commit_plain(&mut self, text: &str, reading: &str) {
        let mut snap = self.make_undo_snapshot(text, self.state, 0);
        self.commit.push_str(text);
        if self.can_learn() && !reading.is_empty() && text != reading {
            let mut lr = LearnUndoRecord::default();
            self.store.learn(reading, text, true, Some(&mut lr));
            snap.learned_records.push(lr);
        }
        if self.can_learn()
            && !self.last_committed_surface.is_empty()
            && !Self::ends_with_sentence_punct(&self.last_committed_surface)
            && !Self::ends_with_sentence_punct(text)
        {
            let mut tr = TransitionUndoRecord::default();
            let prev_surf = self.last_committed_surface.clone();
            self.store
                .learn_transition(&prev_surf, text, true, Some(&mut tr));
            snap.transition_records.push(tr);
        }
        if !text.is_empty() {
            self.undo_snapshot = Some(snap);
        }
        if Self::ends_with_sentence_punct(text) {
            self.last_committed_surface.clear();
            self.last_committed_from_own_commit = false;
        } else {
            self.last_committed_surface = text.to_owned();
            self.last_committed_from_own_commit = !text.is_empty();
        }
        self.last_committed_rid = 0;
        self.last_committed_entry_id = u32::MAX;
        self.has_synced_before = false;
    }

    pub(super) fn commit_candidate(&mut self, cand: &JaCandidate) {
        let eff_off = if self.touch { cand.cursor_offset } else { 0 };
        let mut snap = self.make_undo_snapshot(&cand.text, self.state, eff_off);
        self.commit.push_str(&cand.text);
        if self.can_learn() {
            let r = if !cand.reading.is_empty() {
                cand.reading.clone()
            } else {
                self.romaji.reading(true)
            };
            if !r.is_empty() {
                let mut lr = LearnUndoRecord::default();
                self.store.learn(&r, &cand.text, true, Some(&mut lr));
                snap.learned_records.push(lr);
            }
            if !self.last_committed_surface.is_empty() {
                let mut tr = TransitionUndoRecord::default();
                let prev_surf = self.last_committed_surface.clone();
                self.store
                    .learn_transition(&prev_surf, &cand.text, true, Some(&mut tr));
                snap.transition_records.push(tr);
            }
        }
        if !cand.text.is_empty() {
            self.undo_snapshot = Some(snap);
        }
        self.last_committed_surface = cand.text.clone();
        self.last_committed_rid = cand.rid;
        self.last_committed_entry_id = cand.entry_id;
        self.last_committed_from_own_commit = !cand.text.is_empty();
        self.has_synced_before = false;
        self.reset_composition();
    }

    pub(super) fn commit_touch_candidate(&mut self, cand: &JaCandidate) {
        let had_composition = !self.romaji.empty();
        let mut snap = self.make_undo_snapshot(
            &cand.text,
            if had_composition {
                State::Composition
            } else {
                State::Precomposition
            },
            cand.cursor_offset,
        );
        self.commit.push_str(&cand.text);
        if cand.cursor_offset != 0 {
            self.edit.cursor = cand.cursor_offset as i32;
        }
        if self.can_learn() {
            let r = if !cand.reading.is_empty() {
                cand.reading.clone()
            } else {
                self.romaji.reading(true)
            };
            if !r.is_empty() {
                let mut lr = LearnUndoRecord::default();
                self.store.learn(&r, &cand.text, true, Some(&mut lr));
                snap.learned_records.push(lr);
            }
            if !self.last_committed_surface.is_empty() {
                let mut tr = TransitionUndoRecord::default();
                let prev_surf = self.last_committed_surface.clone();
                self.store
                    .learn_transition(&prev_surf, &cand.text, true, Some(&mut tr));
                snap.transition_records.push(tr);
            }
        }
        if !cand.text.is_empty() {
            self.undo_snapshot = Some(snap);
        }
        self.last_committed_surface = cand.text.clone();
        self.last_committed_rid = cand.rid;
        self.last_committed_entry_id = cand.entry_id;
        self.last_committed_from_own_commit = !cand.text.is_empty();
        self.has_synced_before = false;
        self.reset_composition();
        self.touch_list = self.lattice.next_words(
            &self.last_committed_surface,
            self.last_committed_rid,
            Some(&self.store),
            20,
            self.last_committed_entry_id,
        );
    }

    pub(super) fn commit_conversion(&mut self, cursor_offset: i8) {
        let eff_cursor_offset = if self.touch { cursor_offset } else { 0 };
        let mut full_text = String::new();
        let mut full_reading = String::new();
        for seg in &self.segments {
            full_text.push_str(&seg.surface);
            full_reading.push_str(&seg.reading);
        }
        let mut snap = self.make_undo_snapshot(&full_text, State::Conversion, eff_cursor_offset);
        self.commit.push_str(&full_text);
        if eff_cursor_offset != 0 {
            self.edit.cursor = eff_cursor_offset as i32;
        }
        if self.can_learn() {
            let mut prev_surf = self.last_committed_surface.clone();
            for seg in &self.segments {
                if !seg.reading.is_empty() && !seg.surface.is_empty() {
                    let mut lr = LearnUndoRecord::default();
                    self.store
                        .learn(&seg.reading, &seg.surface, true, Some(&mut lr));
                    snap.learned_records.push(lr);
                }
                if !prev_surf.is_empty() && !seg.surface.is_empty() {
                    let mut tr = TransitionUndoRecord::default();
                    self.store
                        .learn_transition(&prev_surf, &seg.surface, true, Some(&mut tr));
                    snap.transition_records.push(tr);
                }
                prev_surf = seg.surface.clone();
            }
            if self.segments.len() > 1 && !full_reading.is_empty() {
                let mut lr = LearnUndoRecord::default();
                self.store
                    .learn(&full_reading, &full_text, true, Some(&mut lr));
                snap.learned_records.push(lr);
            }
        }
        if !full_text.is_empty() {
            self.undo_snapshot = Some(snap);
        }
        if let Some(last) = self.segments.last() {
            self.last_committed_surface = last.surface.clone();
            self.last_committed_rid = last.rid;
            self.last_committed_entry_id = last.entry_id;
            self.last_committed_from_own_commit = !self.last_committed_surface.is_empty();
            self.has_synced_before = false;
        }
        self.reset_composition();
    }

    pub(super) fn commit_first_segment_only(&mut self) {
        if self.segments.is_empty() {
            return;
        }
        if self.segments.len() == 1 {
            self.commit_conversion(0);
            return;
        }
        let seg0 = self.segments[0].clone();
        let mut snap = self.make_undo_snapshot(&seg0.surface, State::Conversion, 0);
        self.commit.push_str(&seg0.surface);
        if self.can_learn() {
            if !seg0.reading.is_empty() {
                let mut lr = LearnUndoRecord::default();
                self.store
                    .learn(&seg0.reading, &seg0.surface, true, Some(&mut lr));
                snap.learned_records.push(lr);
            }
            if !self.last_committed_surface.is_empty() {
                let mut tr = TransitionUndoRecord::default();
                let prev_surf = self.last_committed_surface.clone();
                self.store
                    .learn_transition(&prev_surf, &seg0.surface, true, Some(&mut tr));
                snap.transition_records.push(tr);
            }
        }
        if !seg0.surface.is_empty() {
            self.undo_snapshot = Some(snap);
        }
        self.last_committed_surface = seg0.surface;
        self.last_committed_rid = seg0.rid;
        self.last_committed_entry_id = seg0.entry_id;
        self.last_committed_from_own_commit = !self.last_committed_surface.is_empty();
        self.has_synced_before = false;

        let drop_chars = seg0.end_char - seg0.start_char;
        self.romaji.drop_prefix_atoms(drop_chars);
        self.segments.remove(0);
        for s in &mut self.segments {
            s.start_char -= drop_chars;
            s.end_char -= drop_chars;
        }
        self.first_seg_boost.clear();
        if let Some(new_first) = self.segments.first_mut() {
            new_first.candidates_built = false;
        }
        self.focused_seg = self.focused_seg.saturating_sub(1);
        if self.focused_seg >= self.segments.len() {
            self.focused_seg = 0;
        }
        self.window_visible = !self.touch;
    }

    pub(super) fn ensure_segment_candidates(&mut self, seg_idx: usize) {
        if seg_idx >= self.segments.len() || self.segments[seg_idx].candidates_built {
            return;
        }
        let (prev_rid, prev_entry_id, prev_surface) = if seg_idx == 0 {
            let p = self.prev_ctx();
            (p.rid, p.entry_id, p.surface.to_owned())
        } else {
            (self.segments[seg_idx - 1].rid, u32::MAX, String::new())
        };
        let next_lid = if seg_idx + 1 < self.segments.len() {
            self.segments[seg_idx + 1].lid
        } else {
            0
        };
        let seg_start = self.segments[seg_idx].start_char;
        let seg_end = self.segments[seg_idx].end_char;
        let seg_raw = self.romaji.raw_slice(seg_start, seg_end);
        let seg_reading = self.segments[seg_idx].reading.clone();
        let kata = self.is_katakana_mode();

        let mut cands = self.lattice.segment_candidates(
            &seg_reading,
            &seg_raw,
            prev_rid,
            next_lid,
            Some(&self.store),
            !self.no_history,
            40,
            kata,
            prev_entry_id,
            &prev_surface,
            seg_idx == 0,
        );

        let seg = &mut self.segments[seg_idx];
        seg.raw = seg_raw;
        let found = cands.iter().position(|c| c.text == seg.surface);
        match found {
            None if !seg.surface.is_empty() => {
                cands.insert(
                    0,
                    JaCandidate {
                        text: seg.surface.clone(),
                        reading: seg.reading.clone(),
                        entry_id: seg.entry_id,
                        lid: seg.lid,
                        rid: seg.rid,
                        ..Default::default()
                    },
                );
                seg.selected_index = 0;
            }
            Some(pos) => {
                if pos > 0 {
                    let chosen = cands.remove(pos);
                    cands.insert(0, chosen);
                }
                seg.selected_index = 0;
            }
            _ => {}
        }

        if seg_idx == 0 && !self.first_seg_boost.is_empty() {
            let mut insert_pos = 1usize;
            for alt in &self.first_seg_boost {
                if alt.is_empty() || alt == &seg.surface {
                    continue;
                }
                let start_search = insert_pos.min(cands.len());
                if let Some(rel) = cands[start_search..].iter().position(|c| &c.text == alt) {
                    let moved = cands.remove(start_search + rel);
                    cands.insert(insert_pos, moved);
                    insert_pos += 1;
                } else if insert_pos < 16 {
                    cands.insert(
                        insert_pos,
                        JaCandidate {
                            text: alt.clone(),
                            reading: seg.reading.clone(),
                            lid: seg.lid,
                            rid: seg.rid,
                            ..Default::default()
                        },
                    );
                    insert_pos += 1;
                }
            }
        }
        seg.candidates = cands;
        seg.candidates_built = true;
    }

    pub(super) fn apply_selected_candidate_to_segment(&mut self, seg_idx: usize) {
        if seg_idx >= self.segments.len() {
            return;
        }
        let seg = &mut self.segments[seg_idx];
        if seg.selected_index >= 0 && (seg.selected_index as usize) < seg.candidates.len() {
            let c = &seg.candidates[seg.selected_index as usize];
            seg.surface = c.text.clone();
            seg.entry_id = c.entry_id;
            seg.lid = c.lid;
            seg.rid = c.rid;
        }
    }

    pub(super) fn enter_conversion(&mut self, without_history: bool) {
        self.romaji.finalize_pending();
        let read = self.romaji.reading(true);
        if read.is_empty() {
            return;
        }
        self.no_history = without_history;
        let kata = self.is_katakana_mode();
        let prev = self.prev_ctx();
        let prev_rid = prev.rid;
        let prev_entry_id = prev.entry_id;
        let prev_surface = prev.surface.to_owned();
        const CACHED_N_BEST: i32 = 6;
        let nbest = self.lattice.convert_n_best(
            &read,
            Some(&self.store),
            !without_history,
            CACHED_N_BEST,
            kata,
            prev,
        );
        if nbest.is_empty() || nbest[0].segments.is_empty() {
            return;
        }
        self.last_n_best_reading = read;
        self.last_n_best_no_history = without_history;
        self.last_n_best_katakana = kata;
        self.last_n_best_prev_rid = prev_rid;
        self.last_n_best_prev_entry_id = prev_entry_id;
        self.last_n_best_prev_surface = prev_surface;
        self.last_n_best_k = CACHED_N_BEST;
        self.segments = nbest[0].segments.clone();
        self.last_n_best = nbest;
        for seg in &mut self.segments {
            seg.raw = self.romaji.raw_slice(seg.start_char, seg.end_char);
        }
        self.focused_seg = 0;
        self.window_visible = !self.touch;
        self.forced_mode_transform = false;
        self.first_seg_boost.clear();
        self.f9_cycle = 0;
        self.f10_cycle = 0;
        self.state = State::Conversion;
    }

    pub(super) fn refresh_suggestions(&mut self) {
        self.suggestions.clear();
        self.pred_cursor = -1;
        let read = self.romaji.reading(true);
        if read.is_empty() {
            return;
        }
        let raw = self.romaji.raw_ascii();
        let kata = self.is_katakana_mode();
        self.suggestions = self.lattice.predict(
            &read,
            &raw,
            Some(&self.store),
            true,
            18,
            kata,
            self.prev_ctx(),
        );
        if !self.suggestions.is_empty() {
            self.pred_cursor = 0;
        }
    }

    pub(super) fn refresh_touch_list(&mut self) {
        let read = self.romaji.reading(true);
        if read.is_empty() {
            self.touch_list = if !self.last_committed_surface.is_empty() {
                self.lattice.next_words(
                    &self.last_committed_surface,
                    self.last_committed_rid,
                    Some(&self.store),
                    20,
                    self.last_committed_entry_id,
                )
            } else {
                Vec::new()
            };
            return;
        }
        let raw = self.romaji.raw_ascii();
        let kata = self.is_katakana_mode();
        self.touch_list = self.lattice.predict(
            &read,
            &raw,
            Some(&self.store),
            true,
            30,
            kata,
            self.prev_ctx(),
        );
    }

    pub(super) fn refresh_after_mode_change(&mut self) {
        if self.state == State::Precomposition {
            return;
        }
        if self.state == State::Conversion {
            let was_window_visible = self.window_visible;
            self.last_n_best_reading.clear();
            self.last_n_best.clear();
            self.last_n_best_k = 0;
            self.enter_conversion(self.no_history);
            self.window_visible = was_window_visible;
            if self.window_visible && !self.segments.is_empty() {
                self.ensure_segment_candidates(self.focused_seg);
            }
            if self.touch {
                self.refresh_touch_conversion_list();
            }
            return;
        }
        if self.touch {
            self.refresh_touch_list();
            return;
        }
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

    pub(super) fn refresh_touch_conversion_list(&mut self) {
        if self.state != State::Conversion || self.focused_seg >= self.segments.len() {
            self.refresh_touch_list();
            return;
        }
        self.ensure_segment_candidates(self.focused_seg);
        self.touch_list = self.segments[self.focused_seg].candidates.clone();
    }

    pub(super) fn step_conversion_candidate(&mut self, delta: i32) {
        if self.focused_seg >= self.segments.len() {
            return;
        }
        self.ensure_segment_candidates(self.focused_seg);
        let n = self.segments[self.focused_seg].candidates.len() as i32;
        if n == 0 {
            return;
        }
        self.window_visible = true;
        let cur = self.segments[self.focused_seg].selected_index;
        self.segments[self.focused_seg].selected_index = (cur + delta % n + n) % n;
        self.apply_selected_candidate_to_segment(self.focused_seg);
        self.f9_cycle = 0;
        self.f10_cycle = 0;
    }

    pub(super) fn resize_focused_segment(&mut self, delta: i32) {
        if self.state != State::Conversion || self.focused_seg >= self.segments.len() {
            return;
        }
        let full_read = self.romaji.reading(true);
        let kata = self.is_katakana_mode();
        if self.lattice.resize_segment(
            &mut self.segments,
            self.focused_seg,
            delta,
            &full_read,
            Some(&self.store),
            !self.no_history,
            kata,
        ) {
            for seg in &mut self.segments {
                seg.raw = self.romaji.raw_slice(seg.start_char, seg.end_char);
            }
            self.window_visible = !self.touch;
            self.forced_mode_transform = true;
            self.first_seg_boost.clear();
            self.f9_cycle = 0;
            self.f10_cycle = 0;
        }
    }

    pub(super) fn delete_selected_learned_candidate(&mut self) -> bool {
        if self.state == State::Conversion && self.focused_seg < self.segments.len() {
            self.ensure_segment_candidates(self.focused_seg);
            let seg = &self.segments[self.focused_seg];
            if seg.selected_index >= 0 && (seg.selected_index as usize) < seg.candidates.len() {
                let text = seg.candidates[seg.selected_index as usize].text.clone();
                let reading = seg.reading.clone();
                if self.store.remove_learned(&reading, &text) {
                    self.segments[self.focused_seg].surface.clear();
                    self.segments[self.focused_seg].candidates_built = false;
                    self.ensure_segment_candidates(self.focused_seg);
                    self.segments[self.focused_seg].selected_index = 0;
                    self.apply_selected_candidate_to_segment(self.focused_seg);
                    return true;
                }
            }
        } else if self.state == State::Prediction
            && self.pred_cursor >= 0
            && (self.pred_cursor as usize) < self.suggestions.len()
        {
            let c = &self.suggestions[self.pred_cursor as usize];
            let r = if !c.reading.is_empty() {
                c.reading.clone()
            } else {
                self.romaji.reading(true)
            };
            let text = c.text.clone();
            if self.store.remove_learned(&r, &text) {
                self.refresh_suggestions();
                if self.suggestions.is_empty() {
                    self.state = State::Composition;
                } else {
                    self.pred_cursor = self.pred_cursor.min(self.suggestions.len() as i32 - 1);
                }
                return true;
            }
        }
        false
    }
}
