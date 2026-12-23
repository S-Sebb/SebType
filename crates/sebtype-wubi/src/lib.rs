//! SebType Wubi 86 (五笔86) input engine crate.
//!
//! Provides a zero-copy memory-mapped `wb86.dict` reader ([`WubiDict`]), a crash-safe
//! learning and CRDT sync store ([`WubiStore`]), and the [`WubiEngine`] implementation
//! with `z`-key wildcard lookup, optional Pinyin fallback (混输), and optional LM tie-breaking.

pub mod dict;
pub mod engine;
pub mod store;

pub use crate::dict::{
    code_length, crc32, is_all_han, is_han, is_valid_wubi_code, is_valid_wubi_pattern, pack_code,
    unpack_code, LookupMatch, ReverseCode, WubiDict, FLAG_PHRASE, FLAG_SINGLE_CHAR, FLAG_SYMBOL,
};
pub use crate::engine::{make_wubi, LmScorer, WubiEngine, WubiPaths};
pub use crate::store::{ForgottenState, LearnedEntry, StoreClock, UserMatch, WubiStore};
