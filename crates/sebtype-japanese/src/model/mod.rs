//! SebType's Japanese language model wrapper (`JapaneseModel`, `with_japanese_model`) around
//! [`JapaneseEngine`]: asynchronous worker, hold window, learned-word precedence, bunsetsu
//! diff-span rescoring, and stale-tap protection. Zero external dependencies. Apache-2.0, SebType.

mod async_lm;
mod candidates;
mod rerank;
mod state;

use std::io::Write;
use std::mem;
use std::sync::atomic::Ordering as AtomicOrd;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sebtype_core::{
    modifier, pager, Candidate, Edit, Engine, Field, Key, Keys, Page, Preedit, RecentContext,
    Settings,
};

use crate::engine::{JapaneseEngine, ModelBridge};

use self::async_lm::worker_loop;
use self::state::{
    extract_after_suffix, is_modifier_key, is_non_text_field, tail_utf8_chars, Item, WorkerResult,
    WorkerShared, LM_CONTEXT_CHARS,
};

mod ks {
    pub const SPACE: u32 = 0x0020;
    pub const BACK_SPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const ISO_LEFT_TAB: u32 = 0xfe20;
    pub const KP_SPACE: u32 = 0xff80;
    pub const KP_TAB: u32 = 0xff89;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const KP_HOME: u32 = 0xff95;
    pub const KP_LEFT: u32 = 0xff96;
    pub const KP_UP: u32 = 0xff97;
    pub const KP_RIGHT: u32 = 0xff98;
    pub const KP_DOWN: u32 = 0xff99;
    pub const KP_PAGE_UP: u32 = 0xff9a;
    pub const KP_PAGE_DOWN: u32 = 0xff9b;
    pub const KP_END: u32 = 0xff9c;
    pub const HENKAN: u32 = 0xff23;
    pub const HOME: u32 = 0xff50;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const END: u32 = 0xff57;
    pub const KP_0: u32 = 0xffb0;
    pub const KP_9: u32 = 0xffb9;
}

pub type ReadyCallback = Arc<dyn Fn() + Send + Sync>;
pub type DumpActiveFn = Arc<dyn Fn() -> bool + Send + Sync>;
pub type OnDumpFn = Arc<dyn Fn(&JapaneseRankDump) + Send + Sync>;

#[derive(Clone, Debug, Default)]
pub struct JapaneseRankBaseCandidate {
    pub index: i32,
    pub text: String,
    pub lattice_cost: i32,
    pub learned: bool,
    pub my_word: bool,
    pub scored: bool,
    pub cond: f32,
    pub plain: f32,
}

#[derive(Clone, Debug, Default)]
pub struct JapaneseRankGenCandidate {
    pub index: i32,
    pub text: String,
    pub cond: f32,
    pub plain: f32,
    pub accepted: bool,
}

#[derive(Clone, Debug, Default)]
pub struct JapaneseRankDump {
    pub ranked: bool,
    pub touch: bool,
    pub conversion: bool,
    pub alone: bool,
    pub kana_len: i32,
    pub reading: String,
    pub context: String,
    pub base: Vec<JapaneseRankBaseCandidate>,
    pub generated: Vec<JapaneseRankGenCandidate>,
}

#[derive(Clone)]
pub struct JapaneseModelPaths {
    pub model: String,
    pub threads: i32,
    pub rank_delay: Duration,
    pub synchronous: bool,
    pub require_model: bool,
    pub next_words: bool,
    pub field_text: bool,
    pub polling: bool,
    pub beam: i32,
    pub score_count: i32,
    pub rank_weight: f32,
    pub alone_rank_weight: f32,
    pub own_penalty: f32,
    pub alone_own_penalty: f32,
    pub plain_weight: f32,
    pub own_plain_weight: f32,
    pub plain_count: i32,
    pub confidence_margin: i32,
    pub dump_active: Option<DumpActiveFn>,
    pub on_dump: Option<OnDumpFn>,
    pub model_offset: i64,
    pub model_length: i64,
}

impl Default for JapaneseModelPaths {
    fn default() -> Self {
        Self {
            model: String::new(),
            threads: 1,
            rank_delay: Duration::ZERO,
            synchronous: false,
            require_model: false,
            next_words: true,
            field_text: true,
            polling: true,
            beam: 0,
            score_count: 0,
            rank_weight: -1.0,
            alone_rank_weight: -1.0,
            own_penalty: -1.0,
            alone_own_penalty: -1.0,
            plain_weight: -1.0,
            own_plain_weight: -1.0,
            plain_count: -1,
            confidence_margin: -1,
            dump_active: None,
            on_dump: None,
            model_offset: 0,
            model_length: 0,
        }
    }
}

