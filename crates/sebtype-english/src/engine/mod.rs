//! English input engine combining spatial/T9 lexicon decoding, user history learning, and
//! asynchronous neural language model reranking and next-word prediction. Apache-2.0, SebType.

mod async_lm;
mod commit;
mod decoder;
mod t9;
mod text;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sebtype_core::{
    keysym, modifier, Candidate, Edit, Engine, Field, Key, Keys, Layout, PersonalWord, Preedit,
    RecentContext, Segment, Settings,
};

use crate::decoder::{t9_digit, ProximityMap, T9Candidate, T9Step};
use crate::dict::EnDict;
use crate::store::{EnHistoryStore, EnPersonalStore};
use crate::unicode::{utf8_encode, utf8_encode_cp};

use self::async_lm::{log_err, worker_loop, SharedState};
use self::commit::Correction;
use self::text::{
    ascii_apostrophe, inside_quote_or_after_digit, is_letter, is_separator, joins_word,
    keeps_phantom_space, key_char, lower_case, space_before_after_revert,
};

pub use self::text::default_layout;

/// Fallback autocorrection threshold on normalized Boltzmann confidence, used until the model loads.
pub(super) const AUTOCORRECT_THRESHOLD: f32 = 0.15;
/// Double-space period timeout.
const DOUBLE_SPACE: Duration = Duration::from_millis(1100);
/// Number of next words requested from the LM (offensive/unknown ones are filtered out).
pub(super) const NEXT_WORDS: usize = 5;
/// Context characters retained before the cursor.
pub(super) const CONTEXT_CHARS: usize = 1000;
/// Maximum time a space key waits for an in-flight LM ranking before falling back to the decoder.
pub(super) const RANK_WAIT: Duration = Duration::from_millis(400);
/// Maximum hold window to avoid double-updating the candidate strip right after a keystroke.
pub(super) const HOLD: Duration = Duration::from_millis(100);

/// Callback invoked from the background worker when async LM rankings or next-word predictions arrive.
pub type ReadyCallback = Arc<dyn Fn() + Send + Sync + 'static>;

/// File paths and runtime configuration for [`EnglishEngine`].
#[derive(Clone, Debug, Default)]
pub struct EnglishPaths {
    /// Main dictionary (`data/en-dict/en_US.dict`), or a region of a file (length 0: whole file).
    pub dictionary: String,
    pub dictionary_offset: i64,
    pub dictionary_length: i64,
    /// English neural LM (`engines/sebtype-lm/english.sblm`, or APK path when `model_length > 0`).
    pub model: String,
    /// Learned words directory (`user_dir/en_history.tsv`; migrates legacy ver4 history once).
    pub user_dir: String,
    /// Optional artificial delay per ranking (for latency/race testing).
    pub rank_delay: Duration,
    /// Direct APK mmap offset for the LM (length 0: whole file).
    pub model_offset: i64,
    pub model_length: i64,
    /// Worker inference threads (`0` selects 2 when hardware concurrency > 1, else 1).
    pub threads: usize,
}

/// Pure-Rust English input engine implementing [`sebtype_core::Engine`].
pub struct EnglishEngine {
    paths: EnglishPaths,
    main: EnDict,
    history: EnHistoryStore,
    personal: EnPersonalStore,
    personal_words: Vec<PersonalWord>,
    layout: Layout,
    prox: ProximityMap,
    field: Field,
    keys_mode: Keys,
    learning: bool,
    autocorrect: bool,
    double_space_period: bool,
    recent: Option<Arc<RecentContext>>,
    recent_scope: String,
    last_space: Option<Instant>,

    typed: Vec<u32>,
    xs: Vec<i32>,
    ys: Vec<i32>,
    t9_steps: Vec<T9Step>,
    t9_exact: Vec<T9Candidate>,
    t9_completions: Vec<T9Candidate>,
    t9_preedit: String,
    t9_literal: String,
    t9_best_prefix: String,
    t9_all_literal: bool,
    context: String,
    strip: Vec<String>,
    shortcuts: Vec<String>,
    shortcut_spelling: BTreeMap<String, String>,
    correction: bool,
    model_strip: bool,
    domains: bool,
    after_pick: bool,
    last_correction: Option<Correction>,
    phantom_space: bool,
    resumed: bool,
    tail: usize,
    after: String,
    selection: bool,
    decode_pending: bool,
    shown: Vec<String>,
    shown_correction: bool,
    shown_composing: bool,
    shown_gen: u64,
    commit: String,
    edit: Edit,

