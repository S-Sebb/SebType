// SebType core: 日本語 KanaKanjiEngine implementation (`make_japanese`) and `ModelBridge`.
// Zero external dependencies. Apache-2.0, SebType.

use std::mem;
use std::sync::Arc;

use sebtype_core::{
    modifier, Candidate, Edit, Engine, Field, Key, Keys, Page, Preedit, Segment, Settings,
};

use crate::dict::{
    append_utf8, encode_reading, is_hiragana, is_katakana, next_codepoint, utf8_char_count,
    JaDict, TRIE_LEAF_BIT,
};
use crate::lattice::{BunsetsuSegment, ConversionResult, JaCandidate, JaLattice, PrevContext};
use crate::romaji::{InputMode, RomajiBuffer, RomajiSnapshot, RomajiTable};
use crate::store::{JaStore, LearnUndoRecord, TransitionUndoRecord, POS_NOUN};

/// Configuration for creating a `JapaneseEngine`.
#[derive(Clone, Debug, Default)]
pub struct JapanesePaths {
    /// Path to `ja.dict` (or APK path when `dict_length > 0`).
    pub dict_file: String,
    /// Android direct APK mmap offset.
    pub dict_offset: i64,
    /// `0` means whole file.
    pub dict_length: i64,
    /// Directory for `ja_learned.tsv`, `ja_my_words.tsv`, `ja_imported/`.
    pub user_dir: String,
    /// Optional one-time migration source (`~/.mozc`, `%LOCALAPPDATA%\Mozc`, `.mozc`).
    pub legacy_mozc_dir: String,
    /// Mobile `mixed_conversion` + zero-query vs PC conversion.
    pub touch: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RankedConversion {
    pub text: String,
    pub segments: Vec<BunsetsuSegment>,
    pub total_cost: i32,
    pub learned: bool,
    pub my_word: bool,
    pub has_fallback: bool,
}

/// Internal bridge between `JapaneseEngine` and `with_japanese_model` so LM rescoring preserves
/// exact bunsetsu segment boundaries, inspects romaji/conversion state, and records LM commits cleanly.
pub trait ModelBridge: Engine {
    fn is_touch(&self) -> bool;
    fn in_conversion(&self) -> bool;
    fn in_prediction(&self) -> bool;
    fn is_no_history(&self) -> bool;
    fn is_forced_mode_transform(&self) -> bool;
    fn has_pending_romaji(&self) -> bool;
    fn pending_romaji(&self) -> String;

    /// Canonical hiragana + optional trailing pending ASCII romaji (exact format of `JaLm` `<T>` input).
    fn lm_typed_input(&self) -> String;
    /// Finalized hiragana reading (trailing `'n'` treated as `'ん'`, for lattice & learning).
    fn full_reading(&self) -> String;
    fn raw_ascii(&self) -> String;
    fn last_committed_surface(&self) -> String;

    /// Top-K full-sentence conversion paths WITH bunsetsu segments (PC conversion rescoring).
    fn n_best_conversions(&self, k: i32) -> Vec<RankedConversion>;

    /// Touch/Composition base candidate costs alongside candidate texts.
    fn current_base_list(&self, max: i32) -> Vec<JaCandidate>;

    /// Replaces current PC Conversion segments with an LM-chosen lattice conversion and optionally
    /// promotes LM-ranked first-segment alternatives right after index 0.
    fn apply_conversion_result(
        &mut self,
        segments: Vec<BunsetsuSegment>,
        first_seg_boost: Vec<String>,
    );

    /// Replaces current PC Conversion with a single-segment LM-generated surface.
    fn apply_generated_conversion(&mut self, surface: String, first_seg_boost: Vec<String>);

