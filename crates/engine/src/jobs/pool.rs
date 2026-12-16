//! A persistent worker pool with scoped, borrow-friendly job submission.
//!
//! [`JobPool`] owns a fixed set of worker threads and a shared FIFO queue.
//! [`JobPool::scope`] accepts closures that borrow local data and returns only
//! after every submitted job (and every job those jobs spawn) has completed.
//! Panics are captured per job and re-thrown on the thread that called `scope`
//! once all jobs have finished.
//!
//! Under `--cfg loom` the synchronization primitives come from `loom` instead
//! of `std`, so the protocol can be model-checked (see `loom_tests.rs`).

#![allow(unexpected_cfgs)]

use std::any::Any;
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

#[cfg(not(loom))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(loom))]
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
#[cfg(not(loom))]
use std::thread::{self, JoinHandle};

#[cfg(loom)]
use loom::sync::atomic::{AtomicBool, Ordering};
#[cfg(loom)]
use loom::sync::{Arc, Condvar, Mutex, MutexGuard};
#[cfg(loom)]
use loom::thread::{self, JoinHandle};

/// A boxed job. The queue only ever holds `'static` jobs; [`Scope::spawn`]
/// erases the scope lifetime after proving the job cannot outlive the scope.
type Job = Box<dyn FnOnce() + Send + 'static>;

/// Panic payload captured from a job.
type PanicPayload = Box<dyn Any + Send + 'static>;

/// Sentinel for a closed scope: once set, no job can still be outstanding and
/// [`Scope::spawn`] refuses further work.
const CLOSED: usize = usize::MAX;

/// Locks `mutex`, recovering the value if another thread panicked while
/// holding it. Job panics never poison these locks (the wrapper catches them
/// and the completion guard recovers), so this is only a defensive fallback.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

mod depth;
mod scope;

use depth::{job_depth, JobDepthGuard};

/// Shared FIFO queue plus the number of jobs currently executing.
///
/// `running` is only read or written while holding `PoolInner::queue`'s mutex,
/// so a helper deciding whether it may run a job cannot race a worker starting
/// one.
struct Queue {
    jobs: VecDeque<Job>,
    running: usize,
}

struct PoolInner {
    queue: Mutex<Queue>,
    /// Workers wait here for new jobs.
    ready: Condvar,
    /// Scope bodies wait here for completions (or newly queued work they may
    /// have to run themselves). Shared by all scopes because it is also
    /// signalled when a job is *enqueued*, not only when one finishes.
    progress: Condvar,
    shutdown: AtomicBool,
    /// First panic that escaped a job wrapper (an internal invariant breach,
    /// not a user panic, which the wrapper handles itself).
    ///
    /// Pool-wide by design and only consulted after a scope's work is
    /// complete: a payload stored here is re-raised by whichever scope ends
    /// next, which may be a different one. Best-effort attribution is the
    /// price of the ordering that keeps a scope from missing its own panic
    /// (the wrapper must decrement the reservation before the payload becomes
    /// visible, or a scope can observe zero pending first - the loom model
    /// catches exactly that), so this slot is a last resort, not a per-scope
    /// record. Reaching it already means an internal invariant was violated.
    worker_panic: Mutex<Option<PanicPayload>>,
}

struct ScopeState {
    /// Outstanding jobs plus one reservation for the scope body itself, or
    /// [`CLOSED`] once the scope has returned.
    pending: Mutex<usize>,
    /// First panic payload captured by any job in this scope.
    panic: Mutex<Option<PanicPayload>>,
}

/// Releases one reservation when a job ends, even if it unwinds.
///
/// Placed inside the job wrapper, so a panic in the wrapper's own bookkeeping
/// still decrements `pending`; otherwise a dead worker could leave a scope
/// waiting forever.
struct JobCompletion {
    state: Arc<ScopeState>,
    inner: Arc<PoolInner>,
}

impl Drop for JobCompletion {
    fn drop(&mut self) {
        // Lock order everywhere is queue -> pending (see `scope`), so a waiter
        // that is about to sleep cannot miss this notification: it holds the
        // queue lock until `Condvar::wait` releases it atomically.
        let queue = lock(&self.inner.queue);
        let mut pending = lock(&self.state.pending);
        debug_assert!(*pending != CLOSED && *pending > 0);
        *pending -= 1;
        drop(pending);
        self.inner.progress.notify_all();
        drop(queue);
    }
}

