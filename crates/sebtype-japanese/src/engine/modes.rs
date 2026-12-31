//! Mode transforms (F6–F10 / Muhenkan), mode keys, and PC/touch keystroke handling for
//! [`JapaneseEngine`]. Apache-2.0, SebType.

use sebtype_core::{is_modifier, modifier, Engine, Key, Keys};

use crate::dict::append_utf8;
use crate::lattice::{BunsetsuSegment, JaCandidate};
use crate::romaji::{InputMode, RomajiBuffer};

use super::{JapaneseEngine, State};

mod ks {
    pub const SPACE: u32 = 0x0020;
    pub const BACK_SPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const ESCAPE: u32 = 0xff1b;
    pub const MUHENKAN: u32 = 0xff22;
    pub const HENKAN: u32 = 0xff23;
    pub const HIRAGANA: u32 = 0xff25;
    pub const KATAKANA: u32 = 0xff26;
    pub const HIRAGANA_KATAKANA: u32 = 0xff27;
    pub const ZENKAKU: u32 = 0xff28;
    pub const HANKAKU: u32 = 0xff29;
    pub const ZENKAKU_HANKAKU: u32 = 0xff2a;
    pub const EISU_TOGGLE: u32 = 0xff30;
    pub const KANJI_ON: u32 = 0xff31;
    pub const KANJI_OFF: u32 = 0xff34;
    pub const HOME: u32 = 0xff50;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const END: u32 = 0xff57;
    pub const ISO_LEFT_TAB: u32 = 0xfe20;
    pub const KP_SPACE: u32 = 0xff80;
    pub const KP_TAB: u32 = 0xff89;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const KP_HOME: u32 = 0xff95;
    pub const KP_LEFT: u32 = 0xff96;
    pub const KP_UP: u32 = 0xff97;
    pub const KP_RIGHT: u32 = 0xff98;
    pub const KP_DOWN: u32 = 0xff99;
    pub const KP_PAGE_UP: u32 = 0xff9a;
    pub const KP_PAGE_DOWN: u32 = 0xff9b;
    pub const KP_END: u32 = 0xff9c;
    pub const KP_DELETE: u32 = 0xff9f;
    pub const KP_0: u32 = 0xffb0;
    pub const KP_9: u32 = 0xffb9;
    pub const F2: u32 = 0xffbf;
    pub const F6: u32 = 0xffc3;
    pub const F7: u32 = 0xffc4;
    pub const F8: u32 = 0xffc5;
    pub const F9: u32 = 0xffc6;
    pub const F10: u32 = 0xffc7;
    pub const DELETE: u32 = 0xffff;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransformKind {
    Hiragana,
    FullKatakana,
    HalfWidth,
    FullAlnum,
    HalfAlnum,
}

fn is_ctrl_char(k: &Key, lower: u8) -> bool {
    if (k.mods & modifier::CTRL) == 0 || (k.mods & (modifier::ALT | modifier::SUPER)) != 0 {
        return false;
    }
    k.sym == lower as u32 || k.sym == (lower - b'a' + b'A') as u32
}

fn is_printable_ascii(sym: u32) -> bool {
    sym > 0x20 && sym <= 0x7E
}

fn digit_of(sym: u32) -> Option<u8> {
    if (b'0' as u32..=b'9' as u32).contains(&sym) {
        Some((sym - b'0' as u32) as u8)
    } else if (ks::KP_0..=ks::KP_9).contains(&sym) {
        Some((sym - ks::KP_0) as u8)
    } else {
        None
    }
}

fn next_alnum_cycle_form(raw: &str, cycle: &mut i32, current_surface: &str, full: bool) -> String {
    let to_form = |c: i32| {
        if full {
            RomajiBuffer::to_full_alnum(raw, c)
        } else {
            RomajiBuffer::to_half_alnum(raw, c)
        }
    };
    let mut unique: Vec<String> = Vec::with_capacity(3);
    for step in 0..3 {
        let f = to_form(step);
        if !unique.iter().any(|existing| existing == &f) {
            unique.push(f);
        }
    }
    if unique.len() <= 1 {
        *cycle = 0;
        return unique.into_iter().next().unwrap_or_default();
    }
    let idx = (*cycle).rem_euclid(unique.len() as i32) as usize;
    let chosen_idx = if *cycle > 0 && unique[idx] == current_surface {
        (idx + 1) % unique.len()
    } else {
        idx
    };
    *cycle = ((chosen_idx + 1) % unique.len()) as i32;
    unique.swap_remove(chosen_idx)
}

impl JapaneseEngine {
    pub(super) fn is_katakana_mode(&self) -> bool {
        if self.touch {
            self.katakana_mode
        } else {
            matches!(
                self.romaji.mode(),
                InputMode::FullKatakana | InputMode::HalfKatakana
            )
        }
    }

