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
//! Work runs on a [`JobPool`]: persistent worker threads with a scoped
//! submission API and no external crates. The convenience helpers reuse one
//! lazily created process-wide pool, while [`par_map_in`] and
//! [`par_for_each_in`] let a caller supply its own. The pool's lifetime-erasure
//! boundary is the single documented `unsafe` block in `pool`.
//!
//! # Layout
//!
//! - `pool`: [`JobPool`], [`Scope`] and the scoped worker-thread machinery.
//! - `par_map`: the index-addressed parallel map and in-place helpers.
//! - `graph`: [`JobGraph`] and its stage dependency resolution.

mod graph;
mod par_map;
mod pool;

#[cfg(all(test, not(loom)))]
mod tests;

pub use graph::{JobGraph, JobGraphError};
pub use par_map::{par_for_each_deterministic, par_for_each_in, par_map_deterministic, par_map_in};
pub use pool::{JobPool, Scope};
