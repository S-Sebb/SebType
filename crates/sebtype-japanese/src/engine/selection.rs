//! [`sebtype_core::Engine`] trait implementation for [`JapaneseEngine`]: preedit/aux formatting,
//! candidate paging, selection, mode toggles, settings, and store persistence hooks.
//! Apache-2.0, SebType.

use std::mem;

use sebtype_core::{
    is_modifier, modifier, Candidate, Edit, Engine, Field, Key, Keys, Page, Preedit, Segment,
    Settings,
};

use crate::lattice::JaCandidate;
use crate::romaji::InputMode;

use super::{JapaneseEngine, State};

impl Engine for JapaneseEngine {
    fn available(&mut self) -> bool {
        self.dict.valid()
    }

    fn warm(&mut self) {
        self.dict.warm();
    }

    fn trim(&mut self) {
        if self.state == State::Precomposition {
            self.last_n_best.shrink_to_fit();
            self.segments.shrink_to_fit();
            self.suggestions.shrink_to_fit();
            self.first_seg_boost.shrink_to_fit();
        }
        if self.commit.is_empty() {
            self.commit.shrink_to_fit();
        }
    }

    fn key(&mut self, k: &Key) -> bool {
        if k.release || !self.dict.valid() {
            return false;
        }
        if (k.mods & modifier::SUPER) != 0 {
            return false;
        }
        if !self.touch && is_modifier(k.sym) {
            return false;
        }
        let before = mem::take(&mut self.before);
        let had_selection = mem::take(&mut self.selection);

        if self.touch {
            self.handle_touch_key(k)
        } else {
            self.handle_pc_key(k, if had_selection { "" } else { &before })
        }
    }

    fn take_commit(&mut self) -> String {
        mem::take(&mut self.commit)
    }

    fn take_edit(&mut self) -> Edit {
        mem::take(&mut self.edit)
    }

    fn preedit(&mut self) -> Preedit {
        let mut p = Preedit::default();
        if self.state == State::Precomposition {
            return p;
        }
        if matches!(self.state, State::Composition | State::Prediction) {
            let (mut text, mut cur_byte) = self.romaji.display_text();
            if self.state == State::Prediction
                && self.pred_cursor >= 0
                && (self.pred_cursor as usize) < self.suggestions.len()
            {
                text = self.suggestions[self.pred_cursor as usize].text.clone();
                cur_byte = text.len() as i32;
            }
            if !text.is_empty() {
                p.segments.push(Segment::new(text, true, false));
                p.cursor = cur_byte;
            }
            return p;
        }
        let mut cur_byte = 0i32;
        for (i, seg) in self.segments.iter().enumerate() {
            let hi = i == self.focused_seg;
            if hi {
                cur_byte = p.text().len() as i32;
            }
            p.segments.push(Segment::new(seg.surface.clone(), !hi, hi));
        }
        p.cursor = cur_byte;
        p
    }

    fn aux(&mut self) -> String {
        if self.touch {
            return String::new();
        }
        if self.state == State::Conversion
            && self.window_visible
            && self.focused_seg < self.segments.len()
        {
            self.ensure_segment_candidates(self.focused_seg);
            let seg = &self.segments[self.focused_seg];
            if !seg.candidates.is_empty() {
                let idx = seg.selected_index.clamp(0, seg.candidates.len() as i32 - 1);
                let count = format!("{}/{}", idx + 1, seg.candidates.len());
                return if seg.raw.is_empty() {
                    count
                } else {
                    format!("{}  {}", seg.raw, count)
                };
            }
        }
        if self.state == State::Prediction && !self.suggestions.is_empty() {
            let idx = self.pred_cursor.clamp(0, self.suggestions.len() as i32 - 1);
            let count = format!("{}/{}", idx + 1, self.suggestions.len());
            let raw = self.romaji.raw_ascii();
            return if raw.is_empty() {
                count
            } else {
                format!("{raw}  {count}")
            };
        }
        if self.state == State::Composition && !self.suggestions.is_empty() {
            return self.romaji.raw_ascii();
        }
        String::new()
    }

    fn composing(&mut self) -> bool {
        self.state != State::Precomposition
    }

    fn input(&mut self) -> String {
        self.romaji.reading(true)
    }

    fn flush(&mut self) {
        if self.state == State::Conversion {
            self.commit_conversion(0);
        } else if self.state == State::Prediction
            && self.pred_cursor >= 0
            && (self.pred_cursor as usize) < self.suggestions.len()
        {
            let cand = self.suggestions[self.pred_cursor as usize].clone();
            self.commit_candidate(&cand);
        } else if self.state == State::Composition {
            self.romaji.finalize_pending();
            let (text, _) = self.romaji.display_text();
            if !text.is_empty() {
                let read = self.romaji.reading(true);
                self.commit_plain(&text, &read);
            }
            self.reset_composition();
        }
    }

