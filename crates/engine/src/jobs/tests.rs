//! Determinism and dependency-order coverage for the job helpers.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};

const SIZES: [usize; 5] = [0, 1, 2, 7, 1000];
const WORKER_COUNTS: [usize; 4] = [1, 2, 3, 8];

#[test]
fn par_map_equals_sequential_map_for_all_sizes_and_workers() {
    for size in SIZES {
        let items: Vec<usize> = (0..size).collect();
        let sequential: Vec<usize> = items.iter().enumerate().map(|(i, x)| i * 31 + x).collect();
        for workers in WORKER_COUNTS {
            let parallel = par_map_deterministic(&items, workers, |i, x| i * 31 + x);
            assert_eq!(parallel, sequential, "size {size}, workers {workers}");
        }
    }
}

#[test]
fn par_map_preserves_order_and_sees_correct_indices() {
    let items: Vec<usize> = (0..257).collect();
    for workers in WORKER_COUNTS {
        let indexed = par_map_deterministic(&items, workers, |i, x| {
            assert_eq!(i, *x, "closure must see the item's own index");
            i
        });
        assert_eq!(indexed, items, "workers {workers}");
    }
}

#[test]
fn par_map_matches_sequential_for_uneven_chunks() {
    // 257 is prime, so every pool width produces uneven chunks. Owning the
    // pool makes the width (and therefore the chunking) explicit, which the
    // shared-pool convenience path deliberately does not.
    let items: Vec<usize> = (0..257).collect();
    let expected: Vec<usize> = items.iter().enumerate().map(|(i, x)| i * 7 + x).collect();
    for width in [1, 2, 3, 4, 5, 7, 8, 16, 31, 257] {
        let pool = JobPool::new(width);
        assert_eq!(
            par_map_in(&pool, &items, |i, x| i * 7 + x),
            expected,
            "pool width {width}"
        );
    }
}

#[test]
fn par_map_is_identical_across_repeated_runs() {
    let items: Vec<u64> = (0..100).map(|x| x * 7).collect();
    let reference = par_map_deterministic(&items, 1, |i, x| (i as u64, x * x));
    for _ in 0..10 {
        for workers in WORKER_COUNTS {
            assert_eq!(
                par_map_deterministic(&items, workers, |i, x| (i as u64, x * x)),
                reference
            );
        }
    }
}

#[test]
fn par_map_initializes_owned_non_copy_results() {
    let items: Vec<usize> = (0..64).collect();
    for workers in WORKER_COUNTS {
        let out = par_map_deterministic(&items, workers, |i, x| format!("{i}:{x}"));
        let expected: Vec<String> = items
            .iter()
            .enumerate()
            .map(|(i, x)| format!("{i}:{x}"))
            .collect();
        assert_eq!(out, expected, "workers {workers}");
    }
}

#[test]
fn par_for_each_writes_disjoint_indexed_slots() {
    for size in SIZES {
        for workers in WORKER_COUNTS {
            let mut items: Vec<usize> = (0..size).collect();
            par_for_each_deterministic(&mut items, workers, |i, item| {
                assert_eq!(*item, i, "each slot keeps its identity");
                *item = i * i + 1;
            });
            let expected: Vec<usize> = (0..size).map(|i| i * i + 1).collect();
            assert_eq!(items, expected, "size {size}, workers {workers}");
        }
    }
}

#[test]
fn job_graph_errors_are_reported() {
    let mut graph = JobGraph::<usize>::new();
    graph.add_stage("a", &[], || 1).unwrap();
    assert_eq!(
        graph.add_stage("a", &[], || 2),
        Err(JobGraphError::DuplicateStage("a".to_owned()))
    );
    assert_eq!(
        graph.add_stage("b", &["missing"], || 3),
        Err(JobGraphError::UnknownStage("missing".to_owned()))
    );
    assert_eq!(graph.len(), 1);
    assert!(!graph.is_empty());
}