    shared: Arc<SharedState>,
    worker: Option<JoinHandle<()>>,
}

impl EnglishEngine {
    pub fn new(paths: EnglishPaths, ready: Option<ReadyCallback>) -> Self {
        let mut main = EnDict::new();
        if !main.open_file(
            &paths.dictionary,
            paths.dictionary_offset,
            paths.dictionary_length,
        ) {
            log_err(format_args!(
                "sebtype: can't open the English dictionary {}",
                paths.dictionary
            ));
        }
        let mut history = EnHistoryStore::new();
        if !paths.user_dir.is_empty() {
            let _ = history.open(&paths.user_dir);
        }

        let shared = Arc::new(SharedState::new());
        let worker_paths = paths.clone();
        let worker_shared = Arc::clone(&shared);
        let worker = match thread::Builder::new()
            .name("sebtype-en-lm".into())
            .spawn(move || worker_loop(worker_paths, ready, worker_shared))
        {
            Ok(handle) => Some(handle),
            Err(e) => {
                log_err(format_args!(
                    "sebtype: can't start English LM worker thread: {e}"
                ));
                None
            }
        };

        let mut engine = Self {
            paths,
            main,
            history,
            personal: EnPersonalStore::new(),
            personal_words: Vec::new(),
            layout: Layout::default(),
            prox: ProximityMap::new(),
            field: Field::Text,
            keys_mode: Keys::Letters,
            learning: true,
            autocorrect: true,
            double_space_period: false,
            recent: None,
            recent_scope: String::new(),
            last_space: None,

            typed: Vec::new(),
            xs: Vec::new(),
            ys: Vec::new(),
            t9_steps: Vec::new(),
            t9_exact: Vec::new(),
            t9_completions: Vec::new(),
            t9_preedit: String::new(),
            t9_literal: String::new(),
            t9_best_prefix: String::new(),
            t9_all_literal: false,
            context: String::new(),
            strip: Vec::new(),
            shortcuts: Vec::new(),
            shortcut_spelling: BTreeMap::new(),
            correction: false,
            model_strip: false,
            domains: false,
            after_pick: false,
            last_correction: None,
            phantom_space: false,
            resumed: false,
            tail: 0,
            after: String::new(),
            selection: false,
            decode_pending: false,
            shown: Vec::new(),
            shown_correction: false,
            shown_composing: false,
            shown_gen: 0,
            commit: String::new(),
            edit: Edit::default(),

            shared,
            worker,
        };
        engine.set_layout(&default_layout());
        engine
    }
}

impl Drop for EnglishEngine {
    fn drop(&mut self) {
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.stop = true;
        }
        self.shared.wake.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        self.save();
    }
}

