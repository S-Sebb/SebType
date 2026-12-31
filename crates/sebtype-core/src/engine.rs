// SebType core: what the core needs from an engine (Pinyin/Wubi for 中文, Japanese, English). Apache-2.0, SebType.

use std::sync::Arc;
use std::time::Duration;

use crate::pager;
use crate::recent_context::RecentContext;
use crate::settings::Settings;
use crate::types::{Candidate, Edit, Field, Key, Keys, Layout, Page, Preedit};

/// The longest a list waits for one `list_coming()` says is coming (#694, #711): past it, it shows what it has.
pub const LIST_WAIT: Duration = Duration::from_millis(300);

pub trait Engine: Send {
    /// A key the core passes on (never Shift, Ctrl or Alt alone: the core handles those). True when taken.
    fn key(&mut self, key: &Key) -> bool;

    /// Deferred post-key work (e.g. English suggestions, #310). Returns whether candidates changed.
    fn settle(&mut self) -> bool {
        false
    }

    /// Text to commit since the last call.
    fn take_commit(&mut self) -> String;

    fn preedit(&mut self) -> Preedit;

    /// Preedit reflecting candidate `index` when it covers the whole active input, or `preedit()` by default.
    fn preedit_for(&mut self, _index: i32) -> Preedit {
        self.preedit()
    }

    fn aux(&mut self) -> String {
        String::new()
    }

    fn composing(&mut self) -> bool;

    /// The keys typed as the engine keeps them (e.g. `"nihao"`), for a model around it.
    fn input(&mut self) -> String {
        String::new()
    }

    /// The active unpicked input letters/digits (for partial-pick LM scoring); defaults to `input()`.
    fn active_input(&mut self) -> String {
        self.input()
    }

    /// What focus moving away types in (#277): the preedit as it shows.
    fn unfinished(&mut self) -> String {
        self.preedit().text()
    }

    /// Commits what is being typed (leaving the language), or drops it.
    fn flush(&mut self);

    /// Commits the keys typed as they are (the phone's 🌐, #492). Defaults to `clear()`.
    fn flush_input(&mut self) {
        self.clear();
    }

    fn clear(&mut self);

    // --- Candidates & paging ---

    fn page_size(&mut self) -> i32 {
        0
    }

    fn candidate_at(&mut self, _index: i32) -> Option<Candidate> {
        None
    }

    /// Highlighted index in the whole candidate list, or `-1`.
    fn highlighted(&mut self) -> i32 {
        -1
    }

    fn select_at(&mut self, _index: i32) {}

    /// PC expanded-grid selection (#849): defaults to `select_at()`.
    fn select_expanded(&mut self, index: i32) {
        self.select_at(index);
    }

    fn highlight_at(&mut self, _index: i32) {}

    fn label(&mut self, index_on_page: i32) -> String {
        format!("{} ", (index_on_page + 1) % 10)
    }

    fn page(&mut self) -> Page {
        pager::default_page(self)
    }

    fn select(&mut self, index_on_page: i32) {
        pager::default_select(self, index_on_page);
    }

    fn change_page(&mut self, next: bool) {
        pager::default_change_page(self, next);
    }

    // --- Submodes ---

    /// The English mode inside the language, which the Shift tap toggles.
    fn latin(&mut self) -> bool;
    fn set_latin(&mut self, on: bool);

    /// Whether a tap of this Shift key (`SHIFT_L` or `SHIFT_R`) switches Latin mode.
    fn shift_tap_switches(&mut self, _sym: u32) -> bool {
        true
    }

    /// The language's one switch: 简 → 繁 in 中文, あ → ア in 日本語.
    fn alternate(&mut self) -> bool;
    fn set_alternate(&mut self, on: bool);

    // --- Touch, Chinese/Japanese helpers, context ---

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        pager::default_candidates(self, max)
    }

    fn try_typing(&mut self, text: &str, max: i32, field: Field) -> Vec<Candidate> {
        pager::default_try_typing(self, text, max, field)
    }

    fn corrections(&mut self, _letters: &str, _max: i32) -> Vec<Candidate> {
        Vec::new()
    }

    fn corrects(&mut self) -> bool {
        false
    }

    fn fuzzy_pinyin(&self) -> u16 {
        0
    }

    fn learn(&mut self, _code: &str, _text: &str) {}

    fn to_traditional(&self, s: &str) -> String {
        s.to_owned()
    }

    fn to_simplified(&self, s: &str) -> String {
        s.to_owned()
    }

    fn char_readings(&self, _cp: char) -> Vec<String> {
        Vec::new()
    }

    fn set_field(&mut self, _field: Field) {}

    fn set_keys(&mut self, _keys: Keys, _landscape: bool) {}

    fn syllable_prefixes(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn select_syllable_prefix(&mut self, _index: i32) -> bool {
        false
    }

    fn set_layout(&mut self, _layout: &Layout) {}

    fn reset_digit_separator(&mut self) {}

    fn set_context(&mut self, _before: &str, _after: &str, _selection: bool) {}

    /// Synchronizes cached field context (e.g. on language switch) without triggering speculative
    /// editor mutations such as word reopening. Defaults to [`Engine::set_context`] for engines
    /// whose `set_context` never emits edits.
    fn sync_context(&mut self, before: &str, after: &str, selection: bool) {
        self.set_context(before, after, selection);
    }

    /// Shared RAM-only per-app recent turn history and session cache (#815).
    /// `scope` is empty when cross-turn context must not be read.
    fn set_recent_context(&mut self, _recent: Option<Arc<RecentContext>>, _scope: &str) {}

    fn move_cursor(&mut self, _chars: i32) {}

    fn undo(&mut self) -> bool {
        false
    }

    fn take_edit(&mut self) -> Edit {
        Edit::default()
    }

    // --- Settings, lifecycle & async ---

    fn apply_settings(&mut self, _settings: &Settings, _learning: bool) {}

    fn forget(&mut self) {}

    fn forget_error(&self) -> String {
        String::new()
    }

    fn reload(&mut self) {}

    fn deploy(&mut self) {}

    fn save(&mut self) {}

    fn busy(&mut self) -> bool {
        false
    }

    fn available(&mut self) -> bool {
        true
    }

    fn updating(&mut self) -> bool {
        false
    }

    fn list_coming(&mut self) -> bool {
        false
    }

    fn list_held(&mut self) -> Duration {
        Duration::ZERO
    }

    fn update(&mut self) {}

    fn warm(&mut self) {}

    fn trim(&mut self) {}
}
