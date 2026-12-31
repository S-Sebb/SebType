//! Japanese user learning store, My words, text dictionary importer, CRDT sync, and legacy Mozc
//! migration. Zero external dependencies. Apache-2.0, SebType.

mod bigrams;
mod learned;
mod my_words;
mod persist;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use sebtype_core::storage::{now_sec, EARLIEST_VALID_TIMESTAMP, MAX_FUTURE_SKEW_SECS};
pub use sebtype_core::storage::{ForgottenState as JaForgottenState, StoreClock};

use crate::dict::JaDict;

use self::bigrams::BigramVal;

pub const POS_NO_POS: u16 = 0;
pub const POS_NOUN: u16 = 1;
pub const POS_PROPER_NOUN: u16 = 4;
pub const POS_SUPPRESSION_WORD: u16 = 44;

const LOCK_NAME: &str = "ja_learned.lock";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JaLearnedEntry {
    pub reading: String,
    pub surface: String,
    pub commits: i32,
    pub last_time: i64,
    pub deleted: bool,
    /// In-memory monotonic sequence number for same-second recency tie-breaking (not persisted).
    pub seq: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JaUserWord {
    pub reading: String,
    pub surface: String,
    pub pos_type: u16,
    pub comment: String,
    /// True for `ja_my_words.tsv`, false for `ja_imported/*`.
    pub my_word: bool,
}

impl Default for JaUserWord {
    fn default() -> Self {
        Self {
            reading: String::new(),
            surface: String::new(),
            pos_type: POS_NOUN,
            comment: String::new(),
            my_word: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JaUserMatch {
    pub reading: String,
    pub surface: String,
    pub comment: String,
    pub pos_type: u16,
    pub commits: i32,
    pub last_time: i64,
    pub seq: u64,
    pub learned: bool,
    pub my_word: bool,
}

impl Default for JaUserMatch {
    fn default() -> Self {
        Self {
            reading: String::new(),
            surface: String::new(),
            comment: String::new(),
            pos_type: POS_NOUN,
            commits: 0,
            last_time: 0,
            seq: 0,
            learned: false,
            my_word: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JaNextMatch {
    pub surface: String,
    pub commits: i32,
    pub last_time: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MozcProtoDict {
    pub name: String,
    pub entries: Vec<JaUserWord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LearnUndoRecord {
    pub reading: String,
    pub surface: String,
    pub had_prev: bool,
    pub prev_entry: JaLearnedEntry,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransitionUndoRecord {
    pub prev_surface: String,
    pub next_surface: String,
}

/// Persistent Japanese learning store (learned unigrams, bigrams, My words, and imported dicts).
#[derive(Default)]
pub struct JaStore {
    user_dir: String,
    legacy_mozc_dir: String,
    clock: Option<StoreClock>,
    forget_error: String,
    migrated_half_width_space: Option<bool>,

    own: BTreeMap<(String, String), JaLearnedEntry>,
    own_dirty: bool,
    pending_rollback_keys: BTreeSet<(String, String)>,
    synced: BTreeMap<String, Vec<JaLearnedEntry>>,
    synced_by_reading: HashMap<String, Vec<(String, JaLearnedEntry)>>,
    user_words_by_reading: HashMap<String, Vec<JaUserWord>>,
    forgotten: JaForgottenState,
    wal_writes: i32,
    learn_seq: u64,
    dir_created: bool,

    bigrams: BTreeMap<String, BTreeMap<String, BigramVal>>,
    bigrams_dirty: bool,
    pending_bigram_keys: BTreeSet<(String, String)>,

    user_words: Vec<JaUserWord>,

    by_reading: HashMap<String, Vec<JaUserMatch>>,
    ordered_by_reading: BTreeMap<String, Vec<JaUserMatch>>,
    suppressed: BTreeSet<(String, String)>,
}

impl JaStore {
    pub const HEADER: &'static str = "# SebType ja_learned 1\n";
    pub const MOZC_LEARNED_HEADER: &'static str = "# SebType mozc_learned 1\n";
    pub const MAX_LEARNED: usize = 20_000;
    pub const MAX_BIGRAMS: usize = 10_000;
    pub const EARLIEST_TIME: i64 = EARLIEST_VALID_TIMESTAMP;
    pub const MAX_FUTURE_SKEW: i64 = MAX_FUTURE_SKEW_SECS;
    pub const COMPACT_THRESHOLD: i32 = 64;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn init(
        &mut self,
        user_dir: impl Into<String>,
        legacy_mozc_dir: impl Into<String>,
        _dict: Option<&JaDict>,
        clock: Option<StoreClock>,
    ) {
        self.user_dir = user_dir.into();
        self.legacy_mozc_dir = legacy_mozc_dir.into();
        self.clock = clock;
        self.migrated_half_width_space = None;
        if !self.user_dir.is_empty() {
            if !self.legacy_mozc_dir.is_empty() {
                self.migrate_from_legacy_mozc();
            }
            self.load_migrated_prefs();
        }
        self.reload();
    }

    pub fn forget_error(&self) -> &str {
        &self.forget_error
    }

    pub fn migrated_half_width_space(&self) -> Option<bool> {
        self.migrated_half_width_space
    }

    pub(super) fn now_sec(&self) -> i64 {
        now_sec(self.clock.as_ref())
    }
}