impl Engine for EnglishEngine {
    fn key(&mut self, k: &Key) -> bool {
        if k.release || self.field == Field::Password {
            return false;
        }
        let c = key_char(k.sym);
        let correction = self.last_correction.take();
        let phantom = std::mem::take(&mut self.phantom_space);

        if (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) != 0 {
            self.commit_typed();
            return false;
        }
        if self.field != Field::Text {
            if k.sym == keysym::BACK_SPACE {
                self.drop_last_char();
            } else if c != 0 {
                self.context.push_str(&utf8_encode_cp(c));
            }
            self.changed();
            return false;
        }

        let after_pick = std::mem::take(&mut self.after_pick);
        self.leave_tail();
        let t9 = self.t9_active();

        if k.sym == keysym::BACK_SPACE {
            if let Some(corr) = correction {
                return self.revert(corr);
            }
            if self.t9_composing() {
                self.t9_steps.pop();
                if self.t9_steps.is_empty() {
                    self.reset_word();
                    self.changed();
                } else {
                    self.t9_decode_now();
                }
                return true;
            }
            if self.typed.is_empty() {
                if self.reopen_before_deleted() {
                    return true;
                }
                self.drop_last_char();
                self.changed();
                return false;
            }
            self.typed.pop();
            self.xs.pop();
            self.ys.pop();
            self.typed_changed();
            return true;
        }

        if t9
            && ((b'2' as u32..=b'9' as u32).contains(&c)
                || is_letter(c)
                || (ascii_apostrophe(c) == b'\'' as u32 && self.t9_composing()))
        {
            if phantom && ascii_apostrophe(c) != b'\'' as u32 {
                if self.t9_composing() {
                    self.commit_t9_decision();
                } else if !self.typed.is_empty() {
                    let word = utf8_encode(&self.typed);
                    let _ = self.commit_word(&word, false);
                }
                self.commit.push(' ');
                self.context.push(' ');
            }
            if !self.typed.is_empty() {
                self.commit_typed();
            }
            if self.t9_steps.is_empty() {
                self.load_model();
            }
            if (b'2' as u32..=b'9' as u32).contains(&c) {
                self.t9_steps.push(T9Step {
                    digit: c as u8,
                    literal: 0,
                    upper: (k.mods & (modifier::SHIFT | modifier::LOCK)) != 0,
                });
            } else if is_letter(c) {
                self.t9_steps.push(T9Step {
                    digit: t9_digit(c),
                    literal: lower_case(c),
                    upper: c != lower_case(c),
                });
            } else {
                self.t9_steps.push(T9Step {
                    digit: 0,
                    literal: b'\'' as u32,
                    upper: false,
                });
            }
            self.t9_decode_now();
            return true;
        }

        if is_letter(c) || (ascii_apostrophe(c) == b'\'' as u32 && !self.typed.is_empty()) {
            if self.t9_composing() {
                self.commit_t9_decision();
            }
            if phantom && ascii_apostrophe(c) != b'\'' as u32 {
                if !self.typed.is_empty() {
                    let word = utf8_encode(&self.typed);
                    let _ = self.commit_word(&word, false);
                }
                self.commit.push(' ');
                self.context.push(' ');
            }
            if self.typed.is_empty() {
                self.load_model();
            }
            self.typed.push(c);
            let (x, y) = if k.x >= 0 {
                (k.x, k.y)
            } else {
                self.prox.key_center(lower_case(ascii_apostrophe(c)))
            };
            self.xs.push(x);
            self.ys.push(y);
            self.typed_changed();
            return true;
        }

        if k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER || k.sym == keysym::TAB {
            if self.t9_composing() {
                self.commit_t9_decision();
            } else if !self.typed.is_empty() {
                let dec = self.decision();
                let _ = self.commit_word(&dec, false);
            }
            self.context
                .push(if k.sym == keysym::TAB { '\t' } else { '\n' });
            self.changed();
            return false;
        }

        if c != 0 && is_separator(c) {
            let now = Instant::now();
            let last_space = std::mem::replace(
                &mut self.last_space,
                if c == b' ' as u32 { Some(now) } else { None },
            );
            // Two spaces after a word (or a space after a picked one): ". ", double-space period.
            let rapid_double_space =
                last_space.is_some_and(|prev| now.saturating_duration_since(prev) < DOUBLE_SPACE);
            if c == b' ' as u32
                && self.double_space_period
                && !self.composing_now()
                && (after_pick || rapid_double_space)
                && self.space_ends_sentence()
            {
                self.context.pop();
                self.edit.delete_before = 1;
                self.commit.push_str(". ");
                self.context.push_str(". ");
                self.last_space = None;
                self.changed();
                return true;
            }
            let quote_space = phantom
                && c == b'"' as u32
                && !inside_quote_or_after_digit(&format!(
                    "{}{}",
                    self.context,
                    self.current_preedit_text()
                ));
            let sep_str = utf8_encode_cp(c);
            if after_pick && joins_word(c) && self.context.ends_with(' ') {
                self.context.pop();
                self.edit.delete_before = 1;
            } else if self.t9_composing() {
                self.commit_t9_decision();
            } else if !self.typed.is_empty() {
                let typed_copy = self.typed.clone();
                let xs_copy = self.xs.clone();
                let ys_copy = self.ys.clone();
                let committed = self.decision();
                let undo = self.commit_word(&committed, false);
                if committed != utf8_encode(&typed_copy) {
                    self.last_correction = Some(Correction {
                        typed: typed_copy,
                        xs: xs_copy,
                        ys: ys_copy,
                        committed,
                        undo,
                        separator: sep_str.clone(),
                    });
                }
            }
            if quote_space {
                self.commit.push(' ');
                self.context.push(' ');
            }
            self.commit.push_str(&sep_str);
            self.context.push_str(&sep_str);
            if self.edit.delete_before != 0 {
                self.commit.push(' ');
                self.context.push(' ');
            }
            self.phantom_space =
                phantom && (keeps_phantom_space(c) || (c == b'"' as u32 && !quote_space));
            self.changed();
            return true;
        }

        // Digits, symbols, and cursor keys: keep word as typed; restore phantom space before digit/symbol.
        if self.t9_composing() {
            self.commit_t9_decision();
        } else {
            self.commit_typed();
        }
        if phantom && c != 0 && space_before_after_revert(c) {
            self.commit.push(' ');
            self.context.push(' ');
        }
        if c != 0 {
            self.context.push_str(&utf8_encode_cp(c));
        }
        self.changed();
        false
    }