/// A fixed-size pool of worker threads owned by the caller.
///
/// There is no global pool: create one where the parallel work happens and
/// [`JobPool::shutdown`] (or dropping it) joins the workers.
pub struct JobPool {
    inner: Arc<PoolInner>,
    handles: Vec<JoinHandle<()>>,
    workers: usize,
}

impl JobPool {
    /// Creates a pool with `workers` threads (clamped to at least one).
    ///
    /// # Panics
    ///
    /// Panics if a worker thread cannot be spawned; use [`JobPool::try_new`]
    /// to handle that case.
    pub fn new(workers: usize) -> Self {
        Self::try_new(workers).expect("failed to spawn job worker")
    }

    /// Fallible [`JobPool::new`]: returns the spawn error instead of panicking.
    ///
    /// If a worker cannot be spawned, every already-spawned worker is stopped
    /// and joined before returning, so a failed construction leaks no threads.
    pub fn try_new(workers: usize) -> std::io::Result<Self> {
        let workers = workers.max(1);
        let inner = Arc::new(PoolInner {
            queue: Mutex::new(Queue {
                jobs: VecDeque::new(),
                running: 0,
            }),
            ready: Condvar::new(),
            progress: Condvar::new(),
            shutdown: AtomicBool::new(false),
            worker_panic: Mutex::new(None),
        });
        let mut handles = Vec::with_capacity(workers);
        for index in 0..workers {
            let worker_inner = Arc::clone(&inner);
            let spawned = thread::Builder::new()
                .name(format!("notmacro-job-{index}"))
                .spawn(move || worker_loop(&worker_inner, workers));
            match spawned {
                Ok(handle) => handles.push(handle),
                Err(error) => {
                    // Stop the workers we already started and wait for them.
                    {
                        let _queue = lock(&inner.queue);
                        inner.shutdown.store(true, Ordering::SeqCst);
                    }
                    inner.ready.notify_all();
                    for handle in handles {
                        let _ = handle.join();
                    }
                    return Err(error);
                }
            }
        }
        Ok(Self {
            inner,
            handles,
            workers,
        })
    }

    /// Number of worker threads in this pool.
    pub fn workers(&self) -> usize {
        self.workers
    }

    /// Stops the pool, draining queued jobs and joining every worker.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if self.handles.is_empty() {
            // Already stopped: `shutdown` consumes the pool and `Drop` then
            // runs again, so the flag/store/join work must happen only once.
            return;
        }
        // Set the flag while holding the queue lock so a worker cannot check
        // it, then miss the notification, and wait forever.
        {
            let _queue = lock(&self.inner.queue);
            self.inner.shutdown.store(true, Ordering::SeqCst);
        }
        self.inner.ready.notify_all();
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }

    /// Runs `f` with a [`Scope`] and waits for every job it spawns.
    ///
    /// Jobs submitted through the scope may borrow data that lives at least as
    /// long as the `scope` call. Jobs may spawn further jobs (or open nested
    /// scopes), so the call returns only once the whole descendant tree has
    /// completed. The first panic from the scope body or from a job is resumed
    /// on the caller after all jobs have finished.
    ///
    /// While waiting, the caller helps run queued jobs. A top-level caller does
    /// so only while fewer than `workers` jobs are executing, so helping never
    /// raises real parallelism above the pool size. A caller that is itself
    /// inside a job (a nested scope) may exceed that count by one, because its
    /// own job occupies a slot while it is blocked here; without that a
    /// one-worker pool could deadlock.
    pub fn scope<'scope, F, R>(&self, f: F) -> R
    where
        F: FnOnce(&Scope<'scope>) -> R,
    {
        let state = Arc::new(ScopeState {
            pending: Mutex::new(1),
            panic: Mutex::new(None),
        });
        let scope = Scope {
            inner: Arc::clone(&self.inner),
            state: Arc::clone(&state),
            marker: PhantomData,
        };
        let body = catch_unwind(AssertUnwindSafe(|| f(&scope)));
        {
            // Release the body's reservation.
            let mut pending = lock(&state.pending);
            *pending -= 1;
        }
        // Wait until every job and descendant has finished. While waiting we
        // help run queued work, so nested scopes cannot deadlock on a small
        // pool. The wait uses the queue mutex, and every push/completion
        // signals it, so there is no lost wakeup and no timeout is needed.
        loop {
            let mut queue = lock(&self.inner.queue);
            // A top-level caller only helps when a worker slot is free:
            // helping must not raise real parallelism above `workers`. A
            // thread already inside a job (nested scope) must always be
            // allowed to help, because its own job occupies a slot while it
            // is blocked here.
            let may_help = queue.running < self.workers || job_depth() > 0;
            let job = if may_help {
                queue.jobs.pop_front()
            } else {
                None
            };
            if let Some(job) = job {
                queue.running += 1;
                drop(queue);
                run_job(&self.inner, job);
                finish_job(&self.inner);
                continue;
            }
            let mut pending = lock(&state.pending);
            if *pending == 0 {
                *pending = CLOSED;
                break;
            }
            drop(pending);
            drop(
                self.inner
                    .progress
                    .wait(queue)
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
            );
        }

        let body = match body {
            Ok(value) => value,
            Err(payload) => {
                // The body's own panic is the primary cause; drop any job one.
                let _ = lock(&state.panic).take();
                // Attribute a leftover wrapper panic to this failed scope, so
                // an unrelated later scope does not re-raise it.
                let _ = lock(&self.inner.worker_panic).take();
                resume_unwind(payload);
            }
        };
        if let Some(payload) = lock(&state.panic).take() {
            let _ = lock(&self.inner.worker_panic).take();
            resume_unwind(payload);
        }
        // A wrapper panic is an internal invariant breach. It is reported only
        // after this scope's work is complete, so it can never truncate a
        // borrow that other jobs still rely on.
        if let Some(payload) = lock(&self.inner.worker_panic).take() {
            resume_unwind(payload);
        }
        body
    }
}