    /// Commits an LM-only candidate in Touch/Composition mode, recording learning/undo/next-words cleanly.
    fn commit_lm_candidate(&mut self, reading: &str, surface: &str, record_learn: bool);
}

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

fn is_ctrl_char(k: &Key, lower: u8) -> bool {
    if (k.mods & modifier::CTRL) == 0 || (k.mods & (modifier::ALT | modifier::SUPER)) != 0 {
        return false;
    }
    k.sym == lower as u32 || k.sym == (lower - b'a' + b'A') as u32
}

fn is_printable_ascii(sym: u32) -> bool {
    sym > 0x20 && sym <= 0x7E
}

fn digit_of(sym: u32) -> i32 {
    if (b'0' as u32..=b'9' as u32).contains(&sym) {
        (sym - b'0' as u32) as i32
    } else if (ks::KP_0..=ks::KP_9).contains(&sym) {
        (sym - ks::KP_0) as i32
    } else {
        -1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Precomposition,
    Composition,
    Conversion,
    Prediction,
}

struct UndoSnapshot {
    committed_text: String,
    delete_before: i32,
    delete_after: i32,
    romaji: RomajiSnapshot,
    segments: Vec<BunsetsuSegment>,
    focused_seg: usize,
    pred_cursor: i32,
    prev_state: State,
    katakana_mode: bool,
    prev_last_committed_surface: String,
    prev_last_committed_rid: u16,
    prev_last_committed_entry_id: u32,
    prev_last_committed_from_own_commit: bool,
    learned_records: Vec<LearnUndoRecord>,
    transition_records: Vec<TransitionUndoRecord>,
}

pub struct JapaneseEngine {
    dict: Arc<JaDict>,
    store: JaStore,
    romaji: RomajiBuffer,
    lattice: JaLattice,

    touch: bool,
    direct: bool,
    katakana_mode: bool,
    learning: bool,
    half_width_space: bool,
    page_size: i32,
    keys: Keys,
    field: Field,

    state: State,
    segments: Vec<BunsetsuSegment>,
    focused_seg: usize,
    window_visible: bool,
    no_history: bool,
    forced_mode_transform: bool,
    first_seg_boost: Vec<String>,
    last_n_best_reading: String,
    last_n_best_no_history: bool,
    last_n_best_katakana: bool,
    last_n_best_prev_rid: u16,
    last_n_best_prev_entry_id: u32,
    last_n_best_prev_surface: String,
    last_n_best_k: i32,
    last_n_best: Vec<ConversionResult>,
    f9_cycle: i32,
    f10_cycle: i32,

    suggestions: Vec<JaCandidate>,
    pred_cursor: i32,
    touch_list: Vec<JaCandidate>,

    commit: String,
    edit: Edit,
    before: String,
    selection: bool,
    last_synced_before: String,
    has_synced_before: bool,
    last_committed_surface: String,
    last_committed_rid: u16,
    last_committed_entry_id: u32,
    last_committed_from_own_commit: bool,
    undo_snapshot: Option<UndoSnapshot>,
}

impl Drop for JapaneseEngine {
    fn drop(&mut self) {
        self.store.save();
    }
}

impl JapaneseEngine {
    pub fn new(paths: &JapanesePaths) -> Self {
        let mut dict = JaDict::new();
        if !paths.dict_file.is_empty() {
            let _ = dict.open_file(&paths.dict_file, paths.dict_offset, paths.dict_length);
        }
        let dict = Arc::new(dict);

        let mut store = JaStore::new();
        store.init(&paths.user_dir, &paths.legacy_mozc_dir, Some(&dict), None);
        let half_width_space = store.migrated_half_width_space().unwrap_or(false);

        let mut romaji_table = RomajiTable::new();
        romaji_table.load_from_dict(Some(&dict), paths.touch);
        let romaji_table = Arc::new(romaji_table);

        let mut romaji = RomajiBuffer::new();
        romaji.init(romaji_table, paths.touch);

        let mut lattice = JaLattice::new();
        lattice.init(Some(Arc::clone(&dict)), paths.touch);

        Self {
            dict,
            store,
            romaji,
            lattice,
            touch: paths.touch,
            direct: false,
            katakana_mode: false,
            learning: true,
            half_width_space,
            page_size: 6,
            keys: Keys::Kana,
            field: Field::Text,
            state: State::Precomposition,
            segments: Vec::new(),
            focused_seg: 0,
            window_visible: false,
            no_history: false,
            forced_mode_transform: false,
            first_seg_boost: Vec::new(),
            last_n_best_reading: String::new(),
            last_n_best_no_history: false,
            last_n_best_katakana: false,
            last_n_best_prev_rid: 0,
            last_n_best_prev_entry_id: u32::MAX,
            last_n_best_prev_surface: String::new(),
            last_n_best_k: 0,
            last_n_best: Vec::new(),
            f9_cycle: 0,
            f10_cycle: 0,
            suggestions: Vec::new(),
            pred_cursor: -1,
            touch_list: Vec::new(),
            commit: String::new(),
            edit: Edit::default(),
            before: String::new(),
            selection: false,
            last_synced_before: String::new(),
            has_synced_before: false,
            last_committed_surface: String::new(),
            last_committed_rid: 0,
            last_committed_entry_id: u32::MAX,
            last_committed_from_own_commit: false,
            undo_snapshot: None,
        }
    }

    fn is_katakana_mode(&self) -> bool {
        if self.touch {
            self.katakana_mode
        } else {
            matches!(
                self.romaji.mode(),
                InputMode::FullKatakana | InputMode::HalfKatakana
            )
        }
    }

    fn reset_composition(&mut self) {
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

    fn perform_undo(&mut self, check_context: bool, before: &str) -> bool {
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

    fn commit_plain(&mut self, text: &str, reading: &str) {
        let mut snap = self.make_undo_snapshot(text, self.state, 0);
        self.commit.push_str(text);
        if !self.no_history && !reading.is_empty() && text != reading && self.learning {
            let mut lr = LearnUndoRecord::default();
            self.store.learn(reading, text, true, Some(&mut lr));
            snap.learned_records.push(lr);
        }
        if !self.no_history
            && !self.last_committed_surface.is_empty()
            && self.learning
            && !Self::ends_with_sentence_punct(&self.last_committed_surface)
            && !Self::ends_with_sentence_punct(text)
        {
            let mut tr = TransitionUndoRecord::default();
            let prev_surf = self.last_committed_surface.clone();
            self.store.learn_transition(&prev_surf, text, true, Some(&mut tr));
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

    fn commit_candidate(&mut self, cand: &JaCandidate) {
        let eff_off = if self.touch { cand.cursor_offset } else { 0 };
        let mut snap = self.make_undo_snapshot(&cand.text, self.state, eff_off);
        self.commit.push_str(&cand.text);
        if !self.no_history && self.learning {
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

    fn commit_touch_candidate(&mut self, cand: &JaCandidate) {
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
        if !self.no_history && self.learning {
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

    fn commit_conversion(&mut self, cursor_offset: i8) {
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
        if !self.no_history && self.learning {
            let mut prev_surf = self.last_committed_surface.clone();
            for seg in &self.segments {
                if !seg.reading.is_empty() && !seg.surface.is_empty() {
                    let mut lr = LearnUndoRecord::default();
                    self.store.learn(&seg.reading, &seg.surface, true, Some(&mut lr));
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
                self.store.learn(&full_reading, &full_text, true, Some(&mut lr));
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

    fn commit_first_segment_only(&mut self) {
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
        if !self.no_history && self.learning {
            if !seg0.reading.is_empty() {
                let mut lr = LearnUndoRecord::default();
                self.store.learn(&seg0.reading, &seg0.surface, true, Some(&mut lr));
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
        self.focused_seg = self.focused_seg.saturating_sub(1);
        if self.focused_seg >= self.segments.len() {
            self.focused_seg = 0;
        }
        self.window_visible = !self.touch;
    }

    fn is_sentence_end_cp(cp: u32) -> bool {
        matches!(
            cp,
            0x3002 | 0xFF01 | 0xFF1F | 0x21 | 0x3F | 0x2E | 0x2C | 0x0A | 0x0D
        )
    }

    fn ends_with_sentence_punct(s: &str) -> bool {
        let Some(last) = s.chars().next_back() else {
            return true;
        };
        Self::is_sentence_end_cp(last as u32)
    }

    fn prev_ctx(&self) -> PrevContext<'_> {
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

    fn sync_prev_context_from_before(&mut self) {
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

    fn ensure_segment_candidates(&mut self, seg_idx: usize) {
        if seg_idx >= self.segments.len() {
            return;
        }
        if self.segments[seg_idx].candidates_built {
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

    fn apply_selected_candidate_to_segment(&mut self, seg_idx: usize) {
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

    fn enter_conversion(&mut self, without_history: bool) {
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

    fn refresh_suggestions(&mut self) {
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

    fn refresh_touch_list(&mut self) {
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

    fn refresh_after_mode_change(&mut self) {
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

    fn refresh_touch_conversion_list(&mut self) {
        if self.state != State::Conversion || self.focused_seg >= self.segments.len() {
            self.refresh_touch_list();
            return;
        }
        self.ensure_segment_candidates(self.focused_seg);
        self.touch_list = self.segments[self.focused_seg].candidates.clone();
    }

    fn apply_mode_transform(&mut self, kind: i32) {
        let transform = |this: &mut Self, read: &str, raw: &str| -> String {
            match kind {
                6 => {
                    this.f9_cycle = 0;
                    this.f10_cycle = 0;
                    RomajiBuffer::to_hiragana(read)
                }
                7 => {
                    this.f9_cycle = 0;
                    this.f10_cycle = 0;
                    RomajiBuffer::to_full_katakana(read)
                }
                8 => {
                    this.f9_cycle = 0;
                    this.f10_cycle = 0;
                    RomajiBuffer::to_half_width(read, raw)
                }
                9 => {
                    this.f10_cycle = 0;
                    let c = this.f9_cycle;
                    this.f9_cycle += 1;
                    RomajiBuffer::to_full_alnum(raw, c)
                }
                10 => {
                    this.f9_cycle = 0;
                    let c = this.f10_cycle;
                    this.f10_cycle += 1;
                    RomajiBuffer::to_half_alnum(raw, c)
                }
                _ => read.to_owned(),
            }
        };

        if matches!(self.state, State::Composition | State::Prediction) {
            self.romaji.finalize_pending();
            let read = self.romaji.reading(true);
            let raw = self.romaji.raw_ascii();
            if read.is_empty() {
                return;
            }
            let surface = transform(self, &read, &raw);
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
            self.window_visible = false;
            self.forced_mode_transform = true;
            self.first_seg_boost.clear();
            self.state = State::Conversion;
        } else if self.state == State::Conversion && self.focused_seg < self.segments.len() {
            let start = self.segments[self.focused_seg].start_char;
            let end = self.segments[self.focused_seg].end_char;
            let raw = self.romaji.raw_slice(start, end);
            let reading = self.segments[self.focused_seg].reading.clone();
            let surface = transform(self, &reading, &raw);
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

    fn step_conversion_candidate(&mut self, delta: i32) {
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

    fn resize_focused_segment(&mut self, delta: i32) {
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

    fn delete_selected_learned_candidate(&mut self) -> bool {
        if !self.learning {
            return false;
        }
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

    // --- PC Key Handling ---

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

    fn handle_pc_key(&mut self, k: &Key, before: &str) -> bool {
        if self.handle_mode_key(k) {
            return true;
        }
        if self.direct {
            return false;
        }

        let ctrl = (k.mods & modifier::CTRL) != 0;
        let shift = (k.mods & modifier::SHIFT) != 0;
        let alt = (k.mods & modifier::ALT) != 0;

        if alt && k.sym == b'`' as u32 && self.state == State::Precomposition {
            let alt_on = self.is_katakana_mode();
            self.set_alternate(!alt_on);
            return true;
        }
        if alt {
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
                    let d = digit_of(k.sym);
                    if d >= 0 {
                        self.undo_snapshot = None;
                        if self.romaji.mode() == InputMode::FullAlnum {
                            append_utf8(0xFF10 + d as u32, &mut self.commit);
                        } else {
                            self.commit.push((b'0' + d as u8) as char);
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
                    self.apply_mode_transform(6);
                    return true;
                }
                if k.sym == ks::F7 || is_ctrl_char(k, b'i') {
                    self.apply_mode_transform(7);
                    return true;
                }
                if k.sym == ks::F8 || is_ctrl_char(k, b'o') {
                    self.apply_mode_transform(8);
                    return true;
                }
                if k.sym == ks::F9 || is_ctrl_char(k, b'p') || (shift && k.sym == ks::MUHENKAN) {
                    self.apply_mode_transform(9);
                    return true;
                }
                if k.sym == ks::F10 || is_ctrl_char(k, b't') {
                    self.apply_mode_transform(10);
                    return true;
                }
                if k.sym == ks::MUHENKAN {
                    self.apply_mode_transform(if self.romaji.mode() == InputMode::Hiragana {
                        7
                    } else {
                        6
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
                        let cur = self
                            .pred_cursor
                            .clamp(0, self.suggestions.len() as i32 - 1);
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
                    let d = digit_of(k.sym);
                    if d >= 0 {
                        if !matches!(self.romaji.mode(), InputMode::HalfAlnum | InputMode::FullAlnum)
                            && !self.romaji.in_latin_run()
                        {
                            if !self.suggestions.is_empty() {
                                let slot = if d == 0 { 9 } else { d - 1 };
                                if slot < self.page_size {
                                    self.select(slot);
                                }
                            }
                            return true;
                        }
                        self.romaji.insert_char((b'0' + d as u8) as u32, false);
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
                    self.apply_mode_transform(6);
                    return true;
                }
                if k.sym == ks::F7 || is_ctrl_char(k, b'i') {
                    self.apply_mode_transform(7);
                    return true;
                }
                if k.sym == ks::F8 || is_ctrl_char(k, b'o') {
                    self.apply_mode_transform(8);
                    return true;
                }
                if k.sym == ks::F9 || is_ctrl_char(k, b'p') || (shift && k.sym == ks::MUHENKAN) {
                    self.apply_mode_transform(9);
                    return true;
                }
                if k.sym == ks::F10 || is_ctrl_char(k, b't') {
                    self.apply_mode_transform(10);
                    return true;
                }
                if k.sym == ks::MUHENKAN {
                    self.apply_mode_transform(if self.romaji.mode() == InputMode::Hiragana {
                        7
                    } else {
                        6
                    });
                    return true;
                }
                if k.sym == ks::RETURN || k.sym == ks::KP_ENTER || is_ctrl_char(k, b'm') {
                    if self.pred_cursor >= 0
                        && (self.pred_cursor as usize) < self.suggestions.len()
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
                    let d = digit_of(k.sym);
                    if d >= 0 {
                        let slot = if d == 0 { 9 } else { d - 1 };
                        if slot < self.page_size {
                            self.select(slot);
                        }
                        return true;
                    }
                }
                if !ctrl && is_printable_ascii(k.sym) {
                    if self.pred_cursor >= 0
                        && (self.pred_cursor as usize) < self.suggestions.len()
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
                    self.apply_mode_transform(6);
                    return true;
                }
                if k.sym == ks::F7 || is_ctrl_char(k, b'i') {
                    self.apply_mode_transform(7);
                    return true;
                }
                if k.sym == ks::F8 || is_ctrl_char(k, b'o') {
                    self.apply_mode_transform(8);
                    return true;
                }
                if k.sym == ks::F9 || is_ctrl_char(k, b'p') || (shift && k.sym == ks::MUHENKAN) {
                    self.apply_mode_transform(9);
                    return true;
                }
                if k.sym == ks::F10 || is_ctrl_char(k, b't') {
                    self.apply_mode_transform(10);
                    return true;
                }
                if k.sym == ks::MUHENKAN {
                    self.apply_mode_transform(7);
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
                if (shift && (k.sym == ks::RIGHT || k.sym == ks::KP_RIGHT))
                    || is_ctrl_char(k, b'l')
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
                    if shift
                        && (k.sym == ks::SPACE || k.sym == ks::KP_SPACE || k.sym == ks::HENKAN)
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
                    let d = digit_of(k.sym);
                    if d >= 0 {
                        let slot = if d == 0 { 9 } else { d - 1 };
                        if slot < self.page_size {
                            self.select(slot);
                        }
                        return true;
                    }
                }
                // Digit when window is hidden commits conversion + commits digit directly
                if !ctrl && !shift {
                    let d = digit_of(k.sym);
                    if d >= 0 {
                        self.commit_conversion(0);
                        self.undo_snapshot = None;
                        if self.romaji.mode() == InputMode::FullAlnum {
                            append_utf8(0xFF10 + d as u32, &mut self.commit);
                        } else {
                            self.commit.push((b'0' + d as u8) as char);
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

    // --- Touch / Mobile Key Handling ---

    fn handle_touch_key(&mut self, k: &Key) -> bool {
        if matches!(self.field, Field::Password | Field::Phone | Field::Number)
            || self.keys != Keys::Kana
        {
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
                self.commit.push(if self.half_width_space { ' ' } else { '　' });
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
            p.segments
                .push(Segment::new(seg.surface.clone(), !hi, hi));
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
                let idx = seg
                    .selected_index
                    .clamp(0, seg.candidates.len() as i32 - 1);
                let count = format!("{}/{}", idx + 1, seg.candidates.len());
                return if seg.raw.is_empty() {
                    count
                } else {
                    format!("{}  {}", seg.raw, count)
                };
            }
        }
        if self.state == State::Prediction && !self.suggestions.is_empty() {
            let idx = self
                .pred_cursor
                .clamp(0, self.suggestions.len() as i32 - 1);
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
            let sel = self
                .pred_cursor
                .clamp(0, self.suggestions.len() as i32 - 1);
            let show = self.state == State::Prediction
                || (!matches!(self.romaji.mode(), InputMode::HalfAlnum | InputMode::FullAlnum)
                    && !self.romaji.in_latin_run());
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
        }
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        let mut out = Vec::new();
        if max <= 0 {
            return out;
        }
        if !self.touch
            && self.state == State::Conversion
            && self.focused_seg < self.segments.len()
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
            return self
                .pred_cursor
                .clamp(0, self.suggestions.len() as i32 - 1);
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
        if field == Field::Password {
            self.before.clear();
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
        self.before = if self.field == Field::Password {
            String::new()
        } else {
            before.to_owned()
        };
        self.selection = self.field != Field::Password && selection;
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
        if !self.learning || self.no_history || code.is_empty() || text.is_empty() {
            return;
        }
        self.store.learn(code, text, true, None);
    }
}

impl ModelBridge for JapaneseEngine {
    fn is_touch(&self) -> bool {
        self.touch
    }

    fn in_conversion(&self) -> bool {
        self.state == State::Conversion
    }

    fn in_prediction(&self) -> bool {
        self.state == State::Prediction
    }

    fn is_no_history(&self) -> bool {
        self.no_history
    }

    fn is_forced_mode_transform(&self) -> bool {
        self.forced_mode_transform
    }

    fn has_pending_romaji(&self) -> bool {
        !self.romaji.pending().is_empty()
    }

    fn pending_romaji(&self) -> String {
        self.romaji.pending().to_owned()
    }

    fn lm_typed_input(&self) -> String {
        if self.romaji.pending() == "n" {
            return self.romaji.reading(true);
        }
        let mut out = self.romaji.reading(false);
        if !self.romaji.pending().is_empty() {
            out.push_str(self.romaji.pending());
        }
        out
    }

    fn full_reading(&self) -> String {
        self.romaji.reading(true)
    }

    fn raw_ascii(&self) -> String {
        self.romaji.raw_ascii()
    }

    fn last_committed_surface(&self) -> String {
        self.last_committed_surface.clone()
    }

    fn n_best_conversions(&self, k: i32) -> Vec<RankedConversion> {
        let read = self.romaji.reading(true);
        if read.is_empty() || k <= 0 {
            return Vec::new();
        }
        let kata = self.is_katakana_mode();
        let prev = self.prev_ctx();
        let use_cache = read == self.last_n_best_reading
            && self.no_history == self.last_n_best_no_history
            && kata == self.last_n_best_katakana
            && prev.rid == self.last_n_best_prev_rid
            && prev.entry_id == self.last_n_best_prev_entry_id
            && prev.surface == self.last_n_best_prev_surface
            && !self.last_n_best.is_empty()
            && k <= self.last_n_best_k;

        let nbest = if use_cache {
            self.last_n_best.clone()
        } else {
            self.lattice
                .convert_n_best(&read, Some(&self.store), !self.no_history, k, kata, prev)
        };
        let mut out = Vec::with_capacity(nbest.len().min(k as usize));
        for cr in nbest.into_iter().take(k as usize) {
            let mut text = String::new();
            for seg in &cr.segments {
                text.push_str(&seg.surface);
            }
            out.push(RankedConversion {
                text,
                segments: cr.segments,
                total_cost: cr.total_cost,
                learned: cr.learned,
                my_word: cr.my_word,
                has_fallback: cr.has_fallback,
            });
        }
        out
    }

    fn current_base_list(&self, max: i32) -> Vec<JaCandidate> {
        if max <= 0 {
            return Vec::new();
        }
        let src = if self.touch {
            &self.touch_list
        } else {
            &self.suggestions
        };
        let n = src.len().min(max as usize);
        src[..n].to_vec()
    }

    fn apply_conversion_result(
        &mut self,
        segments: Vec<BunsetsuSegment>,
        first_seg_boost: Vec<String>,
    ) {
        if self.state != State::Conversion || segments.is_empty() {
            return;
        }
        self.segments = segments;
        for seg in &mut self.segments {
            seg.raw = self.romaji.raw_slice(seg.start_char, seg.end_char);
            seg.candidates_built = false;
            seg.selected_index = 0;
        }
        self.focused_seg = 0;
        self.first_seg_boost = first_seg_boost;
        self.f9_cycle = 0;
        self.f10_cycle = 0;
        if self.window_visible && !self.segments.is_empty() {
            self.ensure_segment_candidates(self.focused_seg);
        }
    }

    fn apply_generated_conversion(&mut self, surface: String, first_seg_boost: Vec<String>) {
        if self.state != State::Conversion || surface.is_empty() {
            return;
        }
        let read = self.romaji.reading(true);
        let lid = if self.dict.valid() {
            self.dict.lookup_user_pos(POS_NOUN).lid
        } else {
            1
        };
        self.segments.clear();
        self.segments.push(BunsetsuSegment {
            start_char: 0,
            end_char: self.romaji.atom_count(),
            reading: read,
            raw: self.romaji.raw_ascii(),
            surface,
            lid,
            rid: lid,
            ..Default::default()
        });
        self.focused_seg = 0;
        self.first_seg_boost = first_seg_boost;
        self.f9_cycle = 0;
        self.f10_cycle = 0;
        if self.window_visible && !self.segments.is_empty() {
            self.ensure_segment_candidates(self.focused_seg);
        }
    }

    fn commit_lm_candidate(&mut self, reading: &str, surface: &str, record_learn: bool) {
        let cand = JaCandidate {
            text: surface.to_owned(),
            reading: reading.to_owned(),
            ..Default::default()
        };
        let saved_no_history = self.no_history;
        if !record_learn {
            self.no_history = true;
        }
        if self.touch {
            self.commit_touch_candidate(&cand);
        } else {
            self.commit_candidate(&cand);
        }
        self.no_history = saved_no_history;
    }
}

/// Constructs a standalone `JapaneseEngine` backed by `ja.dict` and `JaStore`.
pub fn make_japanese(paths: &JapanesePaths) -> Box<JapaneseEngine> {
    Box::new(JapaneseEngine::new(paths))
}