    fn settle(&mut self) -> bool {
        if !self.decode_pending {
            return false;
        }
        if self.t9_composing() {
            self.decode_pending = false;
            self.t9_dispatch_lm();
            return true;
        }
        self.decode_typed();
        true
    }

    fn move_cursor(&mut self, chars: i32) {
        if self.t9_composing() {
            if chars >= 0 && (chars as usize) < self.t9_preedit.chars().count() {
                self.reset_word();
                self.changed();
            }
            return;
        }
        if !self.typed.is_empty() {
            let clamped = (chars.max(0) as usize).min(self.typed.len());
            self.tail = self.typed.len() - clamped;
        }
    }

    fn take_commit(&mut self) -> String {
        std::mem::take(&mut self.commit)
    }

    fn take_edit(&mut self) -> Edit {
        std::mem::take(&mut self.edit)
    }

    fn preedit(&mut self) -> Preedit {
        if self.t9_composing() {
            self.take_ranking();
            if self.t9_preedit.is_empty() {
                return Preedit::default();
            }
            let len = self.t9_preedit.len() as i32;
            return Preedit {
                segments: vec![Segment::new(self.t9_preedit.clone(), true, false)],
                cursor: len,
            };
        }
        if self.typed.is_empty() {
            return Preedit::default();
        }
        let text = utf8_encode(&self.typed);
        let head_len = utf8_encode(&self.typed[..self.typed.len() - self.tail]).len() as i32;
        Preedit {
            segments: vec![Segment::new(text, true, false)],
            cursor: head_len,
        }
    }

    fn composing(&mut self) -> bool {
        self.composing_now()
    }

    fn flush(&mut self) {
        if self.t9_composing() {
            self.commit_t9_decision();
        } else {
            self.commit_typed();
        }
    }

    fn clear(&mut self) {
        self.reset_word();
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        if max <= 0 {
            return Vec::new();
        }
        self.list()
            .into_iter()
            .take(max as usize)
            .map(Candidate::new)
            .collect()
    }

    fn candidate_at(&mut self, index: i32) -> Option<Candidate> {
        if index < 0 {
            return None;
        }
        self.list().get(index as usize).cloned().map(Candidate::new)
    }

    fn highlighted(&mut self) -> i32 {
        if self.shown_correction {
            0
        } else {
            -1
        }
    }

    fn select_at(&mut self, index: i32) {
        if self.field == Field::Password || index < 0 {
            return;
        }
        let Some(w) = self.shown.get(index as usize).cloned() else {
            return;
        };
        if self.shown_composing && !self.composing_now() {
            return;
        }
        let cur_gen = self
            .shared
            .mutex
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .gen;
        if self.t9_composing() && self.shown_gen != cur_gen {
            return;
        }
        if self.domains {
            if !self.composing_now() {
                let suffix = self.after_at().to_owned();
                self.edit.delete_before = suffix.chars().count() as i32;
                let new_len = self.context.len().saturating_sub(suffix.len());
                self.context.truncate(new_len);
            }
            self.reset_word();
            self.commit.push_str(&w);
            self.context.push_str(&w);
            self.changed();
            return;
        }
        let _ = self.commit_word(&w, true);
        if self.after.starts_with(' ') {
            self.after.remove(0);
            self.edit.cursor = 1;
        } else {
            self.commit.push(' ');
        }
        self.context.push(' ');
        self.after_pick = true;
        self.changed();
    }

