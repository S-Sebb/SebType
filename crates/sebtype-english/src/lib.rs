// SebType core: English engine crate (`en_US.dict`, spatial/T9 decoder, learning store, and EnglishEngine).
// Zero external dependencies. Apache-2.0, SebType.

pub mod decoder;
pub mod dict;
pub mod engine;
mod mmap;
pub mod store;
pub mod unicode;

pub use crate::decoder::{
    damerau_levenshtein, normalized_score, suggest_en_dict, suggest_memory_trie, t9_digit,
    t9_letters, t9_step_count, t9_step_matches, t9_suggest_en_dict, t9_suggest_memory_trie,
    CandidateKind, ContextBoostCallback, DecoderWord, FreqCallback, ProximityMap, T9Candidate,
    T9Step, TapInfo, MAX_RESULTS, SCORE_SCALE, WHITELIST_SCORE,
};
pub use crate::dict::{
    EnDict, Lexicon, MemoryTrie, NodeView, ShortcutTarget, WordInfo, MAX_WORD_LENGTH, NO_OFFSET,
};
pub use crate::engine::{default_layout, make_english, EnglishEngine, EnglishPaths, ReadyCallback};
pub use crate::store::{
    EnHistoryStore, EnPersonalStore, LegacyWord, NgramContext, PredictedWord,
};
pub use crate::unicode::{
    append_utf8, base_ascii_letter, has_camel_transition, has_internal_upper_latin,
    is_latin_letter, is_lower_latin, is_unicode_letter, is_unicode_mark, is_unicode_number,
    is_upper_latin, to_base_lower, to_lower_latin, to_upper_latin, utf8_decode, utf8_encode,
    utf8_encode_cp,
};