/// Base engine passed into [`with_japanese_model`]: supports native [`JapaneseEngine`] (with full
/// [`ModelBridge`]), custom [`ModelBridge`] implementations, and generic mock [`Engine`]s.
pub enum JapaneseModelBase {
    Native(Box<JapaneseEngine>),
    Bridge(Box<dyn ModelBridge>),
    Engine(Box<dyn Engine>),
}

impl From<JapaneseEngine> for JapaneseModelBase {
    fn from(e: JapaneseEngine) -> Self {
        Self::Native(Box::new(e))
    }
}

impl From<Box<JapaneseEngine>> for JapaneseModelBase {
    fn from(e: Box<JapaneseEngine>) -> Self {
        Self::Native(e)
    }
}

impl From<Box<dyn ModelBridge>> for JapaneseModelBase {
    fn from(e: Box<dyn ModelBridge>) -> Self {
        Self::Bridge(e)
    }
}

impl From<Box<dyn Engine>> for JapaneseModelBase {
    fn from(e: Box<dyn Engine>) -> Self {
        Self::Engine(e)
    }
}

impl JapaneseModelBase {
    #[inline]
    pub(super) fn as_engine(&self) -> &dyn Engine {
        match self {
            Self::Native(e) => e.as_ref(),
            Self::Bridge(e) => e.as_ref(),
            Self::Engine(e) => e.as_ref(),
        }
    }

    #[inline]
    pub(super) fn as_engine_mut(&mut self) -> &mut dyn Engine {
        match self {
            Self::Native(e) => e.as_mut(),
            Self::Bridge(e) => e.as_mut(),
            Self::Engine(e) => e.as_mut(),
        }
    }

    #[inline]
    pub(super) fn as_bridge(&self) -> Option<&dyn ModelBridge> {
        match self {
            Self::Native(e) => Some(e.as_ref()),
            Self::Bridge(e) => Some(e.as_ref()),
            Self::Engine(_) => None,
        }
    }

    #[inline]
    pub(super) fn as_bridge_mut(&mut self) -> Option<&mut dyn ModelBridge> {
        match self {
            Self::Native(e) => Some(e.as_mut()),
            Self::Bridge(e) => Some(e.as_mut()),
            Self::Engine(_) => None,
        }
    }

    #[inline]
    pub(super) fn has_bridge(&self) -> bool {
        !matches!(self, Self::Engine(_))
    }
}

/// Japanese input engine wrapper adding neural LM reranking and next-word prediction.
pub struct JapaneseModel {
    base: JapaneseModelBase,
    paths: JapaneseModelPaths,
    field: Field,
    keys: Keys,
    learning: bool,
    recent: Option<Arc<RecentContext>>,
    recent_scope: String,
    context: String,
    lm_context: String,
    after_context: String,
    commit: String,

    // Engine-thread state
    rev: u64,
    shown: Vec<Item>,
    shown_rev: Option<u64>,
    model_shown: bool,
    paging: bool,
    shown_composing: bool,
    shown_input: String,
    shown_preedit: String,
    shown_field: Field,
    shown_context: String,
    applied_conversion_rev: Option<u64>,
    highlight: i32,
    held_until: Option<Instant>,
    shown_result: u64,