    fn latin(&mut self) -> bool {
        false
    }
    fn set_latin(&mut self, _on: bool) {}
    fn shift_tap_switches(&mut self, _sym: u32) -> bool {
        false
    }
    fn alternate(&mut self) -> bool {
        false
    }
    fn set_alternate(&mut self, _on: bool) {}

    fn set_field(&mut self, field: Field) {
        self.field = field;
        self.reset_word();
        if field == Field::Password {
            self.context.clear();
            self.after.clear();
            self.selection = false;
        }
        self.changed();
    }

    fn set_keys(&mut self, keys: Keys, _landscape: bool) {
        self.keys_mode = keys;
    }

    fn apply_settings(&mut self, s: &Settings, learning: bool) {
        self.learning = learning;
        self.autocorrect = s.autocorrect;
        self.double_space_period = s.double_space_period;
        if s.english_words != self.personal_words {
            self.personal_words = s.english_words.clone();
            self.personal.rebuild(&self.personal_words);
        }
    }

    fn set_layout(&mut self, layout: &Layout) {
        self.layout = layout.clone();
        self.prox.set_layout(layout);
    }

    fn set_recent_context(&mut self, recent: Option<Arc<RecentContext>>, scope: &str) {
        let same_ptr = match (&self.recent, &recent) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        if same_ptr && self.recent_scope == scope {
            return;
        }
        let switched_app =
            !self.recent_scope.is_empty() && !scope.is_empty() && self.recent_scope != scope;
        self.recent = recent;
        self.recent_scope = scope.to_owned();

        self.strip.clear();
        self.shown.clear();
        self.shown_correction = false;
        self.shown_composing = false;
        self.correction = false;
        self.model_strip = false;
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.rank_pending = false;
            st.rank_wanted = None;
            st.ranked_gen = None;
            st.next.clear();
            st.next_wanted = None;
            st.next_gen = None;
        }
        if self.t9_composing() {
            self.t9_decode_now();
            self.t9_dispatch_lm();
        } else if !self.typed.is_empty() {
            self.changed();
            self.decode_typed();
        } else {
            if switched_app {
                self.context.clear();
                self.after.clear();
                self.selection = false;
                self.last_correction = None;
                self.phantom_space = false;
                self.after_pick = false;
            }
            self.changed();
        }
    }

    fn set_context(&mut self, before: &str, after: &str, selection: bool) {
        self.sync_context(before, after, selection);
        if !self.selection && self.reopen(0) {
            self.decode_typed();
        }
    }

    fn sync_context(&mut self, before: &str, after: &str, selection: bool) {
        self.reset_word();
        if self.field == Field::Password {
            self.context.clear();
            self.after.clear();
            self.selection = false;
        } else {
            self.context = RecentContext::utf8_tail(before, CONTEXT_CHARS);
            self.after = after.to_owned();
            self.selection = selection;
        }
        self.changed();
    }

    fn save(&mut self) {
        if !self.paths.user_dir.is_empty() {
            let _ = self.history.save();
        }
    }

    fn trim(&mut self) {
        if let Ok(mut guard) = self.shared.model_mutex.try_lock() {
            if let Some(ref mut lm) = *guard {
                lm.trim();
            }
        }
    }

    fn forget(&mut self) {
        if !self.paths.user_dir.is_empty() {
            self.history.forget();
        }
        self.context.clear();
        self.after.clear();
        self.selection = false;
        self.reset_word();
        self.changed();
    }

    fn forget_error(&self) -> String {
        self.history.forget_error().to_owned()
    }
}

/// Factory function creating a boxed [`Engine`] for English.
pub fn make_english(paths: EnglishPaths, ready: Option<ReadyCallback>) -> Box<dyn Engine> {
    Box::new(EnglishEngine::new(paths, ready))
}
