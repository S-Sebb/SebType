// SebType core: shared types, settings, language switcher, paging, expanded grid, recent context,
// memory-mapped file I/O, persistence primitives, and OpenCC conversion.
// Zero external dependencies. Apache-2.0, SebType.

pub mod core;
pub mod engine;
pub mod expanded_grid;
pub mod keycap;
pub mod mmap;
pub mod not_ready;
pub mod opencc;
pub mod pager;
pub mod recent_context;
pub mod settings;
pub mod storage;
pub mod trace;
pub mod types;

pub use crate::core::{
    lang_id, lang_name, system_language, system_language_with, Chore, ChoreWork, Core,
    EngineFactory,
};
pub use crate::engine::{Engine, LIST_WAIT};
pub use crate::expanded_grid::{
    pack_expanded_grid, ExpandedGridCell, ExpandedGridLayout, ExpandedGridMetrics,
    ExpandedGridState, ExpandedKeyKind, ExpandedKeyResult, ExpandedPlacement, ExpandedRow,
    EXPANDED_FETCH_COUNT, EXPANDED_MAX_COLS, EXPANDED_ROWS,
};
pub use crate::mmap::MappedFile;
pub use crate::not_ready::{not_ready_icon, not_ready_notice, Readiness};
pub use crate::opencc::ConvTable;
pub use crate::recent_context::{default_clock, Clock, RecentContext, SessionMatch, TimePoint};
pub use crate::settings::{chinese_scheme_id, fuzzy, ChineseScheme, PersonalWord, Settings};
pub use crate::storage::{ForgottenState, ProfileLock, StoreClock};
pub use crate::types::{
    char_sym, is_modifier, keysym, modifier, types_text, Candidate, Edit, Field, Key, KeyRect,
    Keys, Lang, Layout, MenuItem, MenuItemKind, Page, Preedit, Segment,
};