    fn apply_mode_transform(&mut self, kind: TransformKind) {
        let transform = |this: &mut Self, read: &str, raw: &str, cur_surface: &str| -> String {
            match kind {
                TransformKind::Hiragana => {
                    this.f9_cycle = 0;
                    this.f10_cycle = 0;
                    RomajiBuffer::to_hiragana(read)
                }
                TransformKind::FullKatakana => {
                    this.f9_cycle = 0;
                    this.f10_cycle = 0;
                    RomajiBuffer::to_full_katakana(read)
                }
                TransformKind::HalfWidth => {
                    this.f9_cycle = 0;
                    this.f10_cycle = 0;
                    RomajiBuffer::to_half_width(read, raw)
                }
                TransformKind::FullAlnum => {
                    this.f10_cycle = 0;
                    next_alnum_cycle_form(raw, &mut this.f9_cycle, cur_surface, true)
                }
                TransformKind::HalfAlnum => {
                    this.f9_cycle = 0;
                    next_alnum_cycle_form(raw, &mut this.f10_cycle, cur_surface, false)
                }
            }
        };

        if matches!(self.state, State::Composition | State::Prediction) {
            self.romaji.finalize_pending();
            let read = self.romaji.reading(true);
            let raw = self.romaji.raw_ascii();
            if read.is_empty() {
                return;
            }
            let surface = transform(self, &read, &raw, "");
            let seg = BunsetsuSegment {
                start_char: 0,
                end_char: self.romaji.atom_count(),
                reading: read,
                raw,
                surface,
                entry_id: u32::MAX,
                ..Default::default()
            };
            self.segments.clear();
            self.segments.push(seg);
            self.focused_seg = 0;
            self.pred_cursor = -1;
            self.window_visible = false;
            self.forced_mode_transform = true;
            self.first_seg_boost.clear();
            self.state = State::Conversion;
        } else if self.state == State::Conversion && self.focused_seg < self.segments.len() {
            let start = self.segments[self.focused_seg].start_char;
            let end = self.segments[self.focused_seg].end_char;
            let raw = self.romaji.raw_slice(start, end);
            let reading = self.segments[self.focused_seg].reading.clone();
            let cur_surface = self.segments[self.focused_seg].surface.clone();
            let surface = transform(self, &reading, &raw, &cur_surface);
            let seg = &mut self.segments[self.focused_seg];
            seg.raw = raw;
            seg.surface = surface;
            seg.entry_id = u32::MAX;
            seg.candidates_built = false;
            self.window_visible = false;
            self.forced_mode_transform = true;
            self.first_seg_boost.clear();
        }
    }

