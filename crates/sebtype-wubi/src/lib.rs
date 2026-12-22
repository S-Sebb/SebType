// SebType core: 中文 Wubi 86 engine crate (`wb86.dict`, `WubiStore`, `WubiEngine`).
// Zero external dependencies. Apache-2.0, SebType.

pub mod dict;
pub mod engine;
mod mmap;
pub mod store;

pub use crate::dict::{
    code_length, crc32, is_all_han, is_han, is_valid_wubi_code, is_valid_wubi_pattern, pack_code,
    unpack_code, LookupMatch, ReverseCode, WubiDict, FLAG_PHRASE, FLAG_SINGLE_CHAR, FLAG_SYMBOL,
};
pub use crate::engine::{make_wubi, LmScorer, WubiEngine, WubiPaths};
pub use crate::store::{ForgottenState, LearnedEntry, StoreClock, UserMatch, WubiStore};
