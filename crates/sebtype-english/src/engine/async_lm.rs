//! Background neural language model worker and async ranking coordination for `EnglishEngine`.
//! Apache-2.0, SebType.

use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use sebtype_core::{trace::TraceSection, Field, RecentContext};
use sebtype_lm::{EnglishLm, Ranked, Word as LmWord};

use crate::decoder::T9Candidate;
use crate::unicode::{utf8_decode, utf8_encode};

use super::text::{ascii_apostrophes_str, desc_f32, lower_case, upper_case};
use super::{
    EnglishEngine, EnglishPaths, ReadyCallback, CONTEXT_CHARS, HOLD, NEXT_WORDS, RANK_WAIT,
};

pub(super) enum RankKind {
    Qwerty {
        typed: String,
        candidates: Vec<sebtype_lm::Candidate>,
        typed_is_word: bool,
        typed_is_learned: bool,
    },
    T9 {
        cap_start: bool,
        candidates: Vec<T9Candidate>,
        tail: Vec<String>,
    },
}

pub(super) struct RankJob {
    pub(super) context: String,
    pub(super) gen: u64,
    pub(super) kind: RankKind,
}

pub(super) struct WorkerState {
    pub(super) rank_wanted: Option<RankJob>,
    pub(super) ranked_words: Option<Ranked>,
    pub(super) ranked_gen: Option<u64>,
    pub(super) rank_pending: bool,
    pub(super) busy: bool,
    pub(super) busy_start: Option<Instant>,
    pub(super) busy_until: Option<Instant>,
    pub(super) ranking_gen: Option<u64>,
    pub(super) rank_time: Duration,
    pub(super) next_time: Duration,
    pub(super) stop: bool,
    pub(super) load_asked: bool,
    pub(super) load_tried: bool,
    pub(super) gen: u64,
    pub(super) next_gen: Option<u64>,
    pub(super) next_asked: Option<u64>,
    pub(super) next_wanted: Option<(String, u64)>,
    pub(super) next: Vec<LmWord>,
}

impl Default for WorkerState {
    fn default() -> Self {
        Self {
            rank_wanted: None,
            ranked_words: None,
            ranked_gen: None,
            rank_pending: false,
            busy: false,
            busy_start: None,
            busy_until: None,
            ranking_gen: None,
            rank_time: Duration::ZERO,
            next_time: Duration::ZERO,
            stop: false,
            load_asked: false,
            load_tried: false,
            gen: 0,
            next_gen: None,
            next_asked: None,
            next_wanted: None,
            next: Vec::new(),
        }
    }
}

impl WorkerState {
    pub(super) fn expected_in(&self, time: Duration) -> Duration {
        let left = if !self.busy {
            Duration::ZERO
        } else {
            let now = Instant::now();
            let until = self.busy_until.unwrap_or(now);
            let start = self.busy_start.unwrap_or(now);
            if until > now {
                until.saturating_duration_since(now)
            } else {
                until.saturating_duration_since(start)
            }
        };
        if self.busy && self.ranking_gen == Some(self.gen) {
            left
        } else {
            left.saturating_add(time)
        }
    }

    fn begin(&mut self, time: Duration, ranking: Option<u64>) -> Instant {
        let now = Instant::now();
        self.busy = true;
        self.busy_start = Some(now);
        self.busy_until = Some(now + time);
        self.ranking_gen = ranking;
        now
    }

    fn end_rank(&mut self, start: Instant) {
        self.busy = false;
        let took = start.elapsed();
        self.rank_time = if !self.rank_time.is_zero() {
            (self.rank_time + took) / 2
        } else {
            took
        };
    }

    fn end_next(&mut self, start: Instant) {
        self.busy = false;
        let took = start.elapsed();
        self.next_time = if !self.next_time.is_zero() {
            (self.next_time + took) / 2
        } else {
            took
        };
    }

    pub(super) fn posted(&mut self) -> Option<Ranked> {
        if !self.rank_pending || self.ranked_gen != Some(self.gen) {
            return None;
        }
        self.rank_pending = false;
        self.ranked_words.take()
    }
}

pub(super) struct SharedState {
    pub(super) mutex: Mutex<WorkerState>,
    pub(super) model_mutex: Mutex<Option<EnglishLm>>,
    pub(super) wake: Condvar,
    pub(super) ranked: Condvar,
    pub(super) model_ready: AtomicBool,
}

impl SharedState {
    pub(super) fn new() -> Self {
        Self {
            mutex: Mutex::new(WorkerState::default()),
            model_mutex: Mutex::new(None),
            wake: Condvar::new(),
            ranked: Condvar::new(),
            model_ready: AtomicBool::new(false),
        }
    }
}

pub(super) fn log_err(msg: std::fmt::Arguments<'_>) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{msg}");
}