#[test]
fn job_graph_respects_stage_order() {
    let log = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let mut graph = JobGraph::<usize>::new();

    let a = {
        let log = log.clone();
        graph
            .add_stage("a", &[], move || {
                log.lock().unwrap().push("a");
                1
            })
            .unwrap()
    };
    let b = {
        let log = log.clone();
        graph
            .add_stage("b", &["a"], move || {
                assert!(log.lock().unwrap().contains(&"a"));
                log.lock().unwrap().push("b");
                2
            })
            .unwrap()
    };
    let c = {
        let log = log.clone();
        graph
            .add_stage("c", &["a"], move || {
                assert!(log.lock().unwrap().contains(&"a"));
                log.lock().unwrap().push("c");
                3
            })
            .unwrap()
    };
    let d = {
        let log = log.clone();
        graph
            .add_stage("d", &["b", "c"], move || {
                let seen = log.lock().unwrap();
                assert!(seen.contains(&"b") && seen.contains(&"c"));
                drop(seen);
                log.lock().unwrap().push("d");
                4
            })
            .unwrap()
    };

    let outputs = graph.run(4);
    assert_eq!(outputs[a], 1);
    assert_eq!(outputs[b], 2);
    assert_eq!(outputs[c], 3);
    assert_eq!(outputs[d], 4);

    let log = log.lock().unwrap();
    let position = |name: &str| log.iter().position(|entry| *entry == name).unwrap();
    assert!(position("a") < position("b"));
    assert!(position("a") < position("c"));
    assert!(position("b") < position("d"));
    assert!(position("c") < position("d"));
}

#[test]
fn job_graph_runs_are_identical_for_any_worker_count() {
    let build = || {
        let mut graph = JobGraph::<usize>::new();
        graph.add_stage("a", &[], || 3).unwrap();
        graph.add_stage("b", &["a"], || 5).unwrap();
        graph.add_stage("c", &["a"], || 7).unwrap();
        graph.add_stage("d", &["b", "c"], || 11).unwrap();
        graph
    };
    let reference = build().run(1);
    assert_eq!(reference, vec![3, 5, 7, 11]);
    for workers in WORKER_COUNTS {
        for _ in 0..5 {
            assert_eq!(build().run(workers), reference);
        }
    }
}

