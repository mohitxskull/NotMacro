//! A deterministic job graph with named stages and explicit dependencies.

use std::fmt;

use super::par_map::par_map_in;
use super::pool::JobPool;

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
    /// `workers` sizes the [`JobPool`] shared by every level (it is a hint: the
    /// result never depends on it). Levels run in order with a barrier between
    /// them, so every dependency has completed before its dependents start.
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

        // One pool for the whole graph: worker threads persist across levels
        // instead of being spawned per level.
        let pool = if workers > 1 {
            Some(JobPool::new(workers))
        } else {
            None
        };

        let mut outputs: Vec<Option<R>> = (0..count).map(|_| None).collect();
        for level in 0..=max_level {
            let indices: Vec<usize> = (0..count).filter(|&i| levels[i] == level).collect();
            if indices.is_empty() {
                continue;
            }
            // Each stage writes a distinct index, so collecting `(index, value)`
            // and storing by index keeps the result order-independent.
            let run_stage = |index: usize| (index, (self.stages[index].job)());
            let results: Vec<(usize, R)> = match &pool {
                Some(pool) => par_map_in(pool, &indices, |_, &index| run_stage(index)),
                None => indices.iter().map(|&index| run_stage(index)).collect(),
            };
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