pub(super) fn worker_loop(
    paths: EnglishPaths,
    ready: Option<ReadyCallback>,
    shared: Arc<SharedState>,
) {
    #[cfg(target_os = "android")]
    {
        extern "C" {
            fn setpriority(
                which: std::ffi::c_int,
                who: u32,
                prio: std::ffi::c_int,
            ) -> std::ffi::c_int;
        }
        const PRIO_PROCESS: std::ffi::c_int = 0;
        // SAFETY: `setpriority(PRIO_PROCESS, 0, 0)` requests normal `nice = 0` scheduling
        // priority for the calling worker thread on Android without accessing memory, so LM
        // threads share CPU fairly rather than yielding behind background apps while remaining
        // below UI (-10) and SebTypeEngine (-4).
        unsafe {
            let _ = setpriority(PRIO_PROCESS, 0, 0);
        }
    }

    let mut st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        while !st.stop
            && !(st.load_asked && !st.load_tried)
            && !((st.rank_wanted.is_some() || st.next_wanted.is_some())
                && shared.model_ready.load(AtomicOrdering::Acquire))
        {
            st = shared.wake.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        if st.stop {
            return;
        }
        if st.load_asked && !st.load_tried {
            st.load_tried = true;
            drop(st);
            let _trace = TraceSection::new(c"SebType load");
            let threads = if paths.threads > 0 {
                paths.threads
            } else {
                match thread::available_parallelism().map_or(1, |n| n.get()) {
                    0..=1 => 1,
                    2..=3 => 2,
                    4..=5 => 3,
                    _ => 4,
                }
            };
            match EnglishLm::open(
                &paths.model,
                threads,
                false,
                paths.model_offset,
                paths.model_length,
            ) {
                Ok(lm) => {
                    let mut guard = shared.model_mutex.lock().unwrap_or_else(|e| e.into_inner());
                    *guard = Some(lm);
                    shared.model_ready.store(true, AtomicOrdering::Release);
                }
                Err(e) => {
                    log_err(format_args!("sebtype: {e}"));
                }
            }
            st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            continue;
        }

        if let Some(r) = st.rank_wanted.take() {
            let rank_time = st.rank_time;
            let start = st.begin(rank_time, Some(r.gen));
            drop(st);

            let ranked_res: Result<Ranked, String> = {
                let _trace = TraceSection::new(c"SebType rank");
                let mut guard = shared.model_mutex.lock().unwrap_or_else(|e| e.into_inner());
                match guard.as_mut() {
                    None => Err("sebtype: model not loaded".to_owned()),
                    Some(lm) => match &r.kind {
                        RankKind::T9 {
                            cap_start,
                            candidates,
                            tail,
                        } => {
                            let mut lm_words = Vec::with_capacity(candidates.len());
                            for c in candidates {
                                let mut w = c.word.clone();
                                if *cap_start && !w.is_empty() {
                                    let mut cps = utf8_decode(&w);
                                    if !(cps.len() > 1
                                        && cps[1..].iter().any(|&cp| cp != lower_case(cp)))
                                    {
                                        cps[0] = upper_case(cps[0]);
                                        w = utf8_encode(&cps);
                                    }
                                }
                                lm_words.push(w);
                            }
                            lm.score_in_context(&r.context, &lm_words).map(|log_probs| {
                                let mut scores = vec![f32::NEG_INFINITY; candidates.len()];
                                for (i, c) in candidates.iter().enumerate() {
                                    let lp = log_probs.get(i).copied().unwrap_or(f32::NEG_INFINITY);
                                    let user_bonus = if c.from_user {
                                        if !c.from_main {
                                            2.5
                                        } else {
                                            0.6
                                        }
                                    } else {
                                        0.0
                                    };
                                    scores[i] = lp + 0.008 * (c.prob as f32) + user_bonus;
                                }
                                let mut order: Vec<usize> = (0..candidates.len()).collect();
                                order.sort_by(|&a, &b| desc_f32(scores[a], scores[b]));
                                let mut strip = Vec::with_capacity(order.len() + tail.len());
                                for idx in order {
                                    strip.push(candidates[idx].word.clone());
                                }
                                strip.extend(tail.iter().cloned());
                                let committed = strip.first().cloned().unwrap_or_default();
                                Ranked { strip, committed }
                            })
                        }
                        RankKind::Qwerty {
                            typed,
                            candidates,
                            typed_is_word,
                            typed_is_learned,
                        } => sebtype_lm::rank(
                            lm,
                            &r.context,
                            typed,
                            candidates,
                            *typed_is_word,
                            *typed_is_learned,
                        ),
                    },
                }
            };

            if !paths.rank_delay.is_zero() {
                thread::sleep(paths.rank_delay);
            }

            st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.end_rank(start);
            if r.gen != st.gen {
                continue;
            }
            match ranked_res {
                Ok(ranked) => {
                    st.ranked_words = Some(ranked);
                    st.ranked_gen = Some(r.gen);
                    shared.ranked.notify_all();
                    drop(st);
                    if let Some(ref cb) = ready {
                        cb();
                    }
                    st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                }
                Err(e) => {
                    log_err(format_args!("sebtype: {e}"));
                    st.rank_pending = false;
                    shared.ranked.notify_all();
                    drop(st);
                    if let Some(ref cb) = ready {
                        cb();
                    }
                    st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                }
            }
            continue;
        }

        if let Some((context, gen)) = st.next_wanted.take() {
            if gen != st.gen {
                continue;
            }
            let next_time = st.next_time;
            let start = st.begin(next_time, None);
            drop(st);

            let words_res: Result<Vec<LmWord>, String> = {
                let _trace = TraceSection::new(c"SebType next");
                let mut guard = shared.model_mutex.lock().unwrap_or_else(|e| e.into_inner());
                match guard.as_mut() {
                    None => Err("sebtype: model not loaded".to_owned()),
                    Some(lm) => lm.next_words(&context, NEXT_WORDS),
                }
            };

            st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.end_next(start);
            if gen != st.gen {
                continue;
            }
            match words_res {
                Ok(words) => {
                    st.next = words;
                    st.next_gen = Some(gen);
                    drop(st);
                    if let Some(ref cb) = ready {
                        cb();
                    }
                    st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                }
                Err(e) => {
                    log_err(format_args!("sebtype: {e}"));
                    st.next.clear();
                    st.next_gen = Some(gen);
                    drop(st);
                    if let Some(ref cb) = ready {
                        cb();
                    }
                    st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                }
            }
        }
    }
}