impl Drop for JobPool {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A handle to the jobs of one [`JobPool::scope`] call.
///
/// A scope is [`Clone`] so a job can keep spawning descendants. It is invariant
/// in `'scope`, which is what makes the lifetime erasure in [`Scope::spawn`]
/// sound.
pub struct Scope<'scope> {
    inner: Arc<PoolInner>,
    state: Arc<ScopeState>,
    marker: PhantomData<&'scope mut &'scope ()>,
}

fn push(inner: &PoolInner, job: Job) {
    let mut queue = lock(&inner.queue);
    queue.jobs.push_back(job);
    inner.ready.notify_one();
    // Wake scope bodies: one of them may have to run this job itself when the
    // pool is small (or every worker is busy waiting in a nested scope).
    // Signalling under the queue lock keeps the waiter's check-then-wait
    // atomic with respect to this push.
    inner.progress.notify_all();
    drop(queue);
}

/// Releases the execution slot taken when a job was popped.
fn finish_job(inner: &PoolInner) {
    let mut queue = lock(&inner.queue);
    debug_assert!(queue.running > 0, "a job finished without a slot");
    queue.running -= 1;
    // A slot is free now: workers and waiting scopes may start more work.
    inner.ready.notify_all();
    inner.progress.notify_all();
}

/// Runs one job, containing any panic that escaped the job wrapper.
///
/// User panics are already caught inside the wrapper; this outer guard covers
/// the wrapper's own bookkeeping so it can never unwind into the pool (or into
/// a scope body) and strand reservations.
fn run_job(inner: &PoolInner, job: Job) {
    let _depth = JobDepthGuard::enter();
    if let Err(payload) = catch_unwind(AssertUnwindSafe(job)) {
        let mut slot = lock(&inner.worker_panic);
        if slot.is_none() {
            *slot = Some(payload);
        }
    }
}

fn next_job(inner: &PoolInner, workers: usize) -> Option<Job> {
    let mut queue = lock(&inner.queue);
    loop {
        // Workers respect the same execution cap as top-level helpers: a
        // helper may already hold a slot, and letting a worker start on top of
        // it would push real parallelism past `workers`.
        if queue.running < workers {
            if let Some(job) = queue.jobs.pop_front() {
                queue.running += 1;
                return Some(job);
            }
        }
        if inner.shutdown.load(Ordering::SeqCst) && queue.jobs.is_empty() {
            return None;
        }
        queue = inner
            .ready
            .wait(queue)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
}

fn worker_loop(inner: &PoolInner, workers: usize) {
    while let Some(job) = next_job(inner, workers) {
        run_job(inner, job);
        finish_job(inner);
    }
}

#[cfg(all(test, loom))]
mod loom_tests;
#[cfg(all(test, not(loom)))]
mod tests;
