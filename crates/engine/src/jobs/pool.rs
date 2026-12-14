//! A persistent worker pool with scoped, borrow-friendly job submission.
//!
//! [`JobPool`] owns a fixed set of worker threads and a shared FIFO queue.
//! [`JobPool::scope`] accepts closures that borrow local data and returns only
//! after every submitted job (and every job those jobs spawn) has completed.
//! Panics are captured per job and re-thrown on the thread that called `scope`
//! once all jobs have finished.

use std::any::Any;
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// A boxed job. The queue only ever holds `'static` jobs; [`Scope::spawn`]
/// erases the scope lifetime after proving the job cannot outlive the scope.
type Job = Box<dyn FnOnce() + Send + 'static>;

/// Panic payload captured from a job.
type PanicPayload = Box<dyn Any + Send + 'static>;

/// Sentinel for a closed scope: once set, no job can still be outstanding and
/// [`Scope::spawn`] refuses further work.
const CLOSED: usize = usize::MAX;

/// Locks `mutex`, recovering the value if another thread panicked while
/// holding it. A job panic never poisons these locks (the wrapper catches it),
/// so this is only a defensive fallback.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct PoolInner {
    queue: Mutex<VecDeque<Job>>,
    ready: Condvar,
    shutdown: AtomicBool,
}

struct ScopeState {
    /// Outstanding jobs plus one reservation for the scope body itself, or
    /// [`CLOSED`] once the scope has returned.
    pending: Mutex<usize>,
    /// Signalled whenever an outstanding job finishes.
    finished: Condvar,
    /// First panic payload captured by any job in this scope.
    panic: Mutex<Option<PanicPayload>>,
}

