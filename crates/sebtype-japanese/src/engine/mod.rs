//! Native Rust Japanese kana-kanji engine (`JapaneseEngine`, `make_japanese`) and `ModelBridge`.
//! Zero external dependencies. Apache-2.0, SebType.

mod composition;
mod context;
mod modes;
mod selection;

use std::sync::Arc;

use sebtype_core::{Edit, Engine, Field, Keys};

use crate::dict::JaDict;
use crate::lattice::{BunsetsuSegment, ConversionResult, JaCandidate, JaLattice};
use crate::romaji::{RomajiBuffer, RomajiSnapshot, RomajiTable};
use crate::store::{JaStore, LearnUndoRecord, TransitionUndoRecord, POS_NOUN};

/// Configuration for creating a [`JapaneseEngine`].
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
    /// Mobile mixed-conversion + zero-query mode vs. PC clause conversion mode.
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

/// Bridge between [`JapaneseEngine`] and [`crate::model::with_japanese_model`] so LM rescoring
/// preserves bunsetsu segment boundaries, inspects romaji/conversion state, and records LM commits.
pub trait ModelBridge: Engine {
    fn is_touch(&self) -> bool;
    fn in_conversion(&self) -> bool;
    fn in_prediction(&self) -> bool;
    fn is_no_history(&self) -> bool;
    fn is_forced_mode_transform(&self) -> bool;
    fn has_pending_romaji(&self) -> bool;
    fn pending_romaji(&self) -> String;

    /// Canonical hiragana + optional trailing pending ASCII romaji (format of `JaLm` `<T>` input).
    fn lm_typed_input(&self) -> String;
    /// Finalized hiragana reading (trailing `'n'` treated as `'ん'`, for lattice and learning).
    fn full_reading(&self) -> String;
    fn raw_ascii(&self) -> String;
    fn last_committed_surface(&self) -> String;

    /// Top-K full-sentence conversion paths with bunsetsu segments (PC conversion rescoring).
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

    /// Commits an LM-only candidate in Touch/Composition mode, recording learning/undo/next-words.
    fn commit_lm_candidate(&mut self, reading: &str, surface: &str, record_learn: bool);

    /// Shared handle to the loaded `JaDict` for reading-consistency validation of LM generations.
    fn dict(&self) -> Option<Arc<JaDict>> {
        None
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

/// Pure-Rust Japanese kana-kanji input engine.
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

    fn dict(&self) -> Option<Arc<JaDict>> {
        self.dict.valid().then(|| Arc::clone(&self.dict))
    }
}

/// Constructs a standalone [`JapaneseEngine`] backed by `ja.dict` and `JaStore`.
pub fn make_japanese(paths: &JapanesePaths) -> Box<JapaneseEngine> {
    Box::new(JapaneseEngine::new(paths))
}