    fn flush_input(&mut self) {
        if self.state == State::Precomposition {
            return;
        }
        let raw = self.romaji.raw_ascii();
        if !raw.is_empty() {
            self.commit.push_str(&raw);
        }
        self.reset_composition();
        self.undo_snapshot = None;
    }

    fn clear(&mut self) {
        self.reset_composition();
        self.undo_snapshot = None;
        self.last_committed_surface.clear();
        self.last_committed_rid = 0;
        self.last_committed_entry_id = u32::MAX;
        self.last_committed_from_own_commit = false;
        self.last_synced_before.clear();
        self.has_synced_before = false;
        if self.touch {
            self.touch_list.clear();
        }
    }

    fn page_size(&mut self) -> i32 {
        self.page_size
    }

    fn label(&mut self, index_on_page: i32) -> String {
        format!("{}. ", (index_on_page + 1) % 10)
    }

    fn page(&mut self) -> Page {
        let mut p = Page::default();
        if self.touch {
            return p;
        }
        let (list_is_conv, selected, show_numbers) = if self.state == State::Conversion
            && self.window_visible
            && self.focused_seg < self.segments.len()
        {
            self.ensure_segment_candidates(self.focused_seg);
            (true, self.segments[self.focused_seg].selected_index, true)
        } else if matches!(self.state, State::Prediction | State::Composition)
            && !self.suggestions.is_empty()
        {
            let sel = self.pred_cursor.clamp(0, self.suggestions.len() as i32 - 1);
            let show = self.state == State::Prediction;
            (false, sel, show)
        } else {
            return p;
        };

        let list = if list_is_conv {
            &self.segments[self.focused_seg].candidates
        } else {
            &self.suggestions
        };
        if list.is_empty() {
            return p;
        }
        let ps = self.page_size.max(1);
        let cur = if selected >= 0 {
            selected.min(list.len() as i32 - 1)
        } else {
            0
        };
        let page_start = (cur / ps) * ps;
        let page_end = (page_start + ps).min(list.len() as i32);
        p.has_prev = page_start > 0;
        p.has_next = page_end < list.len() as i32;
        p.cursor = if selected >= 0 { cur - page_start } else { -1 };

        for i in page_start..page_end {
            let c = &list[i as usize];
            p.items.push(Candidate {
                text: c.text.clone(),
                comment: if c.description.is_empty() {
                    String::new()
                } else {
                    format!("[{}]", c.description)
                },
                learned: c.learned || c.my_word,
                sentence: false,
                partial: false,
            });
            if show_numbers {
                p.labels.push(format!("{}. ", (i - page_start + 1) % 10));
            }
        }
        p
    }

    fn select(&mut self, index_on_page: i32) {
        if self.touch || index_on_page < 0 {
            return;
        }
        let ps = self.page_size.max(1);
        if self.state == State::Conversion && self.focused_seg < self.segments.len() {
            self.ensure_segment_candidates(self.focused_seg);
            let seg = &mut self.segments[self.focused_seg];
            let page_start = (seg.selected_index / ps) * ps;
            let idx = page_start + index_on_page;
            if idx >= 0 && (idx as usize) < seg.candidates.len() {
                seg.selected_index = idx;
                let coff = if self.touch {
                    seg.candidates[idx as usize].cursor_offset
                } else {
                    0
                };
                self.apply_selected_candidate_to_segment(self.focused_seg);
                if self.segments.len() == 1 {
                    self.commit_conversion(coff);
                }
            }
            return;
        }
        if matches!(self.state, State::Prediction | State::Composition)
            && !self.suggestions.is_empty()
        {
            let cur = self.pred_cursor.max(0);
            let page_start = (cur / ps) * ps;
            let idx = page_start + index_on_page;
            if idx >= 0 && (idx as usize) < self.suggestions.len() {
                let cand = self.suggestions[idx as usize].clone();
                self.commit_candidate(&cand);
            }
        }
    }

