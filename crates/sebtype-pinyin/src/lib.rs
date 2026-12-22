// SebType core: 中文 Pinyin engine & Chinese LM wrapper crate (`zh.dict`, `PinyinLattice`, `UserStore`,
// `PinyinEngine`, `Chinese` / `with_chinese_model`). Zero external dependencies. Apache-2.0, SebType.

pub mod chinese;
pub mod dict;
pub mod engine;
pub mod lattice;
mod mmap;
pub mod store;

pub use crate::chinese::{
    with_chinese_model, Chinese, ChineseModelPaths, ChineseRankDump, DumpFixCandidate,
    DumpGenCandidate, DumpRimeCandidate,
};
pub use crate::dict::{
    crc32, initial_id_of, is_han, letter_to_nine_key, pack_abbr_key, posting_reading_penalty,
    posting_word_id, to_nine_key_digits, LatinMatch, PinyinDict, SylEntry, TRIE_LEAF_BIT,
};
pub use crate::engine::{make_pinyin, PinyinEngine, PinyinPaths};
pub use crate::lattice::{
    DecodedCandidate, LockedSyllable, NineKeyDecodeResult, NineKeySidebarEntry, PinyinLattice,
};
pub use crate::store::{ForgottenState, LearnedEntry, StoreClock, UserMatch, UserStore};
