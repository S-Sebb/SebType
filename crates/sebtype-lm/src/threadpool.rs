//! Persistent threadpool with race-free all-worker barrier, Android nice 0 priority,
//! bounded 64,000-iter lock-free spin, Dekker `SeqCst` condvar barrier, and panic-safe
//! worker propagation (zero missed wakeups, zero deadlock on worker panic).
//! Apache-2.0, SebType.

use std::any::Any;
use std::cell::{Cell, UnsafeCell};
use std::marker::PhantomData;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{fence, AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use crate::sys;

const MAX_WAIT_SPINS: usize = 64_000;
const MAX_WORKER_SPINS: usize = 64_000;

#[inline(always)]
fn cpu_relax() {
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: `yield` is an architectural hint with no memory, stack, or flag side effects.
        // We intentionally emit `yield` instead of `std::hint::spin_loop()`, which lowers to `isb`
        // on AArch64 (~30-40 cycles/iter pipeline flush vs ~1 cycle/iter for `yield`), stretching
        // the 64,000-iteration spin window from ~50 us to ~2-4 ms and preventing worker sleep.
        unsafe {
            core::arch::asm!("yield", options(nomem, nostack, preserves_flags));
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        std::hint::spin_loop();
    }
}

struct TaskSlot {
    trampoline: fn(*const (), usize, usize),
    data: *const (),
    total: usize,
    active_parts: usize,
}

fn noop_trampoline(_: *const (), _: usize, _: usize) {}

struct Shared {
    num_threads: usize,
    polling: bool,
    mutex: Mutex<()>,
    wake_cv: Condvar,
    done_cv: Condvar,

    generation: AtomicU64,
    remaining: AtomicI32,
    sleeping: AtomicI32,
    caller_waiting: AtomicBool,
    batch_active: AtomicBool,
    stop: AtomicBool,
    has_worker_panic: AtomicBool,

    task: UnsafeCell<TaskSlot>,
    worker_panic: Mutex<Option<Box<dyn Any + Send + 'static>>>,
}

// SAFETY: `task` is only written by the exclusive `&mut ThreadPool` caller while `remaining == 0`
// (before incrementing `generation` with `SeqCst`), and only read by workers between
// observing the new `generation` (`Acquire`/`SeqCst`) and decrementing `remaining` (`SeqCst`).
unsafe impl Sync for Shared {}
// SAFETY: `Shared` owns no thread-affine state; all cross-thread transfers synchronize via atomics/mutex.
unsafe impl Send for Shared {}

/// Persistent threadpool (`Send`, `!Sync`). Requires `&mut self` for submission so safe callers
/// cannot race on the task slot.
pub struct ThreadPool {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
    _not_sync: PhantomData<Cell<()>>,
}

pub struct ScopedBatch<'a> {
    pool: &'a mut ThreadPool,
}

impl<'a> ScopedBatch<'a> {
    pub fn new(pool: &'a mut ThreadPool) -> Self {
        pool.begin_batch();
        Self { pool }
    }

    #[inline]
    pub fn num_threads(&self) -> usize {
        self.pool.num_threads()
    }

    #[inline]
    pub fn parallel_for<F>(&mut self, total: usize, min_grain: usize, f: F)
    where
        F: Fn(usize, usize) + Sync,
    {
        self.pool.parallel_for(total, min_grain, f);
    }
}

impl Drop for ScopedBatch<'_> {
    fn drop(&mut self) {
        self.pool.end_batch();
    }
}

impl ThreadPool {
    pub fn new(num_threads: usize, polling: bool) -> Self {
        let num_threads = num_threads.max(1);
        let shared = Arc::new(Shared {
            num_threads,
            polling,
            mutex: Mutex::new(()),
            wake_cv: Condvar::new(),
            done_cv: Condvar::new(),
            generation: AtomicU64::new(0),
            remaining: AtomicI32::new(0),
            sleeping: AtomicI32::new(0),
            caller_waiting: AtomicBool::new(false),
            batch_active: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            has_worker_panic: AtomicBool::new(false),
            task: UnsafeCell::new(TaskSlot {
                trampoline: noop_trampoline,
                data: std::ptr::null(),
                total: 0,
                active_parts: 0,
            }),
            worker_panic: Mutex::new(None),
        });

        let mut workers = Vec::with_capacity(num_threads - 1);
        for i in 1..num_threads {
            let s = Arc::clone(&shared);
            workers.push(thread::spawn(move || worker_loop(s, i)));
        }
        Self {
            shared,
            workers,
            _not_sync: PhantomData,
        }
    }

