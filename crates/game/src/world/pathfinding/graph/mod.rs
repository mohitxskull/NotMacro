//! Multi-level component graph for long-range path queries.
//!
//! The graph has one fine level and a small hierarchy of aggregated levels:
//!
//! * Level 0 - connected components of passable tiles using the same
//!   8-neighbour adjacency as the flow field. Stored densely as one `u32`
//!   component id per tile ([`NONE`] for blocked tiles). Component ids are
//!   assigned by a row-major seed scan, so they are deterministic.
//! * Level 1 - 8x8 tile blocks.
//! * Level 2 - 8x8 blocks of blocks (64x64 tiles).
//! * Level 3 - 8x8 of those (512x512 tiles, i.e. the whole 256x256 map).
//!
//! Levels are built until a single block covers the map or `MAX_LEVELS` is
//! reached. At every aggregated level a node is a `(block, level-0 component)`
//! pair, so a block that contains two disconnected passable regions produces
//! two nodes instead of falsely merging them. Connectivity is therefore exact
//! at every level: two tiles are connected iff they share a level-0 component.
//!
//! Each node stores a representative centre tile and a sorted edge list
//! `(neighbour, cost)`. Edge cost is the cheapest crossing
//! `step * min(enter_a, enter_b)` over all adjacent tile pairs on the shared
//! boundary, so it is symmetric and integer only.
//!
//! Building is a deterministic row-major scan using a `VecDeque` flood fill and
//! a `BinaryHeap`-based A*. Nothing is hashed and no floating point is used. A
//! full rebuild over the 256x256 map is cheap, so callers rebuild instead of
//! patching incrementally.

mod hierarchy;
mod query;
mod search;

#[cfg(test)]
mod tests;

pub(crate) use hierarchy::ComponentGraph;

/// Sentinel meaning "no component" or "no node".
pub(super) const NONE: u32 = u32::MAX;
