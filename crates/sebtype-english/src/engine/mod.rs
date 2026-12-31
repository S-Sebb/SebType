//! English input engine combining spatial/T9 lexicon decoding, user history learning, and
//! asynchronous neural language model reranking and next-word prediction. Apache-2.0, SebType.

mod async_lm;
mod commit;
mod decoder;
mod t9;
pub(crate) mod text;

use std::collections::{BTreeMap, HashMap};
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
    ascii_apostrophe, inside_quote_or_after_digit, inside_single_quote, is_dot_abbrev_word,
    is_letter, is_separator, joins_after_joined_punct, joins_word, keeps_phantom_space, key_char,
    lower_case, lower_case_word, space_before_after_revert,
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

/// Maximum number of host surrounding-text echoes suppressed per mutation/boundary when a word is
/// adjacent to the cursor (initial echo + at most 1 duplicate callback such as `commitText` +
/// `finishComposingText`).
const MAX_BOUNDED_ECHOES: u8 = 2;

/// Expected host surrounding-text echo state used to distinguish our own post-commit/post-edit
/// and post-sync/post-clear echoes from genuine user cursor moves.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingEcho {
    Mutation {
        before: String,
        alt_before: Option<String>,
        after: String,
        selection: bool,
        allow_prefix: bool,
        remaining: u8,
    },
    NoReopen {
        before: String,
        before_with_preedit: Option<String>,
        after: String,
        selection: bool,
        allow_prefix: bool,
        remaining: u8,
    },
}

/// Minimum byte length for matching a host-truncated surrounding-text tail (e.g. Windows TSF
/// 256 UTF-16 cap or Wayland/GTK 64–128 B window) against our longer tracked context.
const MIN_TRUNCATED_ECHO_BYTES: usize = 32;

fn echo_before_matches(tail_before: &str, expected: &str, allow_prefix: bool) -> bool {
    tail_before == expected
        || (allow_prefix && !expected.is_empty() && tail_before.ends_with(expected))
        || (tail_before.len() >= MIN_TRUNCATED_ECHO_BYTES
            && tail_before.len() < expected.len()
            && expected.ends_with(tail_before))
}

fn is_truncated_echo(tail_before: &str, expected: &str) -> bool {
    tail_before.len() >= MIN_TRUNCATED_ECHO_BYTES
        && tail_before.len() < expected.len()
        && expected.ends_with(tail_before)
}