impl EnglishEngine {
    pub(super) fn holding(&self) -> bool {
        if self.t9_composing() {
            return false;
        }
        if self.composing_now() && self.decode_pending {
            return true;
        }
        if !self.shared.model_ready.load(AtomicOrdering::Acquire) {
            return false;
        }
        let st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        if self.composing_now() {
            return st.rank_pending
                && st.ranked_gen != Some(st.gen)
                && st.expected_in(st.rank_time) <= HOLD;
        }
        st.next_asked == Some(st.gen)
            && st.next_gen != Some(st.gen)
            && self.field == Field::Text
            && self.main.valid()
            && !self.at_email()
            && st.expected_in(st.next_time) <= HOLD
    }

    pub(super) fn effective_lm_context(&self) -> String {
        if self.field != Field::Text || self.recent_scope.is_empty() {
            return self.context.clone();
        }
        let Some(ref recent) = self.recent else {
            return self.context.clone();
        };
        let rec = recent.recent_text(&self.recent_scope, CONTEXT_CHARS);
        RecentContext::compose_context(&rec, &self.context, CONTEXT_CHARS)
    }

    pub(super) fn take_ranking(&mut self) {
        let ranked = {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.posted()
        };
        if let Some(r) = ranked {
            self.show_ranking(&r);
        }
    }

    pub(super) fn take_ranking_for_space(&mut self) {
        let _trace = TraceSection::new(c"SebType space");
        let outcome;
        let ranked = {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            if !st.rank_pending {
                outcome = if self.model_strip { c"ready" } else { c"none" };
            } else if st.ranked_gen == Some(st.gen) {
                outcome = c"ready";
            } else if st.expected_in(st.rank_time) > RANK_WAIT {
                outcome = c"skipped";
            } else {
                let (guard, res) = self
                    .shared
                    .ranked
                    .wait_timeout_while(st, RANK_WAIT, |s| {
                        s.rank_pending && s.ranked_gen != Some(s.gen)
                    })
                    .unwrap_or_else(|e| e.into_inner());
                st = guard;
                outcome = if !res.timed_out() || st.ranked_gen == Some(st.gen) {
                    c"waited"
                } else {
                    c"late"
                };
            }
            st.posted()
        };
        if let Some(r) = ranked {
            self.show_ranking(&r);
        }
        let _mark = TraceSection::new(outcome);
    }

    pub(super) fn show_ranking(&mut self, ranked: &Ranked) {
        if self.t9_composing() {
            self.show_t9(&ranked.strip, &[]);
            self.model_strip = true;
            return;
        }
        let mut strip = self.shortcuts.clone();
        strip.extend(ranked.strip.iter().cloned());
        let committed = if self.shortcuts.is_empty() {
            ranked.committed.clone()
        } else {
            ascii_apostrophes_str(&utf8_encode(&self.typed))
        };
        self.show(strip, committed);
        self.model_strip = true;
    }

    pub(super) fn changed(&mut self) {
        let wants_next = self.field == Field::Text
            && self.typed.is_empty()
            && self.t9_steps.is_empty()
            && (self.context.is_empty() || self.context.ends_with(' '));
        let next_ctx = if wants_next {
            Some(if self.context.is_empty() {
                String::new()
            } else {
                self.effective_lm_context()
            })
        } else {
            None
        };
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        st.gen = st.gen.wrapping_add(1);
        st.next.clear();
        if let Some(ctx) = next_ctx {
            let gen = st.gen;
            st.next_wanted = Some((ctx, gen));
            st.next_asked = Some(gen);
            if self.shared.model_ready.load(AtomicOrdering::Acquire) {
                self.shared.wake.notify_all();
            }
        }
    }

    pub(super) fn load_model(&self) {
        if self.paths.model.is_empty() || self.worker.is_none() {
            return;
        }
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        if st.load_asked {
            return;
        }
        st.load_asked = true;
        self.shared.wake.notify_all();
    }
}
