//! Asynchronous Chinese language-model (`sebtype_lm::ZhLm`) wrapper around a base Pinyin engine.

mod candidates;
mod readings;
mod rerank;
mod types;
mod worker;

use std::io::{self, Write};
use std::mem;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sebtype_core::pager;
use sebtype_core::{
    is_modifier, keysym, modifier, Candidate, Edit, Engine, Field, Key, Keys, Layout, Page,
    Preedit, RecentContext, Settings,
};

use self::types::{
    commits_first, digit_of, digit_slot, locked_prefix_text, picks, Item, Shared, SharedState,
    WorkerConfig, TEACH_CANDIDATES,
};
use self::worker::worker_loop;

pub use self::types::{
    ChineseModelPaths, ChineseRankDump, DumpCallback, DumpFixCandidate, DumpGenCandidate,
    DumpRimeCandidate,
};

/// Wraps a base Chinese input engine with background `ZhLm` reranking, beam generation,
/// typo-fix evaluation, and next-word prediction.
pub struct Chinese {
    rime: Arc<Mutex<Box<dyn Engine>>>,
    next_words: bool,
    field_text: bool,
    synchronous: bool,
    beam: i32,
    score_count: i32,
    max_gen_syllables: i32,
    dump_active: Option<Box<dyn Fn() -> bool + Send>>,
    on_dump: Option<DumpCallback>,
    dump_score_count: i32,

    field: Field,
    keys: Keys,
    learning: bool,
    recent: Option<Arc<RecentContext>>,
    recent_scope: String,
    context: String,
    commit: String,

    rev: u64,
    lock_gen: u64,
    shown: Vec<Item>,
    shown_rev: u64,
    shown_lock_gen: u64,
    model_shown: bool,
    paging: bool,
    shown_composing: bool,
    shown_input: String,
    shown_preedit: String,
    highlight: i32,
    held_until: Option<Instant>,
    shown_result: u64,

    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for Chinese {
    fn drop(&mut self) {
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.stop = true;
            self.shared.rev_now.store(u64::MAX, AtomicOrdering::SeqCst);
        }
        self.shared.wake.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Chinese {
    pub fn new(
        rime: Box<dyn Engine>,
        paths: ChineseModelPaths,
        ready: Option<Box<dyn Fn() + Send>>,
    ) -> Self {
        let engine_ptr = (&*rime as *const dyn Engine as *const ()) as usize;
        let dict = crate::engine::lookup_engine_dict(engine_ptr);
        let rime = Arc::new(Mutex::new(rime));
        let shared = Arc::new(Shared {
            mutex: Mutex::new(SharedState {
                stop: false,
                loading: true,
                model: false,
                trim_wanted: false,
                wanted: None,
                result: Vec::new(),
                result_rev: u64::MAX,
                asked_rev: u64::MAX,
                wait_from: None,
            }),
            wake: Condvar::new(),
            done: Condvar::new(),
            results: AtomicU64::new(0),
            rev_now: AtomicU64::new(0),
            working: AtomicU64::new(u64::MAX),
        });

        let wcfg = WorkerConfig {
            model: paths.model,
            shared_model: paths.shared_model,
            threads: paths.threads.max(1),
            rank_delay: paths.rank_delay,
            beam: paths.beam,
            readings: paths.readings,
            next_words: paths.next_words,
            polling: paths.polling,
            max_gen_syllables: paths.max_gen_syllables,
            on_dump: paths.on_dump.clone(),
            dump_score_count: paths.dump_score_count,
            model_offset: paths.model_offset,
            model_length: paths.model_length,
        };

        let w_rime = Arc::clone(&rime);
        let w_shared = Arc::clone(&shared);
        let worker = match thread::Builder::new()
            .name("sebtype-zh-lm".into())
            .spawn(move || worker_loop(w_rime, dict, w_shared, wcfg, ready))
        {
            Ok(handle) => Some(handle),
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "sebtype: failed to spawn Chinese LM worker: {e}"
                );
                let mut st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                st.loading = false;
                st.model = false;
                shared.done.notify_all();
                None
            }
        };

        Self {
            rime,
            next_words: paths.next_words,
            field_text: paths.field_text,
            synchronous: paths.synchronous,
            beam: paths.beam,
            score_count: paths.score_count,
            max_gen_syllables: paths.max_gen_syllables,
            dump_active: paths.dump_active,
            on_dump: paths.on_dump,
            dump_score_count: paths.dump_score_count,
            field: Field::Text,
            keys: Keys::Letters,
            learning: true,
            recent: None,
            recent_scope: String::new(),
            context: String::new(),
            commit: String::new(),
            rev: 0,
            lock_gen: 0,
            shown: Vec::new(),
            shown_rev: u64::MAX,
            shown_lock_gen: 0,
            model_shown: false,
            paging: false,
            shown_composing: false,
            shown_input: String::new(),
            shown_preedit: String::new(),
            highlight: 0,
            held_until: None,
            shown_result: 0,
            shared,
            worker,
        }
    }
    fn invalidate_shown(&mut self) {
        self.shown.clear();
        self.shown_rev = u64::MAX;
        self.shown_composing = false;
        self.shown_input.clear();
        self.shown_preedit.clear();
        self.held_until = None;
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        st.result.clear();
        st.result_rev = u64::MAX;
    }

