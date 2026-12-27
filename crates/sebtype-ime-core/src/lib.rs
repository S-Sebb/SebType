//! Pure-Rust Android IME logic (#923 Phase 4A):
//!
//! - [`layout`]: SebType JSON keyboard layout parser, cell/keycap geometry, and touch hit-testing
//! - [`field_kind`]: Android `InputType` / `EditorInfo` bitmask classification
//! - [`keys`]: `EngineText` shadow buffer and `Keys` generation/replay sequence tracker
//! - [`waiting_keys`]: Serial input queue state machine, language/shift rules, and 9-key multi-tap
//! - [`emoji`]: `emoji.txt` parser, English word→emoji lookup index, multilingual search, and recents
//! - [`text_rules`]: Auto-capitalisation (`should_capitalise`) and abbreviation/ellipsis detection
//!
//! Zero external crate dependencies so it compiles and tests fast on Linux, Windows, and Android.

#![forbid(unsafe_code)]

pub mod emoji;
pub mod field_kind;
pub mod json;
pub mod keys;
pub mod layout;
pub mod text_rules;
mod unicode_tables;
pub mod waiting_keys;