    #[inline]
    pub fn num_threads(&self) -> usize {
        self.shared.num_threads
    }

    pub fn begin_batch(&mut self) {
        if self.shared.num_threads <= 1 {
            return;
        }
        {
            let _lock = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            self.shared.batch_active.store(true, Ordering::Release);
        }
        self.shared.wake_cv.notify_all();
    }

    pub fn end_batch(&mut self) {
        if self.shared.num_threads <= 1 {
            return;
        }
        self.shared.batch_active.store(false, Ordering::Release);
    }

    /// Runs `f(begin, end)` across contiguous partitions of `[0, total)`.
    /// Calling thread executes partition 0; `N` threads spawns `N - 1` background workers.
    /// If any worker panics, all partitions still drain before the panic is propagated to the caller.
    pub fn parallel_for<F>(&mut self, total: usize, min_grain: usize, f: F)
    where
        F: Fn(usize, usize) + Sync,
    {
        if total == 0 {
            return;
        }
        let min_grain = min_grain.max(1);
        if self.shared.num_threads <= 1 || total <= min_grain {
            f(0, total);
            return;
        }
        let parts = self.shared.num_threads.min(total.div_ceil(min_grain));
        if parts <= 1 {
            f(0, total);
            return;
        }

        fn call_fn<F: Fn(usize, usize) + Sync>(ptr: *const (), begin: usize, end: usize) {
            // SAFETY: `ptr` points to the live `F: Sync` closure on `parallel_for`'s stack frame;
            // `WaitGuard` guarantees all workers complete before `f` is dropped or popped.
            let f = unsafe { &*(ptr as *const F) };
            f(begin, end);
        }

        // Clear any stale panic slot before launching a new generation.
        if self.shared.has_worker_panic.load(Ordering::Acquire) {
            self.shared.has_worker_panic.swap(false, Ordering::AcqRel);
            *self
                .shared
                .worker_panic
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }

        let num_workers = (self.shared.num_threads - 1) as i32;
        let in_batch = self.shared.batch_active.load(Ordering::Relaxed);

        // SAFETY: `&mut self` guarantees single caller and `remaining == 0` guarantees no worker reads `task`.
        unsafe {
            *self.shared.task.get() = TaskSlot {
                trampoline: call_fn::<F>,
                data: (&f as *const F) as *const (),
                total,
                active_parts: parts,
            };
        }
        self.shared.remaining.store(num_workers, Ordering::Release);

        // Guard ensures all workers finish before returning (even if partition 0 panics),
        // so workers can never dereference a popped stack frame.
        struct WaitGuard<'a> {
            shared: &'a Shared,
            in_batch: bool,
        }
        impl Drop for WaitGuard<'_> {
            fn drop(&mut self) {
                wait_for_workers(self.shared, self.in_batch);
            }
        }
        let guard = WaitGuard {
            shared: &self.shared,
            in_batch,
        };

        if in_batch {
            self.shared.generation.fetch_add(1, Ordering::SeqCst);
            if self.shared.sleeping.load(Ordering::SeqCst) > 0 {
                let _lock = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                self.shared.wake_cv.notify_all();
            }
        } else {
            {
                let _lock = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                self.shared.generation.fetch_add(1, Ordering::SeqCst);
            }
            self.shared.wake_cv.notify_all();
        }

        // Calling thread executes partition 0.
        let end0 = total / parts;
        let main_res = catch_unwind(AssertUnwindSafe(|| f(0, end0)));

        // Explicitly wait for all background workers before inspecting panics or returning.
        drop(guard);

        let worker_err = if self.shared.has_worker_panic.load(Ordering::Acquire) {
            self.shared.has_worker_panic.swap(false, Ordering::AcqRel);
            self.shared
                .worker_panic
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
        } else {
            None
        };
        if let Err(payload) = main_res {
            resume_unwind(payload);
        }
        if let Some(payload) = worker_err {
            resume_unwind(payload);
        }
    }
}