    fn resolve_highlighted_rime_index(&mut self) -> Option<i32> {
        let idx = usize::try_from(self.highlight).ok()?;
        let item = self.shown.get(idx)?;
        if self.shown_rev == self.rev {
            return item.rime;
        }
        let text = item.candidate.text.clone();
        let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
        rime.candidates(TEACH_CANDIDATES)
            .iter()
            .position(|c| c.text == text)
            .map(|pos| pos as i32)
    }
}

impl Engine for Chinese {
    fn key(&mut self, k: &Key) -> bool {
        let plain =
            !k.release && (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0;
        let ctrl_only = !k.release
            && (k.mods & modifier::CTRL) != 0
            && (k.mods & (modifier::ALT | modifier::SUPER)) == 0;
        let nine_key = self.keys == Keys::NineKey;
        let (composing_before, page_size_before) = {
            let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
            (rime.composing(), rime.page_size().max(1))
        };
        if plain
            && composing_before
            && (self.shown_rev != self.rev || !self.model_shown)
            && picks(k.sym, nine_key, page_size_before)
        {
            self.catch_up(c"SebType space");
        }
        let composing_now = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        if plain
            && nine_key
            && composing_now
            && (k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER)
        {
            let pre = self.preedit();
            let active_inp = {
                let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
                Self::current_active_input(rime.as_mut(), &pre)
            };
            if !active_inp.is_empty()
                && active_inp
                    .bytes()
                    .all(|b| (b'2'..=b'9').contains(&b) || b == b'\'')
            {
                let locked_prefix = types::locked_prefix_text(&pre);
                let active_pre = types::active_preedit_text(&pre);
                let clean = crate::engine::clean_nine_key_return_text(&active_pre, &active_inp);
                if !active_pre.is_empty() && !clean.is_empty() {
                    {
                        let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
                        rime.reset_digit_separator();
                        rime.clear();
                    }
                    let out = format!("{locked_prefix}{clean}");
                    self.commit.push_str(&out);
                    self.remember(&out);
                    self.changed();
                    return true;
                }
            }
        }
        if ctrl_only && k.sym == keysym::DELETE && composing_now && self.model_shown {
            let Some(ri) = self.resolve_highlighted_rime_index() else {
                self.rime
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .highlight_at(0);
                return true;
            };
            let taken = {
                let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
                rime.highlight_at(ri);
                let t = rime.key(k);
                rime.highlight_at(0);
                t
            };
            self.changed();
            return taken;
        }
        if plain && composing_now && self.model_shown {
            let size = self
                .rime
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .page_size()
                .max(1);
            let start = self.highlight / size * size;
            if k.sym == keysym::SPACE {
                let h = self.highlight;
                self.pick(h);
                return true;
            }
            if !nine_key {
                if let Some(d) = digit_of(k.sym) {
                    let digit = digit_slot(d);
                    if digit < size {
                        if ((start + digit) as usize) < self.shown.len() {
                            self.pick(start + digit);
                        }
                        return true;
                    }
                }
            }
            if k.sym == keysym::UP || k.sym == keysym::DOWN {
                let target = self.highlight + if k.sym == keysym::UP { -1 } else { 1 };
                self.highlight_at(target);
                return true;
            }
            if k.sym == keysym::PAGE_UP
                || k.sym == keysym::PAGE_DOWN
                || k.sym == b'-' as u32
                || k.sym == b'=' as u32
            {
                self.change_page(k.sym == keysym::PAGE_DOWN || k.sym == b'=' as u32);
                return true;
            }
            if k.sym == b'[' as u32 || k.sym == b']' as u32 {
                let Some(ri) = self.resolve_highlighted_rime_index() else {
                    self.rime
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .highlight_at(0);
                    return true;
                };
                let taken = {
                    let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
                    rime.highlight_at(ri);
                    let t = rime.key(k);
                    if rime.composing() {
                        rime.highlight_at(0);
                    }
                    t
                };
                self.changed();
                return taken;
            }
            if commits_first(k.sym) {
                let h = self.highlight;
                self.pick(h);
            }
        }
        let (was_composing, taken) = {
            let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
            let c = rime.composing();
            let t = rime.key(k);
            (c, t)
        };
        if !k.release && !taken && !was_composing && !self.field_text && !is_modifier(k.sym) {
            let no_mod = (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0;
            if no_mod && k.sym == keysym::BACK_SPACE {
                RecentContext::pop_last_utf8_char(&mut self.context);
            } else if no_mod && (k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER) {
                self.context.clear();
            } else if no_mod && (0x20..0x7f).contains(&k.sym) {
                let ch = (k.sym as u8 as char).to_string();
                self.remember(&ch);
            } else {
                self.context.clear();
            }
        }
        if !k.release {
            self.changed();
        }
        taken
    }

    fn take_commit(&mut self) -> String {
        self.collect();
        mem::take(&mut self.commit)
    }

    fn preedit(&mut self) -> Preedit {
        let composing = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        if composing {
            if self.model_shown && self.shown_rev == self.rev {
                if let Some(first) = self.shown.first() {
                    if let Some(ri) = first.rime {
                        return self
                            .rime
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .preedit_for(ri);
                    }
                    if !first.simplified.is_empty() {
                        let simp = first.simplified.clone();
                        return self.preedit_for_model_text(&simp);
                    }
                }
            }
            let ready_top = {
                let st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                if st.result_rev == self.rev {
                    st.result.first().filter(|r| !r.misread).cloned()
                } else {
                    None
                }
            };
            if let Some(top_item) = ready_top {
                let (first_rime, active_inp, locked_pfx) = {
                    let mut eng = self.rime.lock().unwrap_or_else(|e| e.into_inner());
                    let first = eng.candidates(1);
                    let pre = eng.preedit();
                    let inp = Self::current_active_input(eng.as_mut(), &pre);
                    (first, inp, locked_prefix_text(&pre))
                };
                if first_rime.first().is_some_and(|c| {
                    self.should_keep_rime_first(c, Some(&top_item), &active_inp, &locked_pfx)
                }) {
                    return self
                        .rime
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .preedit_for(0);
                }
                if let Some(ri) = top_item.rime {
                    return self
                        .rime
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .preedit_for(ri);
                }
                if !top_item.simplified.is_empty() {
                    return self.preedit_for_model_text(&top_item.simplified);
                }
            }
        }
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .preedit()
    }

    fn aux(&mut self) -> String {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).aux()
    }

    fn composing(&mut self) -> bool {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing()
    }

    fn unfinished(&mut self) -> String {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unfinished()
    }

    fn flush(&mut self) {
        let composing = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        if composing && (self.shown_rev != self.rev || !self.model_shown) {
            self.catch_up(c"SebType flush");
        }
        let composing_after = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        if composing_after
            && self.model_shown
            && self.shown_rev == self.rev
            && !self.shown.is_empty()
        {
            let h = self.highlight;
            self.pick(h);
        }
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).flush();
        self.changed();
    }