/// Closes `state` once every job has finished. Returns `true` if it was or is
/// now closed.
fn close_if_finished(state: &ScopeState) -> bool {
    let mut pending = lock(&state.pending);
    if *pending == 0 {
        *pending = CLOSED;
        true
    } else {
        false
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
    pub fn new(workers: usize) -> Self {
        let workers = workers.max(1);
        let inner = Arc::new(PoolInner {
            queue: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            shutdown: AtomicBool::new(false),
        });
        let handles = (0..workers)
            .map(|index| {
                let inner = Arc::clone(&inner);
                thread::Builder::new()
                    .name(format!("notmacro-job-{index}"))
                    .spawn(move || worker_loop(&inner))
                    .expect("failed to spawn job worker")
            })
            .collect();
        Self {
            inner,
            handles,
            workers,
        }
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
    pub fn scope<'scope, F, R>(&self, f: F) -> R
    where
        F: FnOnce(&Scope<'scope>) -> R,
    {
        let state = Arc::new(ScopeState {
            pending: Mutex::new(1),
            finished: Condvar::new(),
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
        // pool; the timeout covers a job that is enqueued between our queue
        // probe and our wait.
        loop {
            if close_if_finished(&state) {
                break;
            }
            if try_run_one(&self.inner) {
                continue;
            }
            let pending = lock(&state.pending);
            let (guard, _) = state
                .finished
                .wait_timeout(pending, Duration::from_millis(1))
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            drop(guard);
        }

        let body = match body {
            Ok(value) => value,
            Err(payload) => {
                // The body's own panic is the primary cause; drop any job one.
                let _ = lock(&state.panic).take();
                resume_unwind(payload);
            }
        };
        if let Some(payload) = lock(&state.panic).take() {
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

impl<'scope> Clone for Scope<'scope> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            state: Arc::clone(&self.state),
            marker: PhantomData,
        }
    }
}

impl<'scope> Scope<'scope> {
    /// Queues `job`, which may borrow data living at least as long as `'scope`.
    pub fn spawn<F>(&self, job: F)
    where
        F: FnOnce() + Send + 'scope,
    {
        {
            let mut pending = lock(&self.state.pending);
            assert!(*pending != CLOSED, "cannot spawn into a finished scope");
            *pending += 1;
        }
        let state = Arc::clone(&self.state);
        let inner = Arc::clone(&self.inner);
        // SAFETY: `Scope` is invariant in `'scope`, and `JobPool::scope`
        // closes the counter (sets it to `CLOSED`) only after `pending` reached
        // zero, refusing any later spawn. Every job increments `pending` before
        // it is queued and decrements it after it finishes, and a descendant
        // increments it before its parent decrements, so the counter cannot
        // reach zero while any job that borrows `'scope` data can still run.
        // The `scope` guard also waits on the panic path, so borrowed data is
        // alive for every use even when a job unwinds. The erased lifetime is
        // never observed by the job itself.
        let job: Job =
            unsafe { std::mem::transmute::<Box<dyn FnOnce() + Send + 'scope>, Job>(Box::new(job)) };
        push(
            &inner,
            Box::new(move || {
                if let Err(payload) = catch_unwind(AssertUnwindSafe(job)) {
                    let mut slot = lock(&state.panic);
                    if slot.is_none() {
                        *slot = Some(payload);
                    }
                }
                let mut pending = lock(&state.pending);
                *pending -= 1;
                if *pending == 0 {
                    state.finished.notify_all();
                }
            }),
        );
    }
}

fn push(inner: &PoolInner, job: Job) {
    lock(&inner.queue).push_back(job);
    inner.ready.notify_one();
}

/// Pops and runs one queued job, if any. Used by waiting scopes to make
/// progress on a small pool.
fn try_run_one(inner: &PoolInner) -> bool {
    // Release the queue lock before running the job: the job may enqueue more
    // work (or take the same lock through a nested scope).
    let job = lock(&inner.queue).pop_front();
    match job {
        Some(job) => {
            job();
            true
        }
        None => false,
    }
}

fn next_job(inner: &PoolInner) -> Option<Job> {
    let mut queue = lock(&inner.queue);
    loop {
        if let Some(job) = queue.pop_front() {
            return Some(job);
        }
        if inner.shutdown.load(Ordering::SeqCst) {
            return None;
        }
        queue = inner
            .ready
            .wait(queue)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
}

fn worker_loop(inner: &PoolInner) {
    while let Some(job) = next_job(inner) {
        job();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn worker_count_is_respected() {
        assert_eq!(JobPool::new(3).workers(), 3);
        assert_eq!(JobPool::new(0).workers(), 1);
    }

    #[test]
    fn scope_accepts_borrowed_locals() {
        let pool = JobPool::new(4);
        let data = vec![1usize, 2, 3, 4];
        let sum = AtomicUsize::new(0);
        pool.scope(|scope| {
            for value in &data {
                scope.spawn(|| {
                    sum.fetch_add(*value, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(sum.load(Ordering::SeqCst), 10);
        assert_eq!(data.len(), 4, "borrowed data is untouched and still alive");
    }

    #[test]
    fn scope_supports_nested_spawn() {
        let pool = JobPool::new(2);
        let counter = AtomicUsize::new(0);
        pool.scope(|scope| {
            let inner = scope.clone();
            let counter = &counter;
            scope.spawn(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                inner.spawn(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                });
            });
        });
        assert_eq!(counter.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn nested_scope_makes_progress_on_one_worker() {
        let pool = JobPool::new(1);
        let value = AtomicUsize::new(0);
        pool.scope(|scope| {
            scope.spawn(|| {
                pool.scope(|inner| {
                    inner.spawn(|| {
                        value.fetch_add(1, Ordering::SeqCst);
                    });
                });
            });
        });
        assert_eq!(value.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn scope_propagates_panic_after_every_job_finished() {
        let pool = JobPool::new(2);
        let finished = AtomicUsize::new(0);
        let result = catch_unwind(AssertUnwindSafe(|| {
            pool.scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| {
                        if finished.fetch_add(1, Ordering::SeqCst) == 3 {
                            panic!("job panic");
                        }
                    });
                }
            });
        }));
        assert!(result.is_err(), "the panic reaches the caller");
        assert_eq!(
            finished.load(Ordering::SeqCst),
            8,
            "all jobs ran before the panic surfaced"
        );
    }

    #[test]
    fn captured_values_are_dropped_exactly_once() {
        struct Guard(Arc<AtomicUsize>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let pool = JobPool::new(2);
        let drops = Arc::new(AtomicUsize::new(0));
        let guard = Guard(Arc::clone(&drops));
        pool.scope(|scope| {
            scope.spawn(move || {
                let _keep = &guard;
            });
        });
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }
}