    fn change_page(&mut self, next: bool) {
        if self.touch {
            return;
        }
        let ps = self.page_size.max(1);
        if self.state == State::Conversion && self.focused_seg < self.segments.len() {
            self.ensure_segment_candidates(self.focused_seg);
            let n = self.segments[self.focused_seg].candidates.len() as i32;
            if n == 0 {
                return;
            }
            self.window_visible = true;
            let cur_page = self.segments[self.focused_seg].selected_index / ps;
            let max_page = (n - 1) / ps;
            let next_page = if next {
                if cur_page < max_page {
                    cur_page + 1
                } else {
                    0
                }
            } else if cur_page > 0 {
                cur_page - 1
            } else {
                max_page
            };
            self.segments[self.focused_seg].selected_index = (next_page * ps).min(n - 1);
            self.apply_selected_candidate_to_segment(self.focused_seg);
        } else if matches!(self.state, State::Prediction | State::Composition)
            && !self.suggestions.is_empty()
        {
            let n = self.suggestions.len() as i32;
            let cur = self.pred_cursor.max(0);
            let cur_page = cur / ps;
            let max_page = (n - 1) / ps;
            let next_page = if next {
                if cur_page < max_page {
                    cur_page + 1
                } else {
                    0
                }
            } else if cur_page > 0 {
                cur_page - 1
            } else {
                max_page
            };
            self.pred_cursor = (next_page * ps).min(n - 1);
            self.state = State::Prediction;
        }
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        let mut out = Vec::new();
        if max <= 0 {
            return out;
        }
        if !self.touch && self.state == State::Conversion && self.focused_seg < self.segments.len()
        {
            self.ensure_segment_candidates(self.focused_seg);
        }
        let src: &[JaCandidate] = if self.touch {
            &self.touch_list
        } else if self.state == State::Conversion && self.focused_seg < self.segments.len() {
            &self.segments[self.focused_seg].candidates
        } else {
            &self.suggestions
        };
        let n = src.len().min(max as usize);
        out.reserve(n);
        for c in &src[..n] {
            out.push(Candidate {
                text: c.text.clone(),
                comment: c.description.clone(),
                learned: c.learned || c.my_word,
                sentence: false,
                partial: false,
            });
        }
        out
    }

    fn highlighted(&mut self) -> i32 {
        if self.touch {
            if self.state == State::Conversion && self.focused_seg < self.segments.len() {
                return self.segments[self.focused_seg].selected_index;
            }
            return -1;
        }
        if self.state == State::Conversion
            && self.window_visible
            && self.focused_seg < self.segments.len()
        {
            return self.segments[self.focused_seg].selected_index;
        }
        if self.state == State::Prediction {
            return self.pred_cursor;
        }
        if self.state == State::Composition && !self.suggestions.is_empty() {
            return self.pred_cursor.clamp(0, self.suggestions.len() as i32 - 1);
        }
        -1
    }

    fn select_at(&mut self, index: i32) {
        if index < 0 {
            return;
        }
        if self.touch {
            if self.state == State::Conversion && self.focused_seg < self.segments.len() {
                self.ensure_segment_candidates(self.focused_seg);
                let idx = index as usize;
                if idx >= self.segments[self.focused_seg].candidates.len() {
                    return;
                }
                self.segments[self.focused_seg].selected_index = index;
                let coff = self.segments[self.focused_seg].candidates[idx].cursor_offset;
                self.apply_selected_candidate_to_segment(self.focused_seg);
                if self.segments.len() == 1 {
                    self.commit_conversion(coff);
                    self.touch_list = self.lattice.next_words(
                        &self.last_committed_surface,
                        self.last_committed_rid,
                        Some(&self.store),
                        20,
                        self.last_committed_entry_id,
                    );
                } else if self.focused_seg == 0 {
                    self.commit_first_segment_only();
                    self.refresh_touch_conversion_list();
                } else {
                    self.commit_conversion(0);
                    self.touch_list = self.lattice.next_words(
                        &self.last_committed_surface,
                        self.last_committed_rid,
                        Some(&self.store),
                        20,
                        self.last_committed_entry_id,
                    );
                }
                return;
            }
            if (index as usize) >= self.touch_list.len() {
                return;
            }
            let chosen = self.touch_list[index as usize].clone();
            self.commit_touch_candidate(&chosen);
            return;
        }
        if self.state == State::Conversion && self.focused_seg < self.segments.len() {
            self.ensure_segment_candidates(self.focused_seg);
            if (index as usize) < self.segments[self.focused_seg].candidates.len() {
                self.segments[self.focused_seg].selected_index = index;
                self.apply_selected_candidate_to_segment(self.focused_seg);
            }
        } else if (index as usize) < self.suggestions.len() {
            let cand = self.suggestions[index as usize].clone();
            self.commit_candidate(&cand);
        }
    }

