//! SebType Japanese Kana-Kanji engine and neural LM wrapper crate (`ja.dict`, `RomajiBuffer`,
//! `JaStore`, `JaLattice`, `JapaneseEngine`, `with_japanese_model`). Zero external dependencies.
//! Apache-2.0, SebType.

pub mod dict;
pub mod engine;
pub mod lattice;
pub mod model;
pub mod romaji;
pub mod store;

pub use crate::dict::{
    append_utf8, char_to_kana_id, crc32, crc32_update, encode_reading, has_kana_text,
    hiragana_to_katakana, is_hiragana, is_kanji, is_katakana, is_katakana_text,
    katakana_to_hiragana, next_codepoint, to_full_width_ascii, to_half_width_ascii,
    to_half_width_katakana, utf8_byte_offset, utf8_char_count, utf8_codepoints, BigrTarget,
    BigramSlice, JaDict, JaEntry, Postings, RcorView, RomaRuleView, SufxView, SymbView,
    UserPosInfo, CONN_INVALID_BYTE, CONN_INVALID_COST, JA_DICT_VERSION, SURF_EQ_KATAKANA,
    SURF_EQ_READING, SURF_OFF_MASK, TRIE_LEAF_BIT,
};
pub use crate::engine::{
    make_japanese, JapaneseEngine, JapanesePaths, ModelBridge, RankedConversion,
};
pub use crate::lattice::{BunsetsuSegment, ConversionResult, JaCandidate, JaLattice, PrevContext};
pub use crate::model::{
    with_japanese_model, DumpActiveFn, JapaneseModel, JapaneseModelBase, JapaneseModelPaths,
    JapaneseRankBaseCandidate, JapaneseRankDump, JapaneseRankGenCandidate, OnDumpFn, ReadyCallback,
};
pub use crate::romaji::{
    InputMode, RomajiAtom, RomajiBuffer, RomajiMatch, RomajiSnapshot, RomajiTable,
};
pub use crate::store::{
    JaForgottenState, JaLearnedEntry, JaNextMatch, JaStore, JaUserMatch, JaUserWord,
    LearnUndoRecord, MozcProtoDict, StoreClock, TransitionUndoRecord, POS_NOUN, POS_NO_POS,
    POS_PROPER_NOUN, POS_SUPPRESSION_WORD,
};
