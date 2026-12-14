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
//!
//! # Layout
//!
//! - `par_map`: the index-addressed parallel map and in-place helpers.
//! - `graph`: [`JobGraph`] and its stage dependency resolution.

mod graph;
mod par_map;

#[cfg(test)]
mod tests;

pub use graph::{JobGraph, JobGraphError};
pub use par_map::{par_for_each_deterministic, par_map_deterministic};
