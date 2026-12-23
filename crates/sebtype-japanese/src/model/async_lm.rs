//! Background Japanese LM worker thread and async catch-up / result synchronization for
//! [`JapaneseModel`]. Apache-2.0, SebType.

use std::ffi::CStr;
use std::io::Write;
use std::sync::atomic::Ordering as AtomicOrd;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use sebtype_core::{trace::TraceSection, Candidate, Field, RecentContext, LIST_WAIT};
use sebtype_lm::JaLm;

use crate::dict::utf8_char_count;

use super::rerank::{rank_conversion, rank_list};
use super::state::{
    tail_utf8_chars, Item, Job, JobKind, WorkerResult, WorkerShared, CONTEXT_BYTES,
    LM_CONTEXT_MAX_CHARS, NEXT_WORDS,
};
use super::{JapaneseModel, JapaneseModelPaths, JapaneseRankDump, ReadyCallback};

pub(super) fn worker_loop(
    shared: Arc<WorkerShared>,
    paths: JapaneseModelPaths,
    ready: Option<ReadyCallback>,
) {
    #[cfg(target_os = "android")]
    {
        extern "C" {
            fn setpriority(which: i32, who: u32, prio: i32) -> i32;
        }
        // SAFETY: `setpriority(PRIO_PROCESS=0, 0, 0)` requests normal `nice = 0` scheduling
        // priority for the calling worker thread on Android without dereferencing memory, so LM
        // threads share CPU fairly rather than yielding behind background apps while remaining
        // below UI (-10) and SebTypeEngine (-4).
        unsafe {
            let _ = setpriority(0, 0, 0);
        }
    }

    let mut model: Option<JaLm> = {
        let _trace = TraceSection::new(c"SebType ja load");
        if !paths.model.is_empty() {
            let threads = paths.threads.max(1) as usize;
            match JaLm::open(
                &paths.model,
                threads,
                paths.polling,
                paths.model_offset,
                paths.model_length,
            ) {
                Ok(mut lm) => {
                    if paths.next_words {
                        lm.set_context_budget(128, 256);
                    } else {
                        lm.set_context_budget(192, 320);
                    }
                    Some(lm)
                }
                Err(e) => {
                    let _ = writeln!(std::io::stderr(), "sebtype: {e}");
                    None
                }
            }
        } else {
            None
        }
    };

    let mut guard = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
    guard.loading = false;
    guard.model = model.is_some();
    shared.done.notify_all();
    let Some(ref mut lm) = model else {
        let held = guard.asked_rev == Some(shared.rev_now.load(AtomicOrd::Relaxed));
        drop(guard);
        if held {
            if let Some(ref cb) = ready {
                cb();
            }
        }
        return;
    };

    {
        let s = Arc::clone(&shared);
        lm.set_stale_check(move || {
            s.rev_now.load(AtomicOrd::Relaxed) != s.working.load(AtomicOrd::Relaxed)
        });
    }

    loop {
        while !guard.stop && guard.wanted.is_none() && !guard.trim_wanted {
            guard = shared.wake.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
        if guard.stop {
            return;
        }
        if guard.wanted.is_none() && guard.trim_wanted {
            guard.trim_wanted = false;
            drop(guard);
            lm.trim();
            guard = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            continue;
        }
        guard.trim_wanted = false;
        let job = guard.wanted.take().unwrap();
        shared.working.store(job.rev, AtomicOrd::Relaxed);
        drop(guard);

        let mut res = WorkerResult {
            kind: job.kind,
            items: Vec::new(),
            conversion: None,
        };
        let mut dump = job.dump.then(JapaneseRankDump::default);

        let run_res: Result<(), String> = (|| match job.kind {
            JobKind::Prime => lm.prime(&job.context),
            JobKind::NextWords => {
                let _trace = TraceSection::new(c"SebType ja next");
                let words = if !job.base_texts.is_empty() {
                    lm.next_words_fast(&job.context, &job.base_texts, NEXT_WORDS)?
                } else {
                    lm.next_words(&job.context, NEXT_WORDS)?
                };
                for w in words {
                    res.items.push(Item {
                        candidate: Candidate::new(w.text),
                        base_idx: None,
                        reading: String::new(),
                        learnable: false,
                    });
                }
                Ok(())
            }
            JobKind::Conversion => {
                let _trace = TraceSection::new(c"SebType ja convert");
                res.conversion = Some(rank_conversion(
                    lm,
                    &paths,
                    &shared.rev_now,
                    &job,
                    dump.as_mut(),
                )?);
                Ok(())
            }
            JobKind::List => {
                let _trace = TraceSection::new(c"SebType ja rank");
                res.items = rank_list(lm, &paths, &shared.rev_now, &job, dump.as_mut())?;
                Ok(())
            }
        })();

        if let Err(e) = run_res {
            let _ = writeln!(std::io::stderr(), "sebtype: {e}");
            res = WorkerResult {
                kind: job.kind,
                items: Vec::new(),
                conversion: None,
            };
            dump = None;
        }

        if let Some(ref d) = dump {
            if job.rev == shared.rev_now.load(AtomicOrd::Relaxed) {
                if let Some(ref on_dump) = paths.on_dump {
                    on_dump(d);
                }
            }
        }

        // Only apply test rank_delay to active non-Prime jobs so a superseded context prime does
        // not stall subsequent conversion/list work on slow CI runners.
        if !paths.rank_delay.is_zero()
            && job.kind != JobKind::Prime
            && job.rev == shared.rev_now.load(AtomicOrd::Relaxed)
        {
            thread::sleep(paths.rank_delay);
        }

        guard = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        if job.rev != shared.rev_now.load(AtomicOrd::Relaxed) {
            continue;
        }
        guard.result = res;
        guard.result_rev = Some(job.rev);
        if guard.asked_rev == Some(job.rev) {
            guard.wait_from = None;
        }
        shared.results.fetch_add(1, AtomicOrd::Relaxed);
        shared.done.notify_all();
        let notify_ready = job.kind != JobKind::Prime;
        drop(guard);
        if notify_ready {
            if let Some(ref cb) = ready {
                cb();
            }
        }
        guard = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
    }
}

impl JapaneseModel {
    pub(super) fn effective_lm_context(&self) -> String {
        if self.field != Field::Text || self.recent_scope.is_empty() {
            return self.lm_context.clone();
        }
        let Some(ref recent) = self.recent else {
            return self.lm_context.clone();
        };
        if utf8_char_count(&self.lm_context) >= LM_CONTEXT_MAX_CHARS {
            return self.lm_context.clone();
        }
        let rec = recent.recent_text(&self.recent_scope, CONTEXT_BYTES);
        if rec.is_empty() {
            return self.lm_context.clone();
        }
        tail_utf8_chars(
            &RecentContext::compose_context(&rec, &self.lm_context, CONTEXT_BYTES),
            LM_CONTEXT_MAX_CHARS,
        )
    }

    pub(super) fn conversion_pending(&self) -> bool {
        let st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        st.asked_kind == JobKind::Conversion && WorkerShared::coming(&st, self.rev)
    }

    pub(super) fn catch_up(&mut self, name: &CStr) {
        {
            let _trace = TraceSection::new(name);
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            let outcome = if st.result_rev == Some(self.rev) {
                c"ready"
            } else if !WorkerShared::holding(&st, self.rev) {
                c"skipped"
            } else {
                let deadline = st.wait_from.unwrap() + LIST_WAIT;
                while WorkerShared::coming(&st, self.rev) {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    let (new_st, res) = self
                        .shared
                        .done
                        .wait_timeout(st, deadline - now)
                        .unwrap_or_else(|e| e.into_inner());
                    st = new_st;
                    if res.timed_out() {
                        break;
                    }
                }
                if WorkerShared::coming(&st, self.rev) {
                    c"late"
                } else {
                    c"waited"
                }
            };
            let _mark = TraceSection::new(outcome);
        }
        let needs_list = match self.base.as_bridge() {
            None => true,
            Some(b) => b.is_touch(),
        };
        if needs_list {
            let ps = self.base.as_engine_mut().page_size().max(1);
            self.list(ps + 1, true);
        }
    }

    pub(super) fn sync_applied(&mut self) {
        let in_conv = self.base.as_bridge().is_some_and(|b| b.in_conversion());
        if !in_conv || self.applied_conversion_rev == Some(self.rev) {
            return;
        }
        let conv = {
            let st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            if st.result_rev == Some(self.rev) && st.result.kind == JobKind::Conversion {
                st.result.conversion.clone()
            } else {
                None
            }
        };
        let Some(conv) = conv else {
            return;
        };
        self.applied_conversion_rev = Some(self.rev);
        if let Some(bridge) = self.base.as_bridge_mut() {
            if conv.win_index.is_some() && !conv.segments.is_empty() {
                bridge.apply_conversion_result(conv.segments, conv.first_seg_boost);
            } else if !conv.generated_surface.is_empty() {
                bridge.apply_generated_conversion(conv.generated_surface, conv.first_seg_boost);
            }
        }
    }

    pub(super) fn want(&mut self, job: Option<Job>) {
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        let asked = job.is_some();
        let kind = job.as_ref().map_or(JobKind::List, |j| j.kind);
        st.wanted = job;
        self.shared.rev_now.store(self.rev, AtomicOrd::Relaxed);
        if !asked {
            st.wait_from = None;
            return;
        }
        st.asked_rev = Some(self.rev);
        st.asked_kind = kind;
        if st.wait_from.is_none() {
            st.wait_from = Some(Instant::now());
        }
        let before = self.shared.results.load(AtomicOrd::Relaxed);
        self.shared.wake.notify_all();
        if self.paths.synchronous {
            while !((st.result_rev == Some(self.rev)
                && self.shared.results.load(AtomicOrd::Relaxed) != before)
                || (!st.loading && !st.model))
            {
                st = self.shared.done.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}
