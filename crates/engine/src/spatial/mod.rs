//! Reusable uniform-grid spatial broadphase.
//!
//! The engine-side home of the broadphase that used to live in the game:
//!
//! - [`Grid`]: the geometry of a uniform grid over a world rectangle -
//!   world-to-cell mapping, ring traversal and exact integer cell distances.
//! - [`SpatialIndex`]: a generation-stamped, reusable bucket index over a
//!   [`Grid`]. Entries are inserted, updated and removed through [`Handle`]s,
//!   then grouped per cell by [`SpatialIndex::finish`] for cache-friendly,
//!   allocation-free queries (rect, circle and neighbour searches).
//!
//! The index owns every buffer it needs and retains them across
//! [`SpatialIndex::clear`], so a per-tick rebuild does not allocate once warm.
//! It is deterministic: entries are grouped by cell in ascending order and,
//! inside a cell, by handle slot (see [`SpatialIndex`] for the recycling
//! caveat). [`Grid::new`] rejects grids too large to address.
//!
//! # Example
//!
//! ```
//! use notmacro_engine::spatial::{Grid, SpatialIndex};
//!
//! let grid = Grid::new(256, 256, 1).expect("map-sized grid fits");
//! let mut index = SpatialIndex::new(grid);
//! let handle = index.insert((10, 10), "unit a");
//! index.insert((11, 12), "unit b");
//! index.finish();
//!
//! let mut nearby = Vec::new();
//! index.for_each_in_circle((10, 10), 4, |value| nearby.push(*value));
//! assert_eq!(nearby, ["unit a", "unit b"]);
//!
//! index.update(handle, (200, 200));
//! index.finish();
//! let mut far = Vec::new();
//! index.for_each_in_circle((10, 10), 4, |value| far.push(*value));
//! assert_eq!(far, ["unit b"]);
//! ```

mod grid;
mod index;

pub use grid::{CellRect, Grid, GridError, MAX_CELLS, SUBTILE};
pub use index::{CellValues, Handle, SpatialIndex};

#[cfg(test)]
mod tests;
