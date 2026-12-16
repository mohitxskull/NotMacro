//! Unit tests for the scoped job pool.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn worker_count_is_respected() {
    assert_eq!(JobPool::new(3).workers(), 3);
    assert_eq!(JobPool::new(0).workers(), 1);
    assert!(JobPool::try_new(2).is_ok());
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

#[test]
fn worker_panic_is_not_re_raised_by_a_later_scope() {
    let pool = JobPool::new(1);
    let stray: PanicPayload = Box::new("stray wrapper panic");
    *lock(&pool.inner.worker_panic) = Some(stray);

    let body_panic = catch_unwind(AssertUnwindSafe(|| {
        pool.scope(|_| panic!("body panic"));
    }));
    assert!(body_panic.is_err(), "the body panic reaches the caller");

    let later = catch_unwind(AssertUnwindSafe(|| {
        pool.scope(|_| ());
    }));
    assert!(
        later.is_ok(),
        "a later scope must not re-raise a panic from an earlier one"
    );
}

#[test]
fn shutdown_joins_workers_only_once() {
    let mut pool = JobPool::new(2);
    pool.stop();
    assert!(pool.handles.is_empty(), "handles are joined once");
    pool.stop(); // no-op; `Drop` runs it once more after `shutdown` too
}