/// Extracts only the isolated `@...` suffix of the trailing non-whitespace token in `Field::Plain`
/// so email-domain suggestions survive host surrounding-text refreshes without storing arbitrary
/// plain-field tokens.
fn plain_email_domain_tail(before: &str) -> String {
    let start = before.rfind([' ', '\t', '\n', '\r']).map_or(0, |i| i + 1);
    let token = &before[start..];
    match token.rfind('@') {
        Some(at) => RecentContext::utf8_tail(&token[at..], CONTEXT_CHARS),
        None => String::new(),
    }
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
    session_suppressed: HashMap<String, u32>,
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
    after_join_punct: Option<u32>,
    last_correction: Option<Correction>,
    last_double_space_period: bool,
    phantom_space: bool,
    resumed: bool,
    tail: usize,
    after: String,
    selection: bool,
    context_synced: bool,
    pending_echo: Option<PendingEcho>,
    pending_passthrough_before: Option<String>,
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
            session_suppressed: HashMap::new(),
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
            after_join_punct: None,
            last_correction: None,
            last_double_space_period: false,
            phantom_space: false,
            resumed: false,
            tail: 0,
            after: String::new(),
            selection: false,
            context_synced: false,
            pending_echo: None,
            pending_passthrough_before: None,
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

    fn arm_mutation_echo(&mut self, alt_before: Option<String>) {
        self.pending_echo = Some(PendingEcho::Mutation {
            before: RecentContext::utf8_tail(&self.context, CONTEXT_CHARS),
            alt_before,
            after: self.after.clone(),
            selection: self.selection,
            allow_prefix: !self.context_synced,
            remaining: MAX_BOUNDED_ECHOES,
        });
    }

    fn has_word_at_cursor(&self) -> bool {
        if self.selection {
            return false;
        }
        self.context
            .chars()
            .next_back()
            .is_some_and(|ch| is_letter(ch as u32) || ascii_apostrophe(ch as u32) == b'\'' as u32)
            || self
                .after
                .chars()
                .next()
                .is_some_and(|ch| is_letter(ch as u32))
    }

    fn apply_sync_context(&mut self, before: &str, after: &str, selection: bool) {
        self.reset_word();
        if self.field == Field::Plain {
            self.context = if selection {
                String::new()
            } else {
                plain_email_domain_tail(before)
            };
            self.after.clear();
            self.selection = false;
            self.context_synced = false;
        } else if self.field != Field::Text {
            self.context.clear();
            self.after.clear();
            self.selection = false;
            self.context_synced = false;
        } else {
            self.context = RecentContext::utf8_tail(before, CONTEXT_CHARS);
            self.after = after.to_owned();
            self.selection = selection;
            self.context_synced = true;
        }
        self.changed();
    }

    fn strips_edge_apostrophe(&self, cand: &str) -> bool {
        (self.typed_starts_with_apostrophe()
            && !cand.starts_with('\'')
            && !cand.starts_with('\u{2019}'))
            || (self.typed_ends_with_apostrophe()
                && !cand.ends_with('\'')
                && !cand.ends_with('\u{2019}'))
    }

    fn dot_abbrev_decision(&mut self) -> String {
        let typed_str = utf8_encode(&self.typed);
        if self.typed.is_empty() {
            return typed_str;
        }
        if self.typed.len() == 1 && is_letter(self.typed[0]) {
            return typed_str;
        }
        let lower = lower_case_word(&typed_str);
        if !is_dot_abbrev_word(&lower) {
            return self.qwerty_decision();
        }
        // Known multi-letter dot-abbreviation stem (`mr.`, `dr.`, `mrs.`, `Ph.`, `ie.`, `eg.`):
        // allow simple capitalization (`mr.` -> `Mr.`), but reject spelling rewrites (`ie.` -> `is.`)
        // or casing rewrites of an already-capitalized stem (`Ph.` -> `pH.`).
        let dec = self.qwerty_decision();
        if lower_case_word(&dec) != lower
            || (self.typed[0] != lower_case(self.typed[0]) && dec != typed_str)
        {
            typed_str
        } else {
            dec
        }
    }

    fn qwerty_decision(&mut self) -> String {
        let dec = self.decision();
        if self.strips_edge_apostrophe(&dec) {
            return utf8_encode(&self.typed);
        }
        dec
    }

    fn guarded_list(&mut self) -> Vec<String> {
        let mut out = self.list();
        if !self.t9_composing()
            && self.shown_correction
            && self
                .shown
                .first()
                .is_some_and(|w| self.strips_edge_apostrophe(w))
        {
            self.shown_correction = false;
            let typed = utf8_encode(&self.typed);
            if let Some(pos) = self.shown.iter().position(|w| w == &typed) {
                let w = self.shown.remove(pos);
                self.shown.insert(0, w);
            } else {
                self.shown.insert(0, typed);
            }
            out = self.shown.clone();
        }
        out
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
        let double_space_revert = std::mem::take(&mut self.last_double_space_period);
        let phantom = std::mem::take(&mut self.phantom_space);
        let prev_space = self.last_space.take();
        self.pending_passthrough_before = None;
        if matches!(self.pending_echo, Some(PendingEcho::NoReopen { .. })) {
            self.pending_echo = None;
        }

        if (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) != 0 {
            self.commit_typed();
            return false;
        }
        if self.field != Field::Text {
            if self.field == Field::Plain {
                if k.sym == keysym::BACK_SPACE {
                    self.drop_last_char();
                } else if matches!(k.sym, keysym::RETURN | keysym::KP_ENTER | keysym::TAB)
                    || matches!(c, 0x20 | 0x09 | 0x0a | 0x0d)
                {
                    self.context.clear();
                } else if c != 0 {
                    self.context.push_str(&utf8_encode_cp(c));
                }
            }
            self.changed();
            return false;
        }

        let after_pick = std::mem::take(&mut self.after_pick);
        let join_punct = self.after_join_punct.take();
        self.leave_tail();
        let t9 = self.t9_active();

        if k.sym == keysym::BACK_SPACE {
            if let Some(corr) = correction {
                return self.revert(corr);
            }
            if double_space_revert && self.context.ends_with(". ") {
                self.context.truncate(self.context.len() - 2);
                self.context.push(' ');
                self.edit.delete_before = 2;
                self.commit.push(' ');
                self.changed();
                return true;
            }
            if self.t9_composing() {
                self.t9_steps.pop();
                if self.t9_steps.is_empty() {
                    self.reset_word();
                    self.pending_echo = None;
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
                self.pending_echo = None;
                self.changed();
                return false;
            }
            self.typed.pop();
            self.xs.pop();
            self.ys.pop();
            if self.typed.is_empty() {
                self.pending_echo = None;
            }
            self.typed_changed();
            return true;
        }

        if after_pick
            && !self.composing_now()
            && ascii_apostrophe(c) == b'\'' as u32
            && self.context.ends_with(' ')
            && inside_single_quote(&self.context[..self.context.len() - 1])
        {
            let sep_str = utf8_encode_cp(c);
            self.context.pop();
            self.edit.delete_before = 1;
            self.commit.push_str(&sep_str);
            self.context.push_str(&sep_str);
            self.commit.push(' ');
            self.context.push(' ');
            self.after_join_punct = Some(ascii_apostrophe(c));
            self.changed();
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

        let is_apos = ascii_apostrophe(c) == b'\'' as u32;
        let lead_apos_digit = !t9
            && (b'0' as u32..=b'9' as u32).contains(&c)
            && self.typed_starts_with_apostrophe()
            && self.typed[1..]
                .iter()
                .all(|&cp| (b'0' as u32..=b'9' as u32).contains(&cp));
        if is_letter(c) || (is_apos && (!self.typed.is_empty() || !t9)) || lead_apos_digit {
            if self.t9_composing() {
                self.commit_t9_decision();
            }
            if phantom && !is_apos {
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
            let sep = if k.sym == keysym::TAB { "\t" } else { "\n" };
            let mut committed_any = false;
            if self.t9_composing() {
                self.commit_t9_decision();
                committed_any = true;
            } else if !self.typed.is_empty() {
                let typed_copy = self.typed.clone();
                let xs_copy = self.xs.clone();
                let ys_copy = self.ys.clone();
                let committed = self.qwerty_decision();
                let undo = self.commit_word(&committed, false);
                committed_any = true;
                if committed != utf8_encode(&typed_copy) {
                    self.last_correction = Some(Correction {
                        typed: typed_copy,
                        xs: xs_copy,
                        ys: ys_copy,
                        committed,
                        undo,
                        separator: sep.to_owned(),
                    });
                }
            }
            if committed_any {
                self.pending_passthrough_before =
                    Some(RecentContext::utf8_tail(&self.context, CONTEXT_CHARS));
            } else {
                self.pending_echo = None;
            }
            self.context.push_str(sep);
            self.changed();
            return false;
        }

        if c != 0 && is_separator(c) {
            let now = Instant::now();
            // Collapse an extra Space right after `select` + `joins_word` punctuation
            // (e.g. `hello, ` + Space -> `hello, `, `Dr. ` + Space -> `Dr. `).
            if c == b' ' as u32
                && join_punct.is_some()
                && !self.composing_now()
                && self.context.ends_with(' ')
            {
                self.changed();
                return true;
            }
            // Two spaces after a word (or a space after a picked one): ". ", double-space period.
            let rapid_double_space =
                prev_space.is_some_and(|prev| now.saturating_duration_since(prev) < DOUBLE_SPACE);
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
                self.last_double_space_period = true;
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
            let joins_after_pick = after_pick
                && joins_word(c)
                && (c != b'"' as u32
                    || inside_quote_or_after_digit(&self.context[..self.context.len() - 1]));
            let joined = !self.composing_now()
                && self.context.ends_with(' ')
                && (joins_after_pick
                    || join_punct.is_some_and(|prev_p| joins_after_joined_punct(prev_p, c)));
            if joined {
                self.context.pop();
                self.edit.delete_before = 1;
            } else if self.t9_composing() {
                self.commit_t9_decision();
            } else if !self.typed.is_empty() {
                let typed_copy = self.typed.clone();
                let xs_copy = self.xs.clone();
                let ys_copy = self.ys.clone();
                let committed = if c == b'.' as u32 {
                    self.dot_abbrev_decision()
                } else {
                    self.qwerty_decision()
                };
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
            if joined {
                self.commit.push(' ');
                self.context.push(' ');
                self.after_join_punct = Some(c);
            }
            if c == b' ' as u32 {
                self.last_space = Some(now);
            }
            self.phantom_space =
                phantom && (keeps_phantom_space(c) || (c == b'"' as u32 && !quote_space));
            self.changed();
            return true;
        }

        // Digits, symbols, and cursor keys: keep word as typed; restore phantom space before digit/symbol.
        let was_composing = self.composing_now();
        if self.t9_composing() {
            self.commit_t9_decision();
        } else {
            self.commit_typed_with_next(c);
        }
        if phantom && c != 0 && space_before_after_revert(c) {
            self.commit.push(' ');
            self.context.push(' ');
        }
        if c != 0 {
            if !self.commit.is_empty() {
                self.pending_passthrough_before =
                    Some(RecentContext::utf8_tail(&self.context, CONTEXT_CHARS));
            } else if !was_composing {
                self.pending_echo = None;
            }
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
        let out = std::mem::take(&mut self.commit);
        let alt_before = self.pending_passthrough_before.take();
        if !out.is_empty() && self.field == Field::Text {
            self.arm_mutation_echo(alt_before);
        }
        out
    }

    fn take_edit(&mut self) -> Edit {
        let out = std::mem::take(&mut self.edit);
        if !out.is_empty() && self.field == Field::Text {
            let alt_before = match &self.pending_echo {
                Some(PendingEcho::Mutation { alt_before, .. }) => alt_before.clone(),
                _ => None,
            };
            self.arm_mutation_echo(alt_before);
        }
        out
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
        if self.field == Field::Text && !self.context.is_empty() {
            self.pending_echo = Some(PendingEcho::NoReopen {
                before: RecentContext::utf8_tail(&self.context, CONTEXT_CHARS),
                before_with_preedit: None,
                after: self.after.clone(),
                selection: self.selection,
                allow_prefix: !self.context_synced,
                remaining: MAX_BOUNDED_ECHOES,
            });
        }
    }

    fn clear(&mut self) {
        let preedit = self.current_preedit_text();
        let before = RecentContext::utf8_tail(&self.context, CONTEXT_CHARS);
        let before_with_preedit = (!preedit.is_empty()).then(|| {
            let mut combined = self.context.clone();
            combined.push_str(&preedit);
            RecentContext::utf8_tail(&combined, CONTEXT_CHARS)
        });
        let after = self.after.clone();
        let selection = self.selection;
        let allow_prefix = !self.context_synced;
        self.reset_word();
        if self.field == Field::Text && (!before.is_empty() || before_with_preedit.is_some()) {
            self.pending_echo = Some(PendingEcho::NoReopen {
                before,
                before_with_preedit,
                after,
                selection,
                allow_prefix,
                remaining: MAX_BOUNDED_ECHOES,
            });
        } else {
            self.pending_echo = None;
        }
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        if max <= 0 {
            return Vec::new();
        }
        self.guarded_list()
            .into_iter()
            .take(max as usize)
            .map(Candidate::new)
            .collect()
    }

    fn candidate_at(&mut self, index: i32) -> Option<Candidate> {
        if index < 0 {
            return None;
        }
        self.guarded_list()
            .get(index as usize)
            .cloned()
            .map(Candidate::new)
    }

    fn highlighted(&mut self) -> i32 {
        if !self.t9_composing()
            && self.shown_correction
            && self
                .shown
                .first()
                .is_some_and(|w| self.strips_edge_apostrophe(w))
        {
            return -1;
        }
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
        self.pending_echo = None;
        if self.domains {
            let suffix = self.after_at().to_owned();
            let commit_text = if self.composing_now()
                && !suffix.is_empty()
                && w.len() >= suffix.len()
                && w.is_char_boundary(suffix.len())
                && lower_case_word(&w[..suffix.len()]) == lower_case_word(&suffix)
            {
                w[suffix.len()..].to_owned()
            } else {
                if !suffix.is_empty() {
                    self.edit.delete_before = suffix.chars().count() as i32;
                    let new_len = self.context.len().saturating_sub(suffix.len());
                    self.context.truncate(new_len);
                }
                w
            };
            self.reset_word();
            self.commit.push_str(&commit_text);
            self.context.push_str(&commit_text);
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
        let prev_field = self.field;
        self.field = field;
        self.reset_word();
        self.pending_echo = None;
        if field != Field::Text || prev_field != Field::Text {
            self.context.clear();
            self.after.clear();
            self.selection = false;
            self.context_synced = false;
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
        self.session_suppressed.clear();
        self.last_space = None;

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
                self.context_synced = false;
                self.pending_echo = None;
                self.last_correction = None;
                self.last_double_space_period = false;
                self.phantom_space = false;
                self.after_pick = false;
                self.after_join_punct = None;
            }
            self.changed();
        }
    }

    fn set_context(&mut self, before: &str, after: &str, selection: bool) {
        if self.field != Field::Text {
            self.pending_echo = None;
            self.apply_sync_context(before, after, selection);
            return;
        }
        let tail_before = RecentContext::utf8_tail(before, CONTEXT_CHARS);
        if let Some(echo) = self.pending_echo.clone() {
            match echo {
                PendingEcho::Mutation {
                    before: exp_before,
                    alt_before,
                    after: exp_after,
                    selection: exp_sel,
                    allow_prefix,
                    remaining,
                } => {
                    if after == exp_after && selection == exp_sel {
                        if echo_before_matches(&tail_before, &exp_before, allow_prefix) {
                            if !is_truncated_echo(&tail_before, &exp_before) {
                                self.context = tail_before;
                            }
                            self.after = after.to_owned();
                            self.selection = selection;
                            self.context_synced = true;
                            // Keep armed while composing or when no word is adjacent to the cursor
                            // (preserving BackSpace undo/pick state across duplicate echoes). When
                            // idle at a word boundary, bound suppression so a later tap can reopen.
                            if self.composing_now() || !self.has_word_at_cursor() {
                                self.pending_echo = Some(PendingEcho::Mutation {
                                    before: RecentContext::utf8_tail(&self.context, CONTEXT_CHARS),
                                    alt_before: None,
                                    after: self.after.clone(),
                                    selection: self.selection,
                                    allow_prefix: false,
                                    remaining,
                                });
                            } else if remaining > 1 {
                                self.pending_echo = Some(PendingEcho::Mutation {
                                    before: RecentContext::utf8_tail(&self.context, CONTEXT_CHARS),
                                    alt_before: None,
                                    after: self.after.clone(),
                                    selection: self.selection,
                                    allow_prefix: false,
                                    remaining: remaining - 1,
                                });
                            } else {
                                self.pending_echo = None;
                            }
                            return;
                        }
                        if let Some(ref alt) = alt_before {
                            if echo_before_matches(&tail_before, alt, allow_prefix) {
                                return;
                            }
                        }
                    }
                }
                PendingEcho::NoReopen {
                    before: exp_before,
                    before_with_preedit,
                    after: exp_after,
                    selection: exp_sel,
                    allow_prefix,
                    remaining,
                } => {
                    if after == exp_after && selection == exp_sel {
                        let matched_before =
                            echo_before_matches(&tail_before, &exp_before, allow_prefix);
                        let matched_bwp = before_with_preedit.as_deref().is_some_and(|bwp| {
                            echo_before_matches(&tail_before, bwp, allow_prefix)
                        });
                        if matched_before || matched_bwp {
                            let synced_before =
                                if matched_before && is_truncated_echo(&tail_before, &exp_before) {
                                    exp_before
                                } else if matched_bwp
                                    && before_with_preedit
                                        .as_deref()
                                        .is_some_and(|bwp| is_truncated_echo(&tail_before, bwp))
                                {
                                    before_with_preedit.unwrap()
                                } else {
                                    tail_before
                                };
                            self.apply_sync_context(&synced_before, after, selection);
                            if remaining > 1 {
                                self.pending_echo = Some(PendingEcho::NoReopen {
                                    before: self.context.clone(),
                                    before_with_preedit: None,
                                    after: self.after.clone(),
                                    selection: self.selection,
                                    allow_prefix: false,
                                    remaining: remaining - 1,
                                });
                            } else {
                                self.pending_echo = None;
                            }
                            return;
                        }
                    }
                }
            }
        }
        self.pending_echo = None;
        self.apply_sync_context(before, after, selection);
        if !self.selection && self.reopen(0) {
            self.decode_typed();
        }
    }

    fn sync_context(&mut self, before: &str, after: &str, selection: bool) {
        let prev_no_reopen = if before.is_empty() && after.is_empty() && !selection {
            match self.pending_echo.take() {
                Some(PendingEcho::NoReopen {
                    before: prev_before,
                    before_with_preedit,
                    after: prev_after,
                    selection: prev_sel,
                    allow_prefix,
                    remaining,
                }) if prev_after.is_empty() && !prev_sel => Some((
                    before_with_preedit
                        .or_else(|| (!prev_before.is_empty()).then_some(prev_before)),
                    allow_prefix,
                    remaining,
                )),
                _ => None,
            }
        } else {
            None
        };
        self.apply_sync_context(before, after, selection);
        if self.field == Field::Text {
            let (before_with_preedit, allow_prefix, remaining) =
                prev_no_reopen.unwrap_or((None, false, MAX_BOUNDED_ECHOES));
            self.pending_echo = Some(PendingEcho::NoReopen {
                before: self.context.clone(),
                before_with_preedit,
                after: self.after.clone(),
                selection: self.selection,
                allow_prefix,
                remaining,
            });
        } else {
            self.pending_echo = None;
        }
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
        self.context_synced = false;
        self.pending_echo = None;
        self.session_suppressed.clear();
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