#[test]
fn job_graph_levels_run_in_parallel_with_a_barrier() {
    // Two stages at the same level must both run, and the dependent stage
    // only after both completed. The counter makes the barrier observable.
    let counter = Arc::new(AtomicUsize::new(0));
    let mut graph = JobGraph::<()>::new();

    for name in ["left", "right"] {
        let counter = counter.clone();
        graph
            .add_stage(name, &[], move || {
                counter.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();
    }
    {
        let counter = counter.clone();
        graph
            .add_stage("join", &["left", "right"], move || {
                assert_eq!(counter.load(Ordering::SeqCst), 2);
            })
            .unwrap();
    }

    graph.run(2);
    assert_eq!(counter.load(Ordering::SeqCst), 2);
}

#[test]
fn pooled_map_is_identical_across_repeated_runs() {
    let pool = JobPool::new(4);
    let items: Vec<u64> = (0..500).collect();
    let expected: Vec<u64> = items
        .iter()
        .enumerate()
        .map(|(i, x)| i as u64 * 13 + x)
        .collect();
    for _ in 0..5 {
        assert_eq!(
            par_map_in(&pool, &items, |i, x| i as u64 * 13 + x),
            expected
        );
    }
}

#[test]
fn pool_never_runs_more_jobs_at_once_than_workers() {
    const WORKERS: usize = 3;
    let pool = JobPool::new(WORKERS);
    let active = AtomicUsize::new(0);
    let peak = AtomicUsize::new(0);

    // Exactly `WORKERS` jobs that cannot all finish unless every worker slot is
    // used at once: the barrier makes `peak == WORKERS` deterministic instead
    // of a scheduling accident.
    let barrier = Barrier::new(WORKERS);
    pool.scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                barrier.wait();
                active.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    assert_eq!(
        peak.load(Ordering::SeqCst),
        WORKERS,
        "every worker slot is usable"
    );

    // More jobs than workers: the helping caller must not raise real
    // parallelism above the worker count.
    peak.store(0, Ordering::SeqCst);
    pool.scope(|scope| {
        for _ in 0..12 {
            scope.spawn(|| {
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                std::thread::yield_now();
                active.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    assert!(peak.load(Ordering::SeqCst) <= WORKERS);
    assert!(peak.load(Ordering::SeqCst) >= 1);
}

#[test]
fn spawn_into_a_finished_scope_panics() {
    let pool = JobPool::new(1);
    let (sender, receiver) = std::sync::mpsc::channel();
    pool.scope(|scope| {
        let clone = scope.clone();
        scope.spawn(move || {
            sender.send(clone).expect("receiver is alive");
        });
    });

    let scope = receiver.recv().expect("the job sent its scope clone");
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scope.spawn(|| {})));
    assert!(result.is_err(), "a finished scope refuses new jobs");
}

#[test]
fn par_map_panic_is_reported_after_cleanup() {
    struct Guard(Arc<AtomicUsize>);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let pool = JobPool::new(4);
    let drops = Arc::new(AtomicUsize::new(0));
    let items: Vec<usize> = (0..64).collect();
    let guard = Guard(drops.clone());

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        par_map_in(&pool, &items, move |i, _| {
            let _keep = &guard;
            if i == 37 {
                panic!("worker panic");
            }
            i
        })
    }));

    assert!(result.is_err(), "the panic reaches the caller");
    assert_eq!(
        drops.load(Ordering::SeqCst),
        1,
        "the captured guard was dropped exactly once"
    );
    // The pool survived the panic: the scope cleaned up and no lock is
    // poisoned, so the same pool can run more deterministic work.
    let after: Vec<usize> = par_map_in(&pool, &[10, 20, 30], |i, x| i + x);
    assert_eq!(after, vec![10, 21, 32]);
}

#[test]
fn par_map_panic_drops_every_chunk_exactly_once() {
    // Each value records its own index on drop. When one chunk panics, the
    // chunks that already succeeded must not leak their values: every
    // constructed value has to be dropped exactly once.
    struct Tracked {
        id: usize,
        dropped: Arc<Mutex<Vec<usize>>>,
    }
    impl Drop for Tracked {
        fn drop(&mut self) {
            self.dropped.lock().unwrap().push(self.id);
        }
    }

    let pool = JobPool::new(4);
    let items: Vec<usize> = (0..64).collect();
    let dropped = Arc::new(Mutex::new(Vec::new()));
    let constructed = AtomicUsize::new(0);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        par_map_in(&pool, &items, |i, _| {
            constructed.fetch_add(1, Ordering::SeqCst);
            let value = Tracked {
                id: i,
                dropped: dropped.clone(),
            };
            if i == 37 {
                panic!("worker panic");
            }
            value
        })
    }));
    assert!(result.is_err(), "the panic reaches the caller");

    let mut dropped = dropped.lock().unwrap().clone();
    dropped.sort_unstable();
    let total = dropped.len();
    dropped.dedup();
    let expected = constructed.load(Ordering::SeqCst);
    assert_eq!(
        total, expected,
        "every constructed value is dropped (no leak)"
    );
    assert_eq!(dropped.len(), total, "no value is dropped twice");
}

#[test]
fn job_graph_panic_is_reported_after_level_cleanup() {
    let ran = Arc::new(AtomicUsize::new(0));
    let mut graph = JobGraph::<usize>::new();
    for name in ["left", "right"] {
        let ran = ran.clone();
        graph
            .add_stage(name, &[], move || {
                ran.fetch_add(1, Ordering::SeqCst);
                panic!("stage panic");
            })
            .unwrap();
    }

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| graph.run(2)));
    assert!(result.is_err(), "the panic reaches the caller");
    assert_eq!(
        ran.load(Ordering::SeqCst),
        2,
        "both stages of the level ran before the panic surfaced"
    );
}