    fn flush_input(&mut self) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .flush_input();
        self.changed();
    }

    fn clear(&mut self) {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if !self.field_text {
            self.context.clear();
        }
        self.changed();
    }

    fn page_size(&mut self) -> i32 {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .page_size()
    }

    fn page(&mut self) -> Page {
        let _ = self.candidate_at(0);
        let size = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .page_size()
            .max(1);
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
        if index < 0 {
            return None;
        }
        let cur_results = self.shared.results.load(AtomicOrdering::SeqCst);
        if !self.paging
            && ((self.shown.len() as i32) <= index
                || self.shown_rev != self.rev
                || self.shown_result != cur_results)
        {
            let ps = self
                .rime
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .page_size()
                .max(1);
            self.list(index + 1 + ps, true);
        }
        self.shown
            .get(index as usize)
            .map(|it| it.candidate.clone())
    }

    fn highlighted(&mut self) -> i32 {
        let composing = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        if self.model_shown && composing {
            return self.highlight;
        }
        let h = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .highlighted();
        if self.shown_rev != self.rev {
            return h;
        }
        self.shown
            .iter()
            .position(|it| it.rime.unwrap_or(-1) == h)
            .map_or(h, |i| i as i32)
    }

    fn try_typing(&mut self, text: &str, max: i32, field: Field) -> Vec<Candidate> {
        let list = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_typing(text, max, field);
        self.changed();
        list
    }

    fn select_at(&mut self, index: i32) {
        self.pick(index);
    }

    fn highlight_at(&mut self, index: i32) {
        let composing = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        if self.model_shown && composing {
            if self.candidate_at(index).is_some() {
                self.highlight = index;
            }
            return;
        }
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .highlight_at(index);
        self.changed();
    }

    fn label(&mut self, index_on_page: i32) -> String {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .label(index_on_page)
    }

    fn latin(&mut self) -> bool {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).latin()
    }

    fn set_latin(&mut self, on: bool) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_latin(on);
        self.changed();
    }

    fn shift_tap_switches(&mut self, sym: u32) -> bool {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shift_tap_switches(sym)
    }

    fn alternate(&mut self) -> bool {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .alternate()
    }

    fn set_alternate(&mut self, on: bool) {
        let changed = {
            let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
            let prev = rime.alternate();
            rime.set_alternate(on);
            prev != on
        };
        if changed {
            self.invalidate_shown();
        }
        self.changed();
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        self.list(max, true);
        self.shown
            .iter()
            .take(max.max(0) as usize)
            .map(|it| it.candidate.clone())
            .collect()
    }

    fn set_field(&mut self, field: Field) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_field(field);
        self.field = field;
        if field == Field::Password {
            self.context.clear();
        }
        self.sync_base_context("", false);
        self.changed();
    }

    fn set_keys(&mut self, keys: Keys, landscape: bool) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_keys(keys, landscape);
        if self.keys != keys {
            self.keys = keys;
            self.changed();
        }
    }

    fn set_layout(&mut self, layout: &Layout) {
        let composing = {
            let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
            rime.set_layout(layout);
            rime.composing()
        };
        if composing {
            self.changed();
        }
    }

    fn learn(&mut self, code: &str, text: &str) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .learn(code, text);
        self.changed();
    }

    fn syllable_prefixes(&mut self) -> Vec<String> {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .syllable_prefixes()
    }

    fn select_syllable_prefix(&mut self, index: i32) -> bool {
        let ok = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .select_syllable_prefix(index);
        if !ok {
            return false;
        }
        self.lock_gen += 1;
        self.changed();
        let ps = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .page_size()
            .max(1);
        self.list(ps * 2, false);
        true
    }

    fn reset_digit_separator(&mut self) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset_digit_separator();
    }

    fn set_context(&mut self, before: &str, after: &str, selection: bool) {
        if before
            .as_bytes()
            .last()
            .is_none_or(|&b| !b.is_ascii_digit())
        {
            self.rime
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .reset_digit_separator();
        }
        self.context = if self.field == Field::Password {
            String::new()
        } else {
            before.to_owned()
        };
        self.trim_context();
        self.sync_base_context(after, selection);
        self.changed();
    }

    fn set_recent_context(&mut self, recent: Option<Arc<RecentContext>>, scope: &str) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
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
            st.result.clear();
            st.result_rev = u64::MAX;
        }
        self.sync_base_context("", false);
        self.changed();
    }

    fn move_cursor(&mut self, chars: i32) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .move_cursor(chars);
        self.changed();
    }

    fn undo(&mut self) -> bool {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).undo()
    }

    fn take_edit(&mut self) -> Edit {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_edit()
    }

    fn apply_settings(&mut self, settings: &Settings, learning: bool) {
        let script_changed = {
            let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
            let prev_trad = rime.alternate();
            rime.apply_settings(settings, learning);
            rime.alternate() != prev_trad
        };
        self.learning = learning;
        if script_changed {
            self.invalidate_shown();
        }
        self.changed();
    }

    fn forget(&mut self) {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).forget();
        self.context.clear();
        self.sync_base_context("", false);
        self.changed();
    }

    fn forget_error(&self) -> String {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .forget_error()
    }

    fn reload(&mut self) {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).reload();
    }

    fn deploy(&mut self) {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).deploy();
        self.changed();
    }

    fn save(&mut self) {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).save();
    }

    fn trim(&mut self) {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).trim();
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        if st.model && st.wanted.is_none() {
            st.trim_wanted = true;
            self.shared.wake.notify_one();
        }
    }

    fn busy(&mut self) -> bool {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).busy()
    }

    fn available(&mut self) -> bool {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .available()
    }

    fn updating(&mut self) -> bool {
        self.shared
            .mutex
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .coming(self.rev)
    }

    fn list_coming(&mut self) -> bool {
        self.shared
            .mutex
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .coming(self.rev)
    }

    fn list_held(&mut self) -> Duration {
        let Some(until) = self.held_until else {
            return Duration::ZERO;
        };
        let now = Instant::now();
        if until <= now {
            return Duration::from_millis(1);
        }
        let rem = until.duration_since(now);
        let ms = (rem.as_nanos().div_ceil(1_000_000) as u64).max(1);
        Duration::from_millis(ms)
    }

    fn input(&mut self) -> String {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).input()
    }

    fn active_input(&mut self) -> String {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_input()
    }

    fn fuzzy_pinyin(&self) -> u16 {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fuzzy_pinyin()
    }
}

/// Wraps a base Chinese engine with the asynchronous `ZhLm` model wrapper.
pub fn with_chinese_model(
    rime: Box<dyn Engine>,
    paths: ChineseModelPaths,
    ready: Option<Box<dyn Fn() + Send>>,
) -> Box<dyn Engine> {
    Box::new(Chinese::new(rime, paths, ready))
}

#[allow(dead_code)]
fn _assert_send() {
    fn check<T: Send>() {}
    check::<Chinese>();
    check::<crate::engine::PinyinEngine>();
}