    // Worker thread
    shared: Arc<WorkerShared>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for JapaneseModel {
    fn drop(&mut self) {
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.stop = true;
            self.shared.rev_now.store(u64::MAX, AtomicOrd::Relaxed);
        }
        self.shared.wake.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl JapaneseModel {
    pub fn new(
        base: JapaneseModelBase,
        paths: JapaneseModelPaths,
        ready: Option<ReadyCallback>,
    ) -> Self {
        let shared = Arc::new(WorkerShared::new());
        let worker_shared = Arc::clone(&shared);
        let worker_paths = paths.clone();
        let worker = match thread::Builder::new()
            .name("sebtype-ja-lm".to_owned())
            .spawn(move || worker_loop(worker_shared, worker_paths, ready))
        {
            Ok(handle) => Some(handle),
            Err(e) => {
                let _ = writeln!(std::io::stderr(), "sebtype: worker spawn failed: {e}");
                let mut st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                st.loading = false;
                st.model = false;
                shared.done.notify_all();
                None
            }
        };

        Self {
            base,
            paths,
            field: Field::Text,
            keys: Keys::Kana,
            learning: true,
            recent: None,
            recent_scope: String::new(),
            context: String::new(),
            lm_context: String::new(),
            after_context: String::new(),
            commit: String::new(),
            rev: 0,
            shown: Vec::new(),
            shown_rev: None,
            model_shown: false,
            paging: false,
            shown_composing: false,
            shown_input: String::new(),
            shown_preedit: String::new(),
            shown_field: Field::Text,
            shown_context: String::new(),
            applied_conversion_rev: None,
            highlight: 0,
            held_until: None,
            shown_result: 0,
            shared,
            worker,
        }
    }
}

impl Engine for JapaneseModel {
    fn key(&mut self, k: &Key) -> bool {
        self.sync_applied();
        let plain =
            !k.release && (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0;
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        let was_conversion = self.base.as_bridge().is_some_and(|b| b.in_conversion());
        let was_alternate = self.base.as_engine_mut().alternate();

        if !k.release && was_conversion && self.conversion_pending() {
            let acts_on_conversion = matches!(
                k.sym,
                ks::RETURN
                    | ks::KP_ENTER
                    | ks::SPACE
                    | ks::KP_SPACE
                    | ks::HENKAN
                    | ks::HOME
                    | ks::END
                    | ks::KP_HOME
                    | ks::KP_END
                    | ks::LEFT
                    | ks::RIGHT
                    | ks::UP
                    | ks::DOWN
                    | ks::KP_LEFT
                    | ks::KP_RIGHT
                    | ks::KP_UP
                    | ks::KP_DOWN
                    | ks::TAB
                    | ks::KP_TAB
                    | ks::ISO_LEFT_TAB
                    | ks::PAGE_UP
                    | ks::PAGE_DOWN
                    | ks::KP_PAGE_UP
                    | ks::KP_PAGE_DOWN
            ) || (plain
                && ((k.sym > 0x20 && k.sym <= 0x7e) || (ks::KP_0..=ks::KP_9).contains(&k.sym)));
            if acts_on_conversion {
                self.catch_up(c"SebType ja convert");
                self.sync_applied();
            }
        }

        if !self.base.has_bridge()
            && plain
            && self.base.as_engine_mut().composing()
            && (self.shown_rev != Some(self.rev) || !self.model_shown)
            && (k.sym == ks::SPACE || k.sym == ks::RETURN)
        {
            self.catch_up(c"SebType ja space");
        }

        let was_composing = self.base.as_engine_mut().composing();
        let taken = self.base.as_engine_mut().key(k);

        if !k.release
            && !taken
            && !was_composing
            && !self.paths.field_text
            && !is_non_text_field(self.field)
            && !is_modifier_key(k.sym)
        {
            let no_mod = (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0;
            if no_mod && k.sym == ks::BACK_SPACE {
                RecentContext::pop_last_utf8_char(&mut self.context);
                RecentContext::pop_last_utf8_char(&mut self.lm_context);
            } else if no_mod && (k.sym == ks::RETURN || k.sym == ks::KP_ENTER) {
                self.context.clear();
                self.lm_context.clear();
                self.after_context.clear();
            } else if no_mod && (0x20..0x7f).contains(&k.sym) {
                let s = (k.sym as u8 as char).to_string();
                self.remember(&s);
            } else {
                self.context.clear();
                self.lm_context.clear();
                self.after_context.clear();
            }
            let ctx = self.context.clone();
            self.base.as_engine_mut().set_context(&ctx, "", false);
        }

        if !k.release {
            let now_conversion = self.base.as_bridge().is_some_and(|b| b.in_conversion());
            let now_alternate = self.base.as_engine_mut().alternate();
            let forced_or_no_hist = self
                .base
                .as_bridge()
                .is_some_and(|b| b.is_forced_mode_transform() || b.is_no_history());
            let entered_conversion = !was_conversion && now_conversion && !forced_or_no_hist;
            let mode_changed_in_conversion = was_conversion
                && now_conversion
                && (was_alternate != now_alternate)
                && !forced_or_no_hist;
            self.changed(
                entered_conversion || mode_changed_in_conversion,
                is_touch,
                false,
            );
            self.sync_applied();
            let refresh_list = match self.base.as_bridge() {
                None => true,
                Some(b) => b.is_touch() && !b.in_conversion(),
            };
            if was_alternate != now_alternate && refresh_list {
                let need = (self.base.as_engine_mut().page_size() * 2).max(30);
                self.list(need, false);
            }
        }
        taken
    }

    fn take_commit(&mut self) -> String {
        self.collect();
        mem::take(&mut self.commit)
    }

    fn preedit(&mut self) -> Preedit {
        self.sync_applied();
        self.base.as_engine_mut().preedit()
    }

    fn aux(&mut self) -> String {
        self.sync_applied();
        self.base.as_engine_mut().aux()
    }

    fn composing(&mut self) -> bool {
        self.base.as_engine_mut().composing()
    }

    fn input(&mut self) -> String {
        self.base.as_engine_mut().input()
    }

    fn unfinished(&mut self) -> String {
        self.sync_applied();
        self.base.as_engine_mut().unfinished()
    }

    fn flush(&mut self) {
        self.sync_applied();
        if self.base.as_bridge().is_some_and(|b| b.in_conversion()) && self.conversion_pending() {
            self.catch_up(c"SebType ja flush");
            self.sync_applied();
        } else if !self.base.has_bridge()
            && self.base.as_engine_mut().composing()
            && (self.shown_rev != Some(self.rev) || !self.model_shown)
        {
            self.catch_up(c"SebType ja flush");
        }
        self.base.as_engine_mut().flush();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn flush_input(&mut self) {
        self.base.as_engine_mut().flush_input();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn clear(&mut self) {
        self.base.as_engine_mut().clear();
        if !self.paths.field_text {
            self.context.clear();
            self.lm_context.clear();
            self.after_context.clear();
        }
        self.invalidate_shown();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn page_size(&mut self) -> i32 {
        self.base.as_engine_mut().page_size()
    }

    fn page(&mut self) -> Page {
        self.sync_applied();
        if self.base.as_bridge().is_some_and(|b| !b.is_touch()) {
            return self.base.as_engine_mut().page();
        }
        let _ = self.candidate_at(0);
        let size = self.base.as_engine_mut().page_size().max(1);
        let need = self.highlighted().max(0) / size * size + size + 1;
        if (self.shown.len() as i32) < need {
            self.list(need, true);
        }
        self.paging = true;
        let p = pager::default_page(self);
        self.paging = false;
        p
    }

    fn candidate_at(&mut self, index: i32) -> Option<Candidate> {
        self.sync_applied();
        if index < 0 {
            return None;
        }
        if self.base.as_bridge().is_some_and(|b| !b.is_touch()) {
            return self.base.as_engine_mut().candidate_at(index);
        }
        let cur_results = self.shared.results.load(AtomicOrd::Relaxed);
        if !self.paging
            && ((self.shown.len() as i32) <= index
                || self.shown_rev != Some(self.rev)
                || self.shown_result != cur_results)
        {
            let ps = self.base.as_engine_mut().page_size().max(1);
            self.list(index + 1 + ps, true);
        }
        self.shown
            .get(index as usize)
            .map(|it| it.candidate.clone())
    }

    fn highlighted(&mut self) -> i32 {
        self.sync_applied();
        if self
            .base
            .as_bridge()
            .is_some_and(|b| !b.is_touch() || b.in_conversion())
        {
            return self.base.as_engine_mut().highlighted();
        }
        let composing = self.base.as_engine_mut().composing();
        if self.model_shown && composing {
            return if self.shown.is_empty() {
                -1
            } else {
                self.highlight.clamp(0, self.shown.len() as i32 - 1)
            };
        }
        let h = self.base.as_engine_mut().highlighted();
        if h < 0 {
            return -1;
        }
        if !composing && self.model_shown {
            return -1;
        }
        let target = Some(h as usize);
        for (i, it) in self.shown.iter().enumerate() {
            if it.base_idx == target {
                return i as i32;
            }
        }
        h
    }

    fn select(&mut self, index_on_page: i32) {
        if self.base.as_bridge().is_some_and(|b| !b.is_touch()) {
            self.changed(false, false, false);
            self.base.as_engine_mut().select(index_on_page);
            self.changed(false, false, false);
            return;
        }
        self.sync_applied();
        let size = self.base.as_engine_mut().page_size().max(1);
        let start = self.highlighted().max(0) / size * size;
        self.pick(start + index_on_page);
    }

    fn change_page(&mut self, next: bool) {
        self.sync_applied();
        if self.base.as_bridge().is_some_and(|b| !b.is_touch()) {
            if self.base.as_bridge().unwrap().in_conversion() && self.conversion_pending() {
                self.catch_up(c"SebType ja convert");
                self.sync_applied();
            }
            self.base.as_engine_mut().change_page(next);
            self.changed(false, false, false);
            return;
        }
        pager::default_change_page(self, next);
    }

    fn select_at(&mut self, index: i32) {
        self.sync_applied();
        if let Some(b) = self.base.as_bridge() {
            let is_touch = b.is_touch();
            if !is_touch || b.in_conversion() {
                self.base.as_engine_mut().select_at(index);
                self.changed(false, is_touch, false);
                self.sync_applied();
                return;
            }
        }
        self.pick(index);
    }

    fn select_expanded(&mut self, index: i32) {
        if self.base.as_bridge().is_some_and(|b| !b.is_touch()) {
            self.changed(false, false, false);
            self.base.as_engine_mut().select_expanded(index);
            self.changed(false, false, false);
            return;
        }
        self.select_at(index);
    }

    fn highlight_at(&mut self, index: i32) {
        if self.base.as_bridge().is_some_and(|b| !b.is_touch()) {
            self.changed(false, false, false);
            self.base.as_engine_mut().highlight_at(index);
            self.changed(false, false, false);
            return;
        }
        self.sync_applied();
        if self.model_shown && self.base.as_engine_mut().composing() {
            if self.candidate_at(index).is_some() {
                self.highlight = index;
            }
            return;
        }
        self.base.as_engine_mut().highlight_at(index);
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn label(&mut self, index_on_page: i32) -> String {
        self.base.as_engine_mut().label(index_on_page)
    }

    fn latin(&mut self) -> bool {
        self.base.as_engine_mut().latin()
    }

    fn set_latin(&mut self, on: bool) {
        self.base.as_engine_mut().set_latin(on);
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn shift_tap_switches(&mut self, sym: u32) -> bool {
        self.base.as_engine_mut().shift_tap_switches(sym)
    }

    fn alternate(&mut self) -> bool {
        self.base.as_engine_mut().alternate()
    }

    fn set_alternate(&mut self, on: bool) {
        let prev_alt = self.base.as_engine_mut().alternate();
        let prev_latin = self.base.as_engine_mut().latin();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.base.as_engine_mut().set_alternate(on);
        if prev_alt == self.base.as_engine_mut().alternate()
            && prev_latin == self.base.as_engine_mut().latin()
        {
            return;
        }
        let in_conv = self.base.as_bridge().is_some_and(|b| {
            b.in_conversion() && !b.is_forced_mode_transform() && !b.is_no_history()
        });
        self.changed(!is_touch && in_conv, is_touch, false);
        self.sync_applied();
        let refresh_list = match self.base.as_bridge() {
            None => true,
            Some(b) => b.is_touch() && !b.in_conversion(),
        };
        if refresh_list {
            let need = (self.base.as_engine_mut().page_size() * 2).max(30);
            self.list(need, false);
        }
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        self.sync_applied();
        if self
            .base
            .as_bridge()
            .is_some_and(|b| !b.is_touch() || b.in_conversion())
        {
            return self.base.as_engine_mut().candidates(max);
        }
        self.list(max, true);
        let n = self.shown.len().min(max.max(0) as usize);
        self.shown[..n]
            .iter()
            .map(|it| it.candidate.clone())
            .collect()
    }

    fn try_typing(&mut self, text: &str, max: i32, field: Field) -> Vec<Candidate> {
        let res = self.base.as_engine_mut().try_typing(text, max, field);
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
        res
    }

    fn set_field(&mut self, field: Field) {
        let prev_field = self.field;
        self.base.as_engine_mut().set_field(field);
        self.field = field;
        if is_non_text_field(field) {
            self.context.clear();
            self.lm_context.clear();
            self.after_context.clear();
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.result = WorkerResult::default();
            st.result_rev = None;
        }
        if field != prev_field || is_non_text_field(field) {
            self.invalidate_shown();
        }
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn set_keys(&mut self, keys: Keys, landscape: bool) {
        self.base.as_engine_mut().set_keys(keys, landscape);
        if self.keys != keys {
            self.keys = keys;
            let is_touch = self
                .base
                .as_bridge()
                .map_or(self.paths.field_text, |b| b.is_touch());
            self.changed(false, is_touch, false);
        }
    }

    fn set_context(&mut self, before: &str, after: &str, selection: bool) {
        let prev_context = self.context.clone();
        let prev_after = self.after_context.clone();
        self.base
            .as_engine_mut()
            .set_context(before, after, selection);
        self.context = if is_non_text_field(self.field) {
            String::new()
        } else {
            before.to_owned()
        };
        self.trim_context();
        self.lm_context = tail_utf8_chars(&self.context, LM_CONTEXT_CHARS);
        self.after_context = if is_non_text_field(self.field) || selection {
            String::new()
        } else {
            extract_after_suffix(after)
        };
        if is_non_text_field(self.field)
            || self.context != prev_context
            || self.after_context != prev_after
        {
            self.invalidate_shown();
        }
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, true);
    }

    fn set_recent_context(&mut self, recent: Option<Arc<RecentContext>>, scope: &str) {
        self.base
            .as_engine_mut()
            .set_recent_context(recent.clone(), scope);
        let same_ptr = match (&self.recent, &recent) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same_ptr && self.recent_scope == scope {
            return;
        }
        self.recent = recent;
        self.recent_scope = scope.to_owned();
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.result = WorkerResult::default();
            st.result_rev = None;
        }
        self.invalidate_shown();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn move_cursor(&mut self, chars: i32) {
        self.base.as_engine_mut().move_cursor(chars);
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn undo(&mut self) -> bool {
        self.sync_applied();
        let ok = self.base.as_engine_mut().undo();
        if ok {
            let is_touch = self
                .base
                .as_bridge()
                .map_or(self.paths.field_text, |b| b.is_touch());
            self.changed(false, is_touch, false);
        }
        ok
    }

    fn take_edit(&mut self) -> Edit {
        self.base.as_engine_mut().take_edit()
    }

    fn apply_settings(&mut self, settings: &Settings, learning: bool) {
        self.base.as_engine_mut().apply_settings(settings, learning);
        self.learning = learning;
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn forget(&mut self) {
        self.base.as_engine_mut().forget();
        self.context.clear();
        self.lm_context.clear();
        self.after_context.clear();
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.result = WorkerResult::default();
            st.result_rev = None;
        }
        self.invalidate_shown();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn forget_error(&self) -> String {
        self.base.as_engine().forget_error()
    }

    fn reload(&mut self) {
        self.base.as_engine_mut().reload();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn deploy(&mut self) {
        self.base.as_engine_mut().deploy();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn save(&mut self) {
        self.base.as_engine_mut().save();
    }

    fn trim(&mut self) {
        self.base.as_engine_mut().trim();
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        if st.model && st.wanted.is_none() {
            st.trim_wanted = true;
            self.shared.wake.notify_one();
        }
    }

    fn warm(&mut self) {
        self.base.as_engine_mut().warm();
    }

    fn busy(&mut self) -> bool {
        self.base.as_engine_mut().busy()
    }

    fn available(&mut self) -> bool {
        if self.paths.require_model {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            while st.loading {
                st = self.shared.done.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            if !st.model {
                return false;
            }
        }
        self.base.as_engine_mut().available()
    }

    fn updating(&mut self) -> bool {
        let st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        WorkerShared::coming(&st, self.rev)
    }

    fn list_coming(&mut self) -> bool {
        let st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        WorkerShared::coming(&st, self.rev)
    }

    fn list_held(&mut self) -> Duration {
        let Some(until) = self.held_until else {
            return Duration::ZERO;
        };
        let now = Instant::now();
        if until <= now {
            return Duration::from_millis(1);
        }
        let rem = until - now;
        let ms = rem.as_millis() as u64 + u64::from(!rem.subsec_nanos().is_multiple_of(1_000_000));
        Duration::from_millis(ms.max(1))
    }
}

/// Wraps a Japanese base engine with SebType's async/sync Japanese language model (`sebtype-lm`).
pub fn with_japanese_model<B: Into<JapaneseModelBase>>(
    base: B,
    paths: JapaneseModelPaths,
    ready: Option<ReadyCallback>,
) -> Box<JapaneseModel> {
    Box::new(JapaneseModel::new(base.into(), paths, ready))
}
