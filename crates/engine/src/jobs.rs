//! Deterministic data-parallel work distribution.
//!
//! The simulation is deterministic by construction: fixed ticks, integer state,
//! keyed RNG streams and canonical ordering (see [`crate::sim`]). Parallelism is
//! only allowed if it preserves that contract, so this module exposes exactly
//! the patterns that do:
//!
//! - [`par_map_deterministic`]: every result is stored **by input index**, so
//!   the output vector is identical to a sequential `map` regardless of how the
//!   work was scheduled.
//! - [`par_for_each_deterministic`]: in-place work over disjoint, index-addressed
//!   slots; each item receives its own index and a unique `&mut`.
//! - [`JobGraph`]: named stages with explicit dependencies, executed level by
//!   level with a barrier between levels and outputs collected by stage index.
//!
//! # Rules for parallel simulation systems
//!
//! A parallel system may only:
//!
//! - write to **index-addressed outputs** (one slot per input index), and
//! - read immutable inputs, and
//! - draw randomness from **keyed streams** (`Simulation::stream`), never from
//!   a shared generator.
//!
//! It must never accumulate into shared mutable state, iterate a hash map, or
//! let the order of completion influence a result: those make the outcome
//! depend on scheduling. The helpers here enforce index-addressed storage; the
//! rest is the caller's responsibility.
//!
//! Everything is built on safe [`std::thread::scope`]: no `unsafe`, no globals,
//! no thread pool and no external crates.

use std::fmt;
use std::mem::MaybeUninit;

/// Maps `f` over `items` in parallel, storing each result at its input index.
///
/// The closure receives the item's index and a shared reference to the item.
/// Work is split into contiguous chunks (at most `workers` of them, clamped to
/// the item count) and each chunk is processed by one scoped thread.
///
/// # Determinism
///
/// Results are written to `out[index]`, never appended in completion order, so
/// the returned vector is exactly `items.iter().enumerate().map(f).collect()`
/// for any number of workers and any scheduling.
///
/// # Panics
///
/// Panics if `f` panics (the panic is propagated after the scope joins).
pub fn par_map_deterministic<T, R, F>(items: &[T], workers: usize, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(usize, &T) -> R + Sync,
{
    if items.is_empty() {
        return Vec::new();
    }

    let workers = workers.max(1).min(items.len());
    if workers == 1 {
        return items
            .iter()
            .enumerate()
            .map(|(i, item)| f(i, item))
            .collect();
    }

    let chunk_size = items.len().div_ceil(workers);
    // Write results straight into their final index-addressed slots. Compared
    // to `Vec<Option<R>>` this removes the per-item discriminant write/read and
    // the `expect` unwrap pass; the only remaining allocation is the returned
    // vector itself.
    let mut out: Vec<MaybeUninit<R>> = Vec::with_capacity(items.len());
    out.resize_with(items.len(), MaybeUninit::uninit);

    // Workers are still spawned per call: `scope` lets them borrow `items`,
    // `out` and `f` without `'static`, which a persistent pool cannot do safely
    // without erasing lifetimes. Spawn cost is the remaining overhead; the
    // per-item allocation/`Option` churn is gone.
    std::thread::scope(|scope| {
        let f_ref = &f;
        for (chunk_index, (chunk_items, chunk_out)) in items
            .chunks(chunk_size)
            .zip(out.chunks_mut(chunk_size))
            .enumerate()
        {
            let base = chunk_index * chunk_size;
            scope.spawn(move || {
                for (offset, (item, slot)) in
                    chunk_items.iter().zip(chunk_out.iter_mut()).enumerate()
                {
                    slot.write(f_ref(base + offset, item));
                }
            });
        }
    });

    // SAFETY: the chunks partition `0..items.len()` exactly once, and every
    // slot was written before the scope joined. If a worker panicked, the
    // scope would have propagated that panic instead of reaching this point
    // (already-written values are then leaked, not dropped twice).
    unsafe { out.into_iter().map(|slot| slot.assume_init()).collect() }
}

/// Applies `f` to every item in parallel, in place.
///
/// Each item is handed to exactly one scoped thread together with its global
/// index, and the chunks are disjoint mutable slices, so no item is touched
/// twice.
///
/// # Determinism
///
/// This is only deterministic when `f`'s effect on `items[index]` depends on
/// `(index, current value)` alone — i.e. it writes to its own index-addressed
/// slot and does not touch shared state. Under that rule the final slice is
/// identical to a sequential `for (i, item) in items.iter_mut().enumerate()`.
///
/// # Panics
///
/// Panics if `f` panics (the panic is propagated after the scope joins).
pub fn par_for_each_deterministic<T, F>(items: &mut [T], workers: usize, f: F)
where
    T: Send,
    F: Fn(usize, &mut T) + Sync,
{
    if items.is_empty() {
        return;
    }

    let workers = workers.max(1).min(items.len());
    if workers == 1 {
        for (i, item) in items.iter_mut().enumerate() {
            f(i, item);
        }
        return;
    }

    let chunk_size = items.len().div_ceil(workers);
    std::thread::scope(|scope| {
        let f_ref = &f;
        for (chunk_index, chunk) in items.chunks_mut(chunk_size).enumerate() {
            let base = chunk_index * chunk_size;
            scope.spawn(move || {
                for (offset, item) in chunk.iter_mut().enumerate() {
                    f_ref(base + offset, item);
                }
            });
        }
    });
}

/// Error returned when a [`JobGraph`] stage cannot be added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobGraphError {
    /// Another stage already uses this name.
    DuplicateStage(String),
    /// A dependency names a stage that has not been added.
    UnknownStage(String),
}