    fn select_expanded(&mut self, index: i32) {
        if self.touch || index < 0 {
            return;
        }
        if self.state == State::Conversion && self.focused_seg < self.segments.len() {
            self.ensure_segment_candidates(self.focused_seg);
            if (index as usize) >= self.segments[self.focused_seg].candidates.len() {
                return;
            }
            self.segments[self.focused_seg].selected_index = index;
            self.apply_selected_candidate_to_segment(self.focused_seg);
            if self.segments.len() == 1 {
                self.commit_conversion(0);
            }
            return;
        }
        if matches!(self.state, State::Prediction | State::Composition)
            && (index as usize) < self.suggestions.len()
        {
            let cand = self.suggestions[index as usize].clone();
            self.commit_candidate(&cand);
        }
    }

    fn highlight_at(&mut self, index: i32) {
        if self.touch || index < 0 {
            return;
        }
        if self.state == State::Conversion && self.focused_seg < self.segments.len() {
            self.ensure_segment_candidates(self.focused_seg);
            if (index as usize) < self.segments[self.focused_seg].candidates.len() {
                self.window_visible = true;
                self.segments[self.focused_seg].selected_index = index;
                self.apply_selected_candidate_to_segment(self.focused_seg);
            }
        } else if matches!(self.state, State::Prediction | State::Composition)
            && (index as usize) < self.suggestions.len()
        {
            self.pred_cursor = index;
        }
    }

    fn latin(&mut self) -> bool {
        self.direct
    }

    fn set_latin(&mut self, on: bool) {
        if self.direct == on {
            return;
        }
        if on && self.state != State::Precomposition {
            self.flush();
        }
        self.direct = on;
    }

    fn alternate(&mut self) -> bool {
        self.is_katakana_mode()
    }

    fn set_alternate(&mut self, on: bool) {
        let prev_alt = self.is_katakana_mode();
        if self.touch {
            self.katakana_mode = on;
            if self.keys == Keys::Kana {
                self.romaji.set_mode(if on {
                    InputMode::FullKatakana
                } else {
                    InputMode::Hiragana
                });
            }
        } else {
            self.direct = false;
            self.romaji.set_mode(if on {
                InputMode::FullKatakana
            } else {
                InputMode::Hiragana
            });
        }
        if prev_alt != self.is_katakana_mode() {
            self.refresh_after_mode_change();
        }
    }

    fn set_field(&mut self, field: Field) {
        self.field = field;
        if Self::is_non_text_field(field) {
            self.before.clear();
            self.selection = false;
            self.clear();
        }
    }

    fn set_keys(&mut self, keys: Keys, _landscape: bool) {
        self.keys = keys;
        if self.touch {
            if self.keys == Keys::Kana {
                self.romaji.set_mode(if self.katakana_mode {
                    InputMode::FullKatakana
                } else {
                    InputMode::Hiragana
                });
            } else {
                self.romaji.set_mode(InputMode::HalfAlnum);
            }
        }
    }

    fn set_context(&mut self, before: &str, _after: &str, selection: bool) {
        if Self::is_non_text_field(self.field) {
            self.before.clear();
            self.selection = false;
            self.last_committed_surface.clear();
            self.last_committed_rid = 0;
            self.last_committed_entry_id = u32::MAX;
            self.last_committed_from_own_commit = false;
            self.last_synced_before.clear();
            self.has_synced_before = false;
            if self.touch {
                self.touch_list.clear();
            }
            return;
        }
        self.before = before.to_owned();
        self.selection = selection;
        self.sync_prev_context_from_before();
    }

    fn move_cursor(&mut self, chars: i32) {
        if self.state == State::Composition {
            self.romaji
                .move_cursor_to(if chars > 0 { chars as usize } else { 0 });
            self.refresh_suggestions();
        }
    }

    fn undo(&mut self) -> bool {
        self.perform_undo(false, "")
    }

    fn apply_settings(&mut self, settings: &Settings, learning: bool) {
        self.learning = learning;
        self.page_size = settings.page_size.clamp(1, 10);
        if let Some(hw) = settings.half_width_space {
            self.half_width_space = hw;
        }
    }

    fn forget(&mut self) {
        self.clear();
        self.before.clear();
        self.store.forget();
    }

    fn forget_error(&self) -> String {
        self.store.forget_error().to_owned()
    }

    fn reload(&mut self) {
        self.clear();
        self.store.reload();
    }

    fn deploy(&mut self) {
        self.store.reload();
    }

    fn save(&mut self) {
        self.store.save();
    }

    fn learn(&mut self, code: &str, text: &str) {
        if !self.can_learn() || code.is_empty() || text.is_empty() {
            return;
        }
        self.store.learn(code, text, true, None);
    }
}