    fn handle_mode_key(&mut self, k: &Key) -> bool {
        match k.sym {
            ks::HANKAKU | ks::ZENKAKU | ks::ZENKAKU_HANKAKU => {
                if (k.mods & modifier::ALT) != 0 {
                    let alt = self.is_katakana_mode();
                    self.set_alternate(!alt);
                } else {
                    let d = self.direct;
                    self.set_latin(!d);
                }
                true
            }
            ks::KANJI_ON => {
                self.set_latin(false);
                true
            }
            ks::KANJI_OFF => {
                self.set_latin(true);
                true
            }
            ks::HIRAGANA => {
                self.set_alternate(false);
                true
            }
            ks::KATAKANA => {
                self.set_alternate(true);
                true
            }
            ks::HIRAGANA_KATAKANA => {
                let to_kata = self.romaji.mode() == InputMode::Hiragana;
                self.set_alternate(to_kata);
                true
            }
            ks::EISU_TOGGLE => {
                if self.direct {
                    self.set_latin(false);
                } else if self.romaji.mode() == InputMode::HalfAlnum {
                    self.romaji.set_mode(InputMode::Hiragana);
                } else {
                    let was_alt = self.is_katakana_mode();
                    self.romaji.set_mode(InputMode::HalfAlnum);
                    if was_alt != self.is_katakana_mode() {
                        self.refresh_after_mode_change();
                    }
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn handle_pc_key(&mut self, k: &Key, before: &str) -> bool {
        if Self::is_non_text_field(self.field) {
            return false;
        }
        if self.handle_mode_key(k) {
            return true;
        }
        if is_modifier(k.sym) {
            return false;
        }
        if self.direct {
            return false;
        }

        let ctrl = (k.mods & modifier::CTRL) != 0;
        let shift = (k.mods & modifier::SHIFT) != 0;
        let alt = (k.mods & modifier::ALT) != 0;
        let caps_lock = (k.mods & modifier::LOCK) != 0;

        if alt && k.sym == b'`' as u32 && self.state == State::Precomposition {
            let alt_on = self.is_katakana_mode();
            self.set_alternate(!alt_on);
            return true;
        }
        if alt {
            return false;
        }
        if caps_lock && !ctrl && is_printable_ascii(k.sym) {
            if self.state != State::Precomposition {
                self.flush();
            }
            return false;
        }

        match self.state {
            State::Precomposition => {
                if ctrl && k.sym == ks::BACK_SPACE {
                    return self.perform_undo(true, before);
                }
                if k.sym == ks::SPACE || k.sym == ks::KP_SPACE {
                    if ctrl && shift {
                        self.commit.push('　');
                        return true;
                    }
                    if ctrl {
                        self.commit.push(' ');
                        return true;
                    }
                    let use_half = self.half_width_space
                        || matches!(
                            self.romaji.mode(),
                            InputMode::HalfAlnum | InputMode::HalfKatakana
                        );
                    if shift {
                        self.commit.push(if use_half { '　' } else { ' ' });
                    } else {
                        self.commit.push(if use_half { ' ' } else { '　' });
                    }
                    return true;
                }
                if k.sym == ks::MUHENKAN {
                    if shift {
                        let next = if self.romaji.mode() == InputMode::HalfAlnum {
                            InputMode::Hiragana
                        } else {
                            InputMode::HalfAlnum
                        };
                        self.romaji.set_mode(next);
                    } else {
                        let alt_on = self.is_katakana_mode();
                        self.set_alternate(!alt_on);
                    }
                    return true;
                }
                if !ctrl && !shift {
                    if let Some(d) = digit_of(k.sym) {
                        self.undo_snapshot = None;
                        if self.romaji.mode() == InputMode::FullAlnum {
                            append_utf8(0xFF10 + d as u32, &mut self.commit);
                        } else {
                            self.commit.push((b'0' + d) as char);
                        }
                        self.last_committed_surface.clear();
                        self.last_committed_rid = 0;
                        self.last_committed_entry_id = u32::MAX;
                        self.last_committed_from_own_commit = false;
                        self.has_synced_before = false;
                        return true;
                    }
                }
                if !ctrl && is_printable_ascii(k.sym) {
                    self.undo_snapshot = None;
                    self.romaji.insert_char(k.sym, shift);
                    self.state = State::Composition;
                    self.refresh_suggestions();
                    return true;
                }
                false
            }

            State::Composition => {
                if k.sym == ks::F6 || is_ctrl_char(k, b'u') {
                    self.apply_mode_transform(TransformKind::Hiragana);
                    return true;
                }
                if k.sym == ks::F7 || is_ctrl_char(k, b'i') {
                    self.apply_mode_transform(TransformKind::FullKatakana);
                    return true;
                }
                if k.sym == ks::F8 || is_ctrl_char(k, b'o') {
                    self.apply_mode_transform(TransformKind::HalfWidth);
                    return true;
                }
                if k.sym == ks::F9 || is_ctrl_char(k, b'p') || (shift && k.sym == ks::MUHENKAN) {
                    self.apply_mode_transform(TransformKind::FullAlnum);
                    return true;
                }
                if k.sym == ks::F10 || is_ctrl_char(k, b't') {
                    self.apply_mode_transform(TransformKind::HalfAlnum);
                    return true;
                }
                if k.sym == ks::MUHENKAN {
                    self.apply_mode_transform(if self.romaji.mode() == InputMode::Hiragana {
                        TransformKind::FullKatakana
                    } else {
                        TransformKind::Hiragana
                    });
                    return true;
                }
                if k.sym == ks::F2 {
                    self.enter_conversion(true);
                    return true;
                }
                if k.sym == ks::SPACE || k.sym == ks::KP_SPACE || k.sym == ks::HENKAN {
                    if ctrl && shift {
                        self.flush();
                        self.commit.push('　');
                        return true;
                    }
                    if ctrl {
                        self.flush();
                        self.commit.push(' ');
                        return true;
                    }
                    self.enter_conversion(false);
                    return true;
                }
                if k.sym == ks::PAGE_DOWN || k.sym == ks::KP_PAGE_DOWN {
                    self.change_page(true);
                    return true;
                }
                if k.sym == ks::PAGE_UP || k.sym == ks::KP_PAGE_UP {
                    self.change_page(false);
                    return true;
                }
                if k.sym == ks::TAB || k.sym == ks::KP_TAB || k.sym == ks::ISO_LEFT_TAB {
                    if self.suggestions.is_empty() {
                        self.refresh_suggestions();
                    }
                    if !self.suggestions.is_empty() {
                        let n = self.suggestions.len() as i32;
                        let cur = self.pred_cursor.clamp(0, n - 1);
                        self.state = State::Prediction;
                        self.pred_cursor = if k.sym == ks::ISO_LEFT_TAB || shift {
                            (cur - 1 + n) % n
                        } else {
                            cur
                        };
                        return true;
                    }
                    self.enter_conversion(false);
                    return true;
                }
                if !ctrl && (k.sym == ks::DOWN || k.sym == ks::KP_DOWN) {
                    if self.suggestions.is_empty() {
                        self.refresh_suggestions();
                    }
                    if !self.suggestions.is_empty() {
                        let n = self.suggestions.len() as i32;
                        let cur = self.pred_cursor.clamp(0, n - 1);
                        self.state = State::Prediction;
                        self.pred_cursor = (cur + 1) % n;
                        return true;
                    }
                    self.enter_conversion(false);
                    return true;
                }
                if !ctrl && (k.sym == ks::UP || k.sym == ks::KP_UP) {
                    if self.suggestions.is_empty() {
                        self.refresh_suggestions();
                    }
                    if !self.suggestions.is_empty() {
                        let n = self.suggestions.len() as i32;
                        let cur = self.pred_cursor.clamp(0, n - 1);
                        self.state = State::Prediction;
                        self.pred_cursor = (cur - 1 + n) % n;
                        return true;
                    }
                    self.enter_conversion(false);
                    return true;
                }
                if k.sym == ks::RETURN || k.sym == ks::KP_ENTER || is_ctrl_char(k, b'm') {
                    if shift && !self.suggestions.is_empty() {
                        let cur = self.pred_cursor.clamp(0, self.suggestions.len() as i32 - 1);
                        let cand = self.suggestions[cur as usize].clone();
                        self.commit_candidate(&cand);
                        return true;
                    }
                    self.flush();
                    return true;
                }
                if k.sym == ks::ESCAPE || is_ctrl_char(k, b'z') {
                    self.reset_composition();
                    return true;
                }
                if k.sym == ks::BACK_SPACE || is_ctrl_char(k, b'h') {
                    self.romaji.backspace();
                    if self.romaji.empty() {
                        self.reset_composition();
                    } else {
                        self.refresh_suggestions();
                    }
                    return true;
                }
                if k.sym == ks::DELETE || k.sym == ks::KP_DELETE || is_ctrl_char(k, b'g') {
                    self.romaji.del();
                    if self.romaji.empty() {
                        self.reset_composition();
                    } else {
                        self.refresh_suggestions();
                    }
                    return true;
                }
                if k.sym == ks::LEFT
                    || k.sym == ks::KP_LEFT
                    || is_ctrl_char(k, b's')
                    || is_ctrl_char(k, b'k')
                {
                    if ctrl && (k.sym == ks::LEFT || k.sym == ks::KP_LEFT) {
                        self.romaji.move_cursor_home();
                    } else {
                        self.romaji.move_cursor_left();
                    }
                    return true;
                }
                if k.sym == ks::RIGHT
                    || k.sym == ks::KP_RIGHT
                    || is_ctrl_char(k, b'd')
                    || is_ctrl_char(k, b'l')
                {
                    if ctrl && (k.sym == ks::RIGHT || k.sym == ks::KP_RIGHT) {
                        self.romaji.move_cursor_end();
                    } else {
                        self.romaji.move_cursor_right();
                    }
                    return true;
                }
                if k.sym == ks::HOME
                    || k.sym == ks::KP_HOME
                    || is_ctrl_char(k, b'a')
                    || is_ctrl_char(k, b'e')
                    || (ctrl && (k.sym == ks::UP || k.sym == ks::KP_UP))
                {
                    self.romaji.move_cursor_home();
                    return true;
                }
                if k.sym == ks::END
                    || k.sym == ks::KP_END
                    || is_ctrl_char(k, b'f')
                    || is_ctrl_char(k, b'n')
                    || is_ctrl_char(k, b'x')
                    || (ctrl && (k.sym == ks::DOWN || k.sym == ks::KP_DOWN))
                {
                    self.romaji.move_cursor_end();
                    return true;
                }
                if !ctrl && !shift {
                    if let Some(d) = digit_of(k.sym) {
                        self.romaji.insert_char((b'0' + d) as u32, false);
                        self.refresh_suggestions();
                        return true;
                    }
                }
                if !ctrl && is_printable_ascii(k.sym) {
                    self.romaji.insert_char(k.sym, shift);
                    self.refresh_suggestions();
                    return true;
                }
                true
            }

            State::Prediction => {
                if ctrl && (k.sym == ks::DELETE || k.sym == ks::KP_DELETE) {
                    self.delete_selected_learned_candidate();
                    return true;
                }
                if k.sym == ks::F6 || is_ctrl_char(k, b'u') {
                    self.apply_mode_transform(TransformKind::Hiragana);
                    return true;
                }
                if k.sym == ks::F7 || is_ctrl_char(k, b'i') {
                    self.apply_mode_transform(TransformKind::FullKatakana);
                    return true;
                }
                if k.sym == ks::F8 || is_ctrl_char(k, b'o') {
                    self.apply_mode_transform(TransformKind::HalfWidth);
                    return true;
                }
                if k.sym == ks::F9 || is_ctrl_char(k, b'p') || (shift && k.sym == ks::MUHENKAN) {
                    self.apply_mode_transform(TransformKind::FullAlnum);
                    return true;
                }
                if k.sym == ks::F10 || is_ctrl_char(k, b't') {
                    self.apply_mode_transform(TransformKind::HalfAlnum);
                    return true;
                }
                if k.sym == ks::MUHENKAN {
                    self.apply_mode_transform(if self.romaji.mode() == InputMode::Hiragana {
                        TransformKind::FullKatakana
                    } else {
                        TransformKind::Hiragana
                    });
                    return true;
                }
                if k.sym == ks::RETURN || k.sym == ks::KP_ENTER || is_ctrl_char(k, b'm') {
                    if self.pred_cursor >= 0 && (self.pred_cursor as usize) < self.suggestions.len()
                    {
                        let cand = self.suggestions[self.pred_cursor as usize].clone();
                        self.commit_candidate(&cand);
                    } else {
                        self.flush();
                    }
                    return true;
                }
                if k.sym == ks::ESCAPE
                    || k.sym == ks::BACK_SPACE
                    || is_ctrl_char(k, b'z')
                    || is_ctrl_char(k, b'h')
                {
                    self.state = State::Composition;
                    self.pred_cursor = if self.suggestions.is_empty() { -1 } else { 0 };
                    return true;
                }
                if k.sym == ks::DELETE || k.sym == ks::KP_DELETE || is_ctrl_char(k, b'g') {
                    self.state = State::Composition;
                    self.romaji.del();
                    if self.romaji.empty() {
                        self.reset_composition();
                    } else {
                        self.refresh_suggestions();
                    }
                    return true;
                }
                if k.sym == ks::LEFT
                    || k.sym == ks::KP_LEFT
                    || is_ctrl_char(k, b's')
                    || is_ctrl_char(k, b'k')
                {
                    self.state = State::Composition;
                    if ctrl && (k.sym == ks::LEFT || k.sym == ks::KP_LEFT) {
                        self.romaji.move_cursor_home();
                    } else {
                        self.romaji.move_cursor_left();
                    }
                    self.pred_cursor = if self.suggestions.is_empty() { -1 } else { 0 };
                    return true;
                }
                if k.sym == ks::RIGHT
                    || k.sym == ks::KP_RIGHT
                    || is_ctrl_char(k, b'd')
                    || is_ctrl_char(k, b'l')
                {
                    self.state = State::Composition;
                    if ctrl && (k.sym == ks::RIGHT || k.sym == ks::KP_RIGHT) {
                        self.romaji.move_cursor_end();
                    } else {
                        self.romaji.move_cursor_right();
                    }
                    self.pred_cursor = if self.suggestions.is_empty() { -1 } else { 0 };
                    return true;
                }
                if k.sym == ks::HOME
                    || k.sym == ks::KP_HOME
                    || is_ctrl_char(k, b'a')
                    || is_ctrl_char(k, b'e')
                    || (ctrl && (k.sym == ks::UP || k.sym == ks::KP_UP))
                {
                    self.state = State::Composition;
                    self.romaji.move_cursor_home();
                    self.pred_cursor = if self.suggestions.is_empty() { -1 } else { 0 };
                    return true;
                }
                if k.sym == ks::END
                    || k.sym == ks::KP_END
                    || is_ctrl_char(k, b'f')
                    || is_ctrl_char(k, b'n')
                    || is_ctrl_char(k, b'x')
                    || (ctrl && (k.sym == ks::DOWN || k.sym == ks::KP_DOWN))
                {
                    self.state = State::Composition;
                    self.romaji.move_cursor_end();
                    self.pred_cursor = if self.suggestions.is_empty() { -1 } else { 0 };
                    return true;
                }
                if k.sym == ks::DOWN
                    || k.sym == ks::KP_DOWN
                    || k.sym == ks::SPACE
                    || k.sym == ks::KP_SPACE
                    || (!shift && (k.sym == ks::TAB || k.sym == ks::KP_TAB))
                {
                    if !self.suggestions.is_empty() {
                        self.pred_cursor = (self.pred_cursor + 1) % self.suggestions.len() as i32;
                    }
                    return true;
                }
                if k.sym == ks::UP
                    || k.sym == ks::KP_UP
                    || k.sym == ks::ISO_LEFT_TAB
                    || (shift && (k.sym == ks::TAB || k.sym == ks::KP_TAB))
                {
                    if !self.suggestions.is_empty() {
                        let n = self.suggestions.len() as i32;
                        self.pred_cursor = (self.pred_cursor - 1 + n) % n;
                    }
                    return true;
                }
                if k.sym == ks::PAGE_DOWN || k.sym == ks::KP_PAGE_DOWN {
                    self.change_page(true);
                    return true;
                }
                if k.sym == ks::PAGE_UP || k.sym == ks::KP_PAGE_UP {
                    self.change_page(false);
                    return true;
                }
                if !ctrl && !shift && !self.suggestions.is_empty() {
                    if let Some(d) = digit_of(k.sym) {
                        let slot = if d == 0 { 9 } else { (d - 1) as i32 };
                        if slot < self.page_size {
                            self.select(slot);
                        }
                        return true;
                    }
                }
                if !ctrl && is_printable_ascii(k.sym) {
                    if self.pred_cursor >= 0 && (self.pred_cursor as usize) < self.suggestions.len()
                    {
                        let cand = self.suggestions[self.pred_cursor as usize].clone();
                        self.commit_candidate(&cand);
                    } else {
                        self.flush();
                    }
                    self.romaji.insert_char(k.sym, shift);
                    self.state = State::Composition;
                    self.refresh_suggestions();
                    return true;
                }
                true
            }

            State::Conversion => {
                if ctrl && (k.sym == ks::DELETE || k.sym == ks::KP_DELETE) {
                    self.delete_selected_learned_candidate();
                    return true;
                }
                if k.sym == ks::F6 || is_ctrl_char(k, b'u') {
                    self.apply_mode_transform(TransformKind::Hiragana);
                    return true;
                }
                if k.sym == ks::F7 || is_ctrl_char(k, b'i') {
                    self.apply_mode_transform(TransformKind::FullKatakana);
                    return true;
                }
                if k.sym == ks::F8 || is_ctrl_char(k, b'o') {
                    self.apply_mode_transform(TransformKind::HalfWidth);
                    return true;
                }
                if k.sym == ks::F9 || is_ctrl_char(k, b'p') || (shift && k.sym == ks::MUHENKAN) {
                    self.apply_mode_transform(TransformKind::FullAlnum);
                    return true;
                }
                if k.sym == ks::F10 || is_ctrl_char(k, b't') {
                    self.apply_mode_transform(TransformKind::HalfAlnum);
                    return true;
                }
                if k.sym == ks::MUHENKAN {
                    self.apply_mode_transform(TransformKind::FullKatakana);
                    return true;
                }
                if k.sym == ks::RETURN || k.sym == ks::KP_ENTER || is_ctrl_char(k, b'm') {
                    self.commit_conversion(0);
                    return true;
                }
                if is_ctrl_char(k, b'n') || (ctrl && (k.sym == ks::DOWN || k.sym == ks::KP_DOWN)) {
                    self.commit_first_segment_only();
                    return true;
                }
                if k.sym == ks::ESCAPE
                    || k.sym == ks::BACK_SPACE
                    || k.sym == ks::DELETE
                    || k.sym == ks::KP_DELETE
                    || is_ctrl_char(k, b'z')
                    || is_ctrl_char(k, b'g')
                    || is_ctrl_char(k, b'h')
                {
                    self.segments.clear();
                    self.window_visible = false;
                    self.focused_seg = 0;
                    self.state = State::Composition;
                    self.refresh_suggestions();
                    return true;
                }
                // Segment resize
                if (shift && (k.sym == ks::LEFT || k.sym == ks::KP_LEFT)) || is_ctrl_char(k, b'k') {
                    self.resize_focused_segment(-1);
                    return true;
                }
                if (shift && (k.sym == ks::RIGHT || k.sym == ks::KP_RIGHT)) || is_ctrl_char(k, b'l')
                {
                    self.resize_focused_segment(1);
                    return true;
                }
                // Segment navigation
                if k.sym == ks::HOME
                    || k.sym == ks::KP_HOME
                    || is_ctrl_char(k, b'a')
                    || (ctrl && (k.sym == ks::LEFT || k.sym == ks::KP_LEFT))
                {
                    self.focused_seg = 0;
                    self.window_visible = true;
                    self.f9_cycle = 0;
                    self.f10_cycle = 0;
                    return true;
                }
                if k.sym == ks::END
                    || k.sym == ks::KP_END
                    || is_ctrl_char(k, b'f')
                    || (ctrl && (k.sym == ks::RIGHT || k.sym == ks::KP_RIGHT))
                {
                    if !self.segments.is_empty() {
                        self.focused_seg = self.segments.len() - 1;
                    }
                    self.window_visible = true;
                    self.f9_cycle = 0;
                    self.f10_cycle = 0;
                    return true;
                }
                if k.sym == ks::LEFT || k.sym == ks::KP_LEFT || is_ctrl_char(k, b's') {
                    if self.focused_seg > 0 {
                        self.focused_seg -= 1;
                    }
                    self.window_visible = true;
                    self.f9_cycle = 0;
                    self.f10_cycle = 0;
                    return true;
                }
                if k.sym == ks::RIGHT || k.sym == ks::KP_RIGHT || is_ctrl_char(k, b'd') {
                    if self.focused_seg + 1 < self.segments.len() {
                        self.focused_seg += 1;
                    }
                    self.window_visible = true;
                    self.f9_cycle = 0;
                    self.f10_cycle = 0;
                    return true;
                }
                // Paging
                if k.sym == ks::PAGE_DOWN
                    || k.sym == ks::KP_PAGE_DOWN
                    || (shift && (k.sym == ks::DOWN || k.sym == ks::KP_DOWN))
                {
                    self.change_page(true);
                    return true;
                }
                if k.sym == ks::PAGE_UP
                    || k.sym == ks::KP_PAGE_UP
                    || (shift && (k.sym == ks::UP || k.sym == ks::KP_UP))
                {
                    self.change_page(false);
                    return true;
                }
                // Candidate next/prev
                if k.sym == ks::SPACE
                    || k.sym == ks::KP_SPACE
                    || k.sym == ks::HENKAN
                    || k.sym == ks::DOWN
                    || k.sym == ks::KP_DOWN
                    || is_ctrl_char(k, b'x')
                    || (!shift && (k.sym == ks::TAB || k.sym == ks::KP_TAB))
                {
                    if ctrl && shift && (k.sym == ks::SPACE || k.sym == ks::KP_SPACE) {
                        self.commit_conversion(0);
                        self.commit.push('　');
                        return true;
                    }
                    if ctrl && (k.sym == ks::SPACE || k.sym == ks::KP_SPACE) {
                        self.commit_conversion(0);
                        self.commit.push(' ');
                        return true;
                    }
                    if shift && (k.sym == ks::SPACE || k.sym == ks::KP_SPACE || k.sym == ks::HENKAN)
                    {
                        self.step_conversion_candidate(-1);
                    } else {
                        self.step_conversion_candidate(1);
                    }
                    return true;
                }
                if k.sym == ks::UP
                    || k.sym == ks::KP_UP
                    || k.sym == ks::ISO_LEFT_TAB
                    || (shift && (k.sym == ks::TAB || k.sym == ks::KP_TAB))
                    || is_ctrl_char(k, b'e')
                    || (ctrl && (k.sym == ks::UP || k.sym == ks::KP_UP))
                {
                    self.step_conversion_candidate(-1);
                    return true;
                }
                // Number shortcuts when candidate window is visible
                if self.window_visible && !ctrl && !shift {
                    if let Some(d) = digit_of(k.sym) {
                        let slot = if d == 0 { 9 } else { (d - 1) as i32 };
                        if slot < self.page_size {
                            self.select(slot);
                        }
                        return true;
                    }
                }
                // Digit when window is hidden commits conversion + commits digit directly
                if !ctrl && !shift {
                    if let Some(d) = digit_of(k.sym) {
                        self.commit_conversion(0);
                        self.undo_snapshot = None;
                        if self.romaji.mode() == InputMode::FullAlnum {
                            append_utf8(0xFF10 + d as u32, &mut self.commit);
                        } else {
                            self.commit.push((b'0' + d) as char);
                        }
                        self.last_committed_surface.clear();
                        self.last_committed_rid = 0;
                        self.last_committed_entry_id = u32::MAX;
                        self.last_committed_from_own_commit = false;
                        self.has_synced_before = false;
                        return true;
                    }
                }
                if !ctrl && is_printable_ascii(k.sym) {
                    self.commit_conversion(0);
                    self.romaji.insert_char(k.sym, shift);
                    self.state = State::Composition;
                    self.refresh_suggestions();
                    return true;
                }
                true
            }
        }
    }

    pub(super) fn handle_touch_key(&mut self, k: &Key) -> bool {
        if Self::is_non_text_field(self.field) || self.keys != Keys::Kana {
            if k.sym == ks::SPACE {
                self.commit.push(' ');
                return true;
            }
            if k.sym == ks::BACK_SPACE || k.sym == ks::RETURN {
                return false;
            }
            if k.sym > 0x20 && k.sym < 0x7F {
                self.commit.push(k.sym as u8 as char);
                return true;
            }
            if (0xA0..0x100).contains(&k.sym) {
                append_utf8(k.sym, &mut self.commit);
                return true;
            }
            if k.sym >= 0x100_0000 {
                append_utf8(k.sym - 0x100_0000, &mut self.commit);
                return true;
            }
            return false;
        }

        if self.state == State::Conversion {
            if k.sym == ks::BACK_SPACE {
                self.segments.clear();
                self.focused_seg = 0;
                self.window_visible = false;
                self.state = State::Composition;
                self.refresh_touch_list();
                return true;
            }
            if k.sym == ks::RETURN {
                self.commit_conversion(0);
                self.touch_list = self.lattice.next_words(
                    &self.last_committed_surface,
                    self.last_committed_rid,
                    Some(&self.store),
                    20,
                    self.last_committed_entry_id,
                );
                return true;
            }
            if k.sym == ks::LEFT {
                self.resize_focused_segment(-1);
                self.refresh_touch_conversion_list();
                return true;
            }
            if k.sym == ks::RIGHT {
                self.resize_focused_segment(1);
                self.refresh_touch_conversion_list();
                return true;
            }
            if k.sym == ks::SPACE {
                self.step_conversion_candidate(1);
                self.refresh_touch_conversion_list();
                return true;
            }
            let cp = if (k.sym > 0x20 && k.sym < 0x7F) || (0xA0..0x100).contains(&k.sym) {
                k.sym
            } else if k.sym >= 0x100_0000 {
                k.sym - 0x100_0000
            } else {
                return false;
            };
            self.commit_conversion(0);
            self.romaji.insert_char(cp, false);
            self.state = State::Composition;
            self.refresh_touch_list();
            return true;
        }

        if k.sym == ks::BACK_SPACE {
            if self.state == State::Precomposition {
                return false;
            }
            self.romaji.backspace();
            if self.romaji.empty() {
                self.reset_composition();
                self.touch_list.clear();
            } else {
                self.refresh_touch_list();
            }
            return true;
        }
        if k.sym == ks::RETURN {
            if self.state == State::Precomposition {
                return false;
            }
            self.romaji.finalize_pending();
            let (text, _) = self.romaji.display_text();
            if !text.is_empty() {
                let c = JaCandidate {
                    text,
                    reading: self.romaji.reading(true),
                    ..Default::default()
                };
                self.commit_touch_candidate(&c);
            } else {
                self.reset_composition();
            }
            return true;
        }
        if k.sym == ks::LEFT {
            if self.state == State::Precomposition {
                return false;
            }
            self.romaji.move_cursor_left();
            return true;
        }
        if k.sym == ks::RIGHT {
            if self.state == State::Precomposition {
                return false;
            }
            self.romaji.move_cursor_right();
            return true;
        }
        if k.sym == ks::SPACE {
            if self.state == State::Precomposition {
                self.commit
                    .push(if self.half_width_space { ' ' } else { '　' });
                self.touch_list.clear();
                return true;
            }
            self.enter_conversion(false);
            self.refresh_touch_conversion_list();
            return true;
        }

        let cp = if (k.sym > 0x20 && k.sym < 0x7F) || (0xA0..0x100).contains(&k.sym) {
            k.sym
        } else if k.sym >= 0x100_0000 {
            k.sym - 0x100_0000
        } else {
            return false;
        };

        self.undo_snapshot = None;
        self.romaji.insert_char(cp, false);
        self.state = State::Composition;
        self.refresh_touch_list();
        true
    }
}
