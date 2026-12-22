// SebType on Windows: the server's one core, which every app's connection takes in turn, and the
// work a reply leaves for later (#674). Portable Rust port of windows/src/gate.h.
// Apache-2.0, SebType.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use sebtype_core::Lang;

use crate::protocol::{Op, Request};

struct JobState {
    waiting: i32,
    posted: bool,
    suggest: bool,
    warm: Lang,
    stop: bool,
}

/// Serializes access to the server's shared core across concurrent named-pipe connections while
/// running post-reply background work (suggestions / warming) on a dedicated worker thread (#674).
pub struct CoreGate<T: Send + 'static> {
    core: Arc<Mutex<T>>,
    jobs: Arc<(Mutex<JobState>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl<T: Send + 'static> CoreGate<T> {
    /// Creates a gate guarding `core`. `later(state, suggest, warm)` runs on the worker thread with
    /// the core lock held.
    pub fn new<F>(core: Arc<Mutex<T>>, later: F) -> Self
    where
        F: Fn(&mut T, bool, Lang) + Send + 'static,
    {
        let jobs = Arc::new((
            Mutex::new(JobState {
                waiting: 0,
                posted: false,
                suggest: false,
                warm: Lang::English,
                stop: false,
            }),
            Condvar::new(),
        ));
        let worker_core = Arc::clone(&core);
        let worker_jobs = Arc::clone(&jobs);
        let worker = thread::spawn(move || {
            let (lock, wake) = &*worker_jobs;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                while !st.stop && !st.posted {
                    st = wake.wait(st).unwrap_or_else(|e| e.into_inner());
                }
                if st.stop {
                    return;
                }
                // Requests already waiting for the core go first: a key makes the work out of date
                // or leaves its own. Wait at most 50 ms so a stream of requests cannot starve it.
                if st.waiting > 0 {
                    let (guard, _) = wake
                        .wait_timeout_while(st, Duration::from_millis(50), |s| {
                            !s.stop && s.waiting > 0
                        })
                        .unwrap_or_else(|e| e.into_inner());
                    st = guard;
                    if st.stop {
                        return;
                    }
                }
                let suggest = std::mem::replace(&mut st.suggest, false);
                let warm = std::mem::replace(&mut st.warm, Lang::English);
                st.posted = false;
                drop(st);
                {
                    let mut guard = worker_core.lock().unwrap_or_else(|e| e.into_inner());
                    later(&mut guard, suggest, warm);
                }
                st = lock.lock().unwrap_or_else(|e| e.into_inner());
            }
        });
        Self {
            core,
            jobs,
            worker: Some(worker),
        }
    }

    /// Acquires the core lock for `q`. Returns `None` for a `Refresh` from a post-#674 TIP
    /// (`q.thread != 0`) when the core is currently busy, so the caller can answer `pending = true`
    /// without blocking the app's UI thread.
    pub fn enter(&self, q: &Request) -> Option<MutexGuard<'_, T>> {
        if q.op == Op::Refresh && q.thread != 0 {
            return match self.core.try_lock() {
                Ok(guard) => Some(guard),
                Err(std::sync::TryLockError::WouldBlock) => None,
                Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
            };
        }
        self.adjust_waiting(1);
        let guard = self.core.lock().unwrap_or_else(|e| e.into_inner());
        self.adjust_waiting(-1);
        Some(guard)
    }

    /// Schedules post-reply background work on the worker thread. Coalesces duplicate requests.
    pub fn later(&self, suggest: bool, warm: Lang) {
        if !suggest && warm == Lang::English {
            return;
        }
        let (lock, wake) = &*self.jobs;
        {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.suggest = st.suggest || suggest;
            if warm != Lang::English {
                st.warm = warm;
            }
            st.posted = true;
        }
        wake.notify_all();
    }

    /// Direct lock access for non-request callers (e.g. foreground hook, maintenance thread, shutdown).
    pub fn lock(&self) -> MutexGuard<'_, T> {
        self.core.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn adjust_waiting(&self, by: i32) {
        let (lock, wake) = &*self.jobs;
        {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.waiting += by;
        }
        if by < 0 {
            wake.notify_all();
        }
    }
}

impl<T: Send + 'static> Drop for CoreGate<T> {
    fn drop(&mut self) {
        let (lock, wake) = &*self.jobs;
        {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.stop = true;
        }
        wake.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}