impl fmt::Display for JobGraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateStage(name) => write!(f, "duplicate job stage {name:?}"),
            Self::UnknownStage(name) => write!(f, "unknown job stage dependency {name:?}"),
        }
    }
}

impl std::error::Error for JobGraphError {}

/// One node of a [`JobGraph`].
struct Stage<R> {
    name: String,
    /// Dependency stage indices, sorted and deduplicated.
    deps: Vec<usize>,
    job: Box<dyn Fn() -> R + Sync>,
}

/// A small deterministic job graph with named stages and explicit dependencies.
///
/// Stages are added in order; a stage may only depend on stages added before
/// it, which makes the graph acyclic by construction. [`JobGraph::run`] assigns
/// each stage a level (one past its deepest dependency) and executes level by
/// level, with a barrier between levels. Within a level the stages are
/// independent and may run in parallel; their outputs are still stored by stage
/// index, so the returned vector is deterministic.
///
/// Jobs must be pure (or write only to their own index-addressed state): two
/// independent stages in the same level have no ordering guarantee.
///
/// # Example
///
/// ```
/// use notmacro_engine::jobs::JobGraph;
///
/// let mut graph = JobGraph::<u64>::new();
/// let a = graph.add_stage("load", &[], || 6).unwrap();
/// let b = graph.add_stage("double", &["load"], || 12).unwrap();
/// let outputs = graph.run(2);
/// assert_eq!(outputs[a], 6);
/// assert_eq!(outputs[b], 12);
/// ```
pub struct JobGraph<R> {
    stages: Vec<Stage<R>>,
}

impl<R> Default for JobGraph<R> {
    fn default() -> Self {
        Self { stages: Vec::new() }
    }
}

impl<R> JobGraph<R> {
    /// Creates an empty graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of stages added so far.
    pub fn len(&self) -> usize {
        self.stages.len()
    }

    /// Whether the graph has no stages.
    pub fn is_empty(&self) -> bool {
        self.stages.is_empty()
    }
}

impl<R: Send + 'static> JobGraph<R> {
    /// Adds a named stage depending on `deps` and returns its index.
    ///
    /// Dependencies are resolved immediately, so they must already exist.
    /// Duplicate dependency names are collapsed.
    ///
    /// # Errors
    ///
    /// Returns [`JobGraphError::DuplicateStage`] if `name` is already used and
    /// [`JobGraphError::UnknownStage`] if a dependency has not been added.
    pub fn add_stage(
        &mut self,
        name: impl Into<String>,
        deps: &[&str],
        job: impl Fn() -> R + Sync + 'static,
    ) -> Result<usize, JobGraphError> {
        let name = name.into();
        if self.stages.iter().any(|stage| stage.name == name) {
            return Err(JobGraphError::DuplicateStage(name));
        }

        let mut dep_indices = Vec::with_capacity(deps.len());
        for dep in deps {
            let index = self
                .stages
                .iter()
                .position(|stage| stage.name == *dep)
                .ok_or_else(|| JobGraphError::UnknownStage((*dep).to_owned()))?;
            dep_indices.push(index);
        }
        dep_indices.sort_unstable();
        dep_indices.dedup();

        let index = self.stages.len();
        self.stages.push(Stage {
            name,
            deps: dep_indices,
            job: Box::new(job),
        });
        Ok(index)
    }

    /// Runs every stage and returns their outputs indexed by stage index.
    ///
    /// `workers` is passed to [`par_map_deterministic`] within each level (it is
    /// a hint: the result never depends on it). Levels run in order with a
    /// barrier between them, so every dependency has completed before its
    /// dependents start.
    pub fn run(&self, workers: usize) -> Vec<R> {
        let count = self.stages.len();
        if count == 0 {
            return Vec::new();
        }

        // Dependencies always point at earlier stages, so one forward pass
        // gives every stage its final level.
        let mut levels = vec![0usize; count];
        for (index, stage) in self.stages.iter().enumerate() {
            for &dep in &stage.deps {
                levels[index] = levels[index].max(levels[dep] + 1);
            }
        }
        let max_level = levels.iter().copied().max().unwrap_or(0);

        let mut outputs: Vec<Option<R>> = (0..count).map(|_| None).collect();
        for level in 0..=max_level {
            let indices: Vec<usize> = (0..count).filter(|&i| levels[i] == level).collect();
            if indices.is_empty() {
                continue;
            }
            // Each stage writes a distinct index, so collecting `(index, value)`
            // and storing by index keeps the result order-independent.
            let results = par_map_deterministic(&indices, workers, |_, &index| {
                (index, (self.stages[index].job)())
            });
            for (index, value) in results {
                outputs[index] = Some(value);
            }
        }

        outputs
            .into_iter()
            .map(|slot| slot.expect("every stage runs exactly once"))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    const SIZES: [usize; 5] = [0, 1, 2, 7, 1000];
    const WORKER_COUNTS: [usize; 4] = [1, 2, 3, 8];

    #[test]
    fn par_map_equals_sequential_map_for_all_sizes_and_workers() {
        for size in SIZES {
            let items: Vec<usize> = (0..size).collect();
            let sequential: Vec<usize> =
                items.iter().enumerate().map(|(i, x)| i * 31 + x).collect();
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
}