fn wait_for_workers(shared: &Shared, in_batch: bool) {
    if in_batch || shared.polling {
        let mut spins = 0usize;
        while shared.remaining.load(Ordering::Acquire) > 0 {
            spins += 1;
            if spins >= MAX_WAIT_SPINS {
                let mut lock = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                // Dekker SeqCst swap + fence guarantees full store-load barrier even under binary translators.
                shared.caller_waiting.swap(true, Ordering::SeqCst);
                fence(Ordering::SeqCst);
                while shared.remaining.load(Ordering::SeqCst) != 0 {
                    lock = shared.done_cv.wait(lock).unwrap_or_else(|e| e.into_inner());
                }
                shared.caller_waiting.store(false, Ordering::Relaxed);
                break;
            }
            cpu_relax();
        }
    } else if shared.remaining.load(Ordering::Acquire) > 0 {
        let mut lock = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        shared.caller_waiting.swap(true, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        while shared.remaining.load(Ordering::SeqCst) != 0 {
            lock = shared.done_cv.wait(lock).unwrap_or_else(|e| e.into_inner());
        }
        shared.caller_waiting.store(false, Ordering::Relaxed);
    }
}

fn worker_loop(shared: Arc<Shared>, worker_idx: usize) {
    sys::set_worker_nice();
    let mut seen_gen = 0u64;
    loop {
        let mut gen = shared.generation.load(Ordering::Acquire);
        if gen == seen_gen {
            let mut spins = 0usize;
            let mut slept_in_batch = false;
            while gen == seen_gen && !shared.stop.load(Ordering::Acquire) {
                let can_spin = (shared.batch_active.load(Ordering::Acquire) && !slept_in_batch)
                    || shared.polling;
                if can_spin && spins < MAX_WORKER_SPINS {
                    spins += 1;
                    cpu_relax();
                } else {
                    let mut lock = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                    shared.sleeping.fetch_add(1, Ordering::SeqCst);
                    fence(Ordering::SeqCst);
                    if spins >= MAX_WORKER_SPINS && shared.batch_active.load(Ordering::Acquire) {
                        slept_in_batch = true;
                    }
                    loop {
                        gen = shared.generation.load(Ordering::SeqCst);
                        if shared.stop.load(Ordering::Acquire)
                            || (!slept_in_batch && shared.batch_active.load(Ordering::Acquire))
                            || gen != seen_gen
                        {
                            break;
                        }
                        lock = shared.wake_cv.wait(lock).unwrap_or_else(|e| e.into_inner());
                    }
                    shared.sleeping.fetch_sub(1, Ordering::Relaxed);
                    drop(lock);
                    if shared.stop.load(Ordering::Acquire) {
                        return;
                    }
                    if gen != seen_gen {
                        break;
                    }
                    // Woke because batch_active became true: reset spin budget and wait for next generation.
                    spins = 0;
                    continue;
                }
                gen = shared.generation.load(Ordering::Acquire);
            }
        }
        if shared.stop.load(Ordering::Acquire) {
            return;
        }
        seen_gen = gen;

        // SAFETY: Caller wrote `task` before incrementing `generation` and won't modify or drop
        // its closure until `remaining` reaches 0.
        let (trampoline, data, total, parts) = unsafe {
            let slot = &*shared.task.get();
            (slot.trampoline, slot.data, slot.total, slot.active_parts)
        };
        if worker_idx < parts {
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
                let begin = ((total as u128) * (worker_idx as u128) / (parts as u128)) as usize;
                let end = ((total as u128) * ((worker_idx + 1) as u128) / (parts as u128)) as usize;
                trampoline(data, begin, end);
            })) {
                let mut slot = shared
                    .worker_panic
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if slot.is_none() {
                    *slot = Some(payload);
                }
                drop(slot);
                shared.has_worker_panic.store(true, Ordering::Release);
            }
        }
        if shared.remaining.fetch_sub(1, Ordering::SeqCst) == 1
            && (shared.caller_waiting.load(Ordering::SeqCst)
                || (!shared.batch_active.load(Ordering::Acquire) && !shared.polling))
        {
            let _lock = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            shared.done_cv.notify_one();
        }
    }
}

impl Drop for ThreadPool {
    fn drop(&mut self) {
        if !self.workers.is_empty() {
            {
                let _lock = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                self.shared.batch_active.store(false, Ordering::Release);
                self.shared.stop.store(true, Ordering::Release);
                self.shared.generation.fetch_add(1, Ordering::Release);
            }
            self.shared.wake_cv.notify_all();
            for handle in self.workers.drain(..) {
                let _ = handle.join();
            }
        }
    }
}
