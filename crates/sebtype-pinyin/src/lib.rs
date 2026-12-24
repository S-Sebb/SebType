//! SebType Chinese Pinyin input engine and neural language-model wrapper crate.
//!
//! Provides:
//! - [`dict::PinyinDict`]: zero-copy memory-mapped `zh.dict` (`SBZH` v1) binary lexicon reader.
//! - [`lattice::PinyinLattice`]: full-keyboard and 9-key (T9) syllable parser, fuzzy/typo matcher,
//!   word lattice builder, and Viterbi + A* N-best decoder.
//! - [`store::UserStore`]: crash-safe learning store, My words / user words, and CRDT sync merge.
//! - [`engine::PinyinEngine`]: base interactive Pinyin [`sebtype_core::Engine`].
//! - [`chinese::Chinese`]: asynchronous `ZhLm` reranking, typo recovery, and next-word wrapper.

pub mod chinese;
pub mod dict;
pub mod engine;
pub mod lattice;
pub mod store;

pub use crate::chinese::{
    with_chinese_model, Chinese, ChineseModelPaths, ChineseRankDump, DumpFixCandidate,
    DumpGenCandidate, DumpRimeCandidate,
};
pub use crate::dict::{
    crc32, initial_id_of, is_han, letter_to_nine_key, pack_abbr_key, posting_reading_penalty,
    posting_word_id, to_nine_key_digits, LatinMatch, PinyinDict, SylEntry, TRIE_LEAF_BIT,
};
pub use crate::engine::{make_pinyin, make_pinyin_from_dict, PinyinEngine, PinyinPaths};
pub use crate::lattice::{
    DecodedCandidate, LockedSyllable, NineKeyDecodeResult, NineKeySidebarEntry, PinyinLattice,
};
pub use crate::store::{ForgottenState, LearnedEntry, StoreClock, UserMatch, UserStore};
