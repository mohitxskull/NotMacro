//! Loom models of the hand-rolled pool protocol.
//!
//! Run with:
//! `RUSTFLAGS="--cfg loom" cargo test -p notmacro-engine --lib jobs::pool::loom_tests -- --test-threads=1`
//!
//! CI additionally sets `LOOM_MAX_PREEMPTIONS=3` and `LOOM_MAX_BRANCHES=200000`:
//! the unbounded state space of the condvar loops is intractably large, and a
//! bounded preemption search still covers every interesting interleaving of
//! the counter, the worker loop and the helping wait.

use super::*;
use loom::sync::atomic::AtomicUsize;

/// The scope must return only after both spawned jobs ran.
#[test]
fn loom_scope_completion_counter() {
    loom::model(|| {
        let pool = JobPool::new(1);
        let done = Arc::new(AtomicUsize::new(0));
        pool.scope(|scope| {
            for _ in 0..2 {
                let done = Arc::clone(&done);
                scope.spawn(move || {
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(done.load(Ordering::SeqCst), 2);
    });
}

/// A job that opens a nested scope must not deadlock: either a worker or the
/// waiting scope itself has to run the queued descendant.
#[test]
fn loom_enqueue_vs_wait_makes_progress() {
    loom::model(|| {
        let pool = JobPool::new(1);
        let done = Arc::new(AtomicUsize::new(0));
        pool.scope(|scope| {
            let pool = &pool;
            let done = Arc::clone(&done);
            scope.spawn(move || {
                pool.scope(|inner| {
                    let done = Arc::clone(&done);
                    inner.spawn(move || {
                        done.fetch_add(1, Ordering::SeqCst);
                    });
                });
            });
        });
        assert_eq!(done.load(Ordering::SeqCst), 1);
    });
}

/// A panicking job must still release its scope reservation (the completion
/// guard runs on unwind) and the scope must report the panic after every other
/// job finished.
#[test]
fn loom_panicking_job_releases_scope() {
    loom::model(|| {
        let pool = JobPool::new(1);
        let other = Arc::new(AtomicUsize::new(0));
        let result = catch_unwind(AssertUnwindSafe(|| {
            let other = Arc::clone(&other);
            pool.scope(|scope| {
                scope.spawn(|| panic!("loom job panic"));
                scope.spawn(move || {
                    other.fetch_add(1, Ordering::SeqCst);
                });
            });
        }));
        assert!(result.is_err(), "the job panic reaches the scope caller");
        assert_eq!(other.load(Ordering::SeqCst), 1, "the other job still ran");
    });
}
