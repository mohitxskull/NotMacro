//! Spatial broadphase grid and its ring-search helpers.
//!
//! The grid is a flat, reusable counting-sorted array: entries are grouped
//! contiguously by cell, so a query walks one contiguous slice per cell while
//! every buffer is retained across ticks.
//!
//! # Map size and density
//!
//! The map is 256x256 ([`MAP_W`] x [`MAP_H`]), so the world area bounds how
//! sparse units can be: 100,000 units already means about 1.5 units per tile.
//! The broadphase keeps per-tick cost near-linear in that regime because
//! queries are distance-pruned (see [`QueryRect`]) rather than scanning a fixed
//! block. As density keeps rising, every cell holds more entries and each
//! query degrades toward scanning the whole legacy query block; the map area
//! is the fundamental bound on how much the grid can prune.

use notmacro_engine::prelude::{EntityHandle as Entity, Position};

use super::StableId;
use crate::world::map::{MAP_H, MAP_W};
use crate::world::Team;

/// Side length in tiles of one spatial broadphase cell.
///
/// Small cells keep per-cell occupancy bounded as unit counts grow: the ring
/// search in [`nearest_enemy`](crate::world::combat::projectile::targeting)
/// visits cells outward from the query point and stops once no cell can hold a
/// closer candidate, so cost tracks the distance to the nearest target instead
/// of the total unit density.
pub(crate) const SPATIAL_CELL: i32 = 1;
/// Number of spatial cells along the x axis.
pub(crate) const GRID_W: i32 = MAP_W / SPATIAL_CELL;
/// Number of spatial cells along the y axis.
pub(crate) const GRID_H: i32 = MAP_H / SPATIAL_CELL;
/// Total number of spatial cells (65536 for the 256x256 map).
pub(crate) const GRID_CELLS: usize = (GRID_W * GRID_H) as usize;

/// Legacy broadphase cell size that defines the candidate set.
///
/// The grid used to be 16-tile cells queried as a 3x3 block. The grid is now
/// finer ([`SPATIAL_CELL`]), but combat semantics must not change, so queries
/// still consider exactly the entries in that old 48x48-tile block.
const QUERY_CELL: i32 = 16;
// The query rectangle arithmetic assumes the fine cell evenly divides the
// legacy cell.
const _: () = assert!(QUERY_CELL % SPATIAL_CELL == 0);
/// Legacy blocks along each axis (16x16 on the 256x256 map).
const BLOCKS_X: i32 = GRID_W / QUERY_CELL;
const BLOCKS_Y: i32 = GRID_H / QUERY_CELL;
const BLOCKS: usize = (BLOCKS_X * BLOCKS_Y) as usize;

/// The legacy 16-tile block containing fine cell `cell`.
fn block_index(cell: usize) -> usize {
    let x = cell % GRID_W as usize;
    let y = cell / GRID_W as usize;
    (y / QUERY_CELL as usize) * BLOCKS_X as usize + x / QUERY_CELL as usize
}

/// One entry in the dense spatial broadphase grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpatialEntry {
    pub entity: Entity,
    pub stable: StableId,
    pub pos: Position,
    pub team: Team,
}

/// Flat spatial broadphase grid with reusable storage.
///
/// Entries are grouped contiguously by cell with a counting sort, so a query
/// walks one contiguous slice per cell (cache friendly) while every buffer is
/// retained across ticks. `stamps` marks which cells were touched this
/// generation, so clearing is O(1) instead of touching every cell, and a
/// bitmap of touched cells gives the sorted cell order without a sort.
///
/// Entries are also grouped by legacy 16-tile block, so a sparse query reads
/// one contiguous slice per block instead of touching thousands of empty fine
/// cells. Cell order within a bucket is ECS query order. Every consumer picks
/// a minimum with a total-order tie-break, so the order cannot change the
/// outcome.
#[derive(Debug)]
pub(crate) struct SpatialGrid {
    epoch: u32,
    stamps: Vec<u32>,
    counts: Vec<u32>,
    starts: Vec<u32>,
    cursor: Vec<u32>,
    touched: Vec<u64>,
    entries: Vec<SpatialEntry>,
    sorted: Vec<SpatialEntry>,
    /// Occupied cell indices in ascending order for the current generation.
    occupied: Vec<u32>,
    /// Entries grouped by legacy 16-tile block.
    blocked: Vec<SpatialEntry>,
    /// `block_starts[b]..block_starts[b + 1]` is block `b`'s slice of `blocked`.
    block_starts: Vec<u32>,
    block_cursor: Vec<u32>,
}

impl SpatialGrid {
    pub(crate) fn new(cells: usize) -> Self {
        Self {
            epoch: 0,
            stamps: vec![0; cells],
            counts: vec![0; cells],
            starts: vec![0; cells],
            cursor: vec![0; cells],
            touched: vec![0; cells.div_ceil(64)],
            entries: Vec::new(),
            sorted: Vec::new(),
            occupied: Vec::new(),
            blocked: Vec::new(),
            block_starts: vec![0; BLOCKS + 1],
            block_cursor: vec![0; BLOCKS],
        }
    }

    /// Empties every bucket, keeping all buffers.
    pub(crate) fn clear(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            // Generation 0 is reserved for "never touched".
            self.stamps.fill(0);
            self.epoch = 1;
        }
        self.entries.clear();
        self.occupied.clear();
        self.blocked.clear();
        self.block_starts.fill(0);
    }

    /// Adds `entry` to cell `cell`. Call [`SpatialGrid::finish`] afterwards.
    pub(crate) fn push(&mut self, cell: usize, entry: SpatialEntry) {
        if self.stamps[cell] != self.epoch {
            self.stamps[cell] = self.epoch;
            self.counts[cell] = 0;
            self.touched[cell / 64] |= 1 << (cell % 64);
        }
        self.counts[cell] += 1;
        self.entries.push(entry);
    }

    /// Groups the pushed entries by cell.
    pub(crate) fn finish(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        let mut start = 0;
        for word_index in 0..self.touched.len() {
            let mut word = self.touched[word_index];
            self.touched[word_index] = 0;
            while word != 0 {
                let bit = word.trailing_zeros() as usize;
                word &= word - 1;
                let cell = word_index * 64 + bit;
                self.starts[cell] = start;
                self.cursor[cell] = start;
                self.occupied.push(cell as u32);
                start += self.counts[cell];
            }
        }
        self.sorted.resize(self.entries.len(), self.entries[0]);
        for &entry in &self.entries {
            let cell = cell_index(entry.pos.x, entry.pos.y);
            let slot = &mut self.cursor[cell];
            self.sorted[*slot as usize] = entry;
            *slot += 1;
        }

        // Group entries by legacy block with a counting sort, so a sparse
        // query reads one contiguous slice per block and never touches the
        // per-cell arrays (large and cache-cold at low unit density).
        for index in 0..self.entries.len() {
            let entry = self.entries[index];
            let block = block_index(cell_index(entry.pos.x, entry.pos.y));
            self.block_starts[block + 1] += 1;
        }
        for index in 1..=BLOCKS {
            self.block_starts[index] += self.block_starts[index - 1];
        }
        self.block_cursor
            .copy_from_slice(&self.block_starts[..BLOCKS]);
        self.blocked.resize(self.entries.len(), self.entries[0]);
        for index in 0..self.entries.len() {
            let entry = self.entries[index];
            let block = block_index(cell_index(entry.pos.x, entry.pos.y));
            let slot = self.block_cursor[block] as usize;
            self.blocked[slot] = entry;
            self.block_cursor[block] += 1;
        }
    }

    /// Iterates one cell's entries.
    pub(crate) fn bucket(&self, cell: usize) -> &[SpatialEntry] {
        if self.stamps[cell] != self.epoch {
            return &[];
        }
        let start = self.starts[cell] as usize;
        &self.sorted[start..start + self.counts[cell] as usize]
    }

    /// Occupied cell indices for the current generation, in ascending order.
    ///
    /// Consumers compare this count against the query area to choose between
    /// the sparse block traversal and the distance-pruned ring walk.
    pub(crate) fn occupied(&self) -> &[u32] {
        &self.occupied
    }

    /// The entries of legacy block `(bx, by)`.
    ///
    /// Blocks outside the grid yield an empty slice, so callers can pass a
    /// clamped block range without extra bounds checks.
    pub(crate) fn block(&self, bx: i32, by: i32) -> &[SpatialEntry] {
        if bx < 0 || by < 0 || bx >= BLOCKS_X || by >= BLOCKS_Y {
            return &[];
        }
        let block = by as usize * BLOCKS_X as usize + bx as usize;
        let start = self.block_starts[block] as usize;
        let end = self.block_starts[block + 1] as usize;
        &self.blocked[start..end]
    }

    /// Capacity of the shared entry storage (test introspection).
    #[cfg(test)]
    pub(crate) fn entries_capacity(&self) -> usize {
        self.entries.capacity()
    }
}

/// Row-major cell index for a tile coordinate, clamped to the grid.
pub(crate) fn cell_index(x: i32, y: i32) -> usize {
    let cx = x.div_euclid(SPATIAL_CELL).clamp(0, GRID_W - 1);
    let cy = y.div_euclid(SPATIAL_CELL).clamp(0, GRID_H - 1);
    (cy * GRID_W + cx) as usize
}

/// Cell coordinates for a tile coordinate, clamped to the grid.
pub(crate) fn cell_coords(x: i32, y: i32) -> (i32, i32) {
    (
        x.div_euclid(SPATIAL_CELL).clamp(0, GRID_W - 1),
        y.div_euclid(SPATIAL_CELL).clamp(0, GRID_H - 1),
    )
}

/// The broadphase query footprint that defines simulation behaviour.
///
/// The ring search only visits cells inside this rectangle (and stops early
/// once no remaining cell can hold a better candidate), so it yields exactly
/// the minimum the old full 3x3-block scan did.
#[derive(Clone, Copy, Debug)]
pub(crate) struct QueryRect {
    min_cx: i32,
    max_cx: i32,
    min_cy: i32,
    max_cy: i32,
}

impl QueryRect {
    /// The legacy 3x3 block of 16-tile cells around `pos`, in fine-grid cells.
    pub(crate) fn around(pos: Position) -> Self {
        let bx = pos
            .x
            .div_euclid(QUERY_CELL)
            .clamp(0, MAP_W / QUERY_CELL - 1)
            * QUERY_CELL;
        let by = pos
            .y
            .div_euclid(QUERY_CELL)
            .clamp(0, MAP_H / QUERY_CELL - 1)
            * QUERY_CELL;
        Self {
            min_cx: ((bx - QUERY_CELL) / SPATIAL_CELL).max(0),
            max_cx: ((bx + 2 * QUERY_CELL - 1) / SPATIAL_CELL).min(GRID_W - 1),
            min_cy: ((by - QUERY_CELL) / SPATIAL_CELL).max(0),
            max_cy: ((by + 2 * QUERY_CELL - 1) / SPATIAL_CELL).min(GRID_H - 1),
        }
    }

    /// Whether fine cell `(cx, cy)` intersects the rectangle.
    pub(crate) fn contains(&self, cx: i32, cy: i32) -> bool {
        cx >= self.min_cx && cx <= self.max_cx && cy >= self.min_cy && cy <= self.max_cy
    }

    /// The legacy block range `(min_x, max_x, min_y, max_y)` the rect covers.
    pub(crate) fn block_range(&self) -> (i32, i32, i32, i32) {
        (
            self.min_cx / QUERY_CELL,
            self.max_cx / QUERY_CELL,
            self.min_cy / QUERY_CELL,
            self.max_cy / QUERY_CELL,
        )
    }

    /// The largest ring around `(cx, cy)` that can still intersect the rect.
    pub(crate) fn max_ring(&self, cx: i32, cy: i32) -> i32 {
        (cx - self.min_cx)
            .max(self.max_cx - cx)
            .max(cy - self.min_cy)
            .max(self.max_cy - cy)
    }
}

/// Visits every in-grid cell of the Chebyshev ring `ring` around `(cx, cy)`.
///
/// Ring 0 is the centre cell; ring `k` is the square border `k` cells out.
/// The order is fixed (top row, bottom row, then left/right columns), so any
/// caller that cares about order gets a deterministic one.
pub(crate) fn for_each_cell_in_ring(cx: i32, cy: i32, ring: i32, mut visit: impl FnMut(usize)) {
    let mut emit = |x: i32, y: i32| {
        if x >= 0 && y >= 0 && x < GRID_W && y < GRID_H {
            visit((y * GRID_W + x) as usize);
        }
    };
    if ring == 0 {
        emit(cx, cy);
        return;
    }
    for dx in -ring..=ring {
        emit(cx + dx, cy - ring);
        emit(cx + dx, cy + ring);
    }
    for dy in (-ring + 1)..ring {
        emit(cx - ring, cy + dy);
        emit(cx + ring, cy + dy);
    }
}

/// Squared tile distance from `pos` to the nearest point of cell `(cx, cy)`.
pub(crate) fn cell_distance_sq(pos: Position, cx: i32, cy: i32) -> i64 {
    let left = cx * SPATIAL_CELL;
    let top = cy * SPATIAL_CELL;
    let dx = if pos.x < left {
        left - pos.x
    } else if pos.x > left + SPATIAL_CELL - 1 {
        pos.x - (left + SPATIAL_CELL - 1)
    } else {
        0
    };
    let dy = if pos.y < top {
        top - pos.y
    } else if pos.y > top + SPATIAL_CELL - 1 {
        pos.y - (top + SPATIAL_CELL - 1)
    } else {
        0
    };
    (dx * dx + dy * dy) as i64
}

/// Squared fixed-point distance from `(fx, fy)` (1/16 tile) to cell `(cx, cy)`.
pub(crate) fn cell_distance_fx_sq(fx: i32, fy: i32, cx: i32, cy: i32) -> i64 {
    let left = cx * SPATIAL_CELL * 16;
    let top = cy * SPATIAL_CELL * 16;
    let right = left + SPATIAL_CELL * 16 - 1;
    let bottom = top + SPATIAL_CELL * 16 - 1;
    let dx = if fx < left {
        left - fx
    } else if fx > right {
        fx - right
    } else {
        0
    };
    let dy = if fy < top {
        top - fy
    } else if fy > bottom {
        fy - bottom
    } else {
        0
    };
    (dx as i64) * (dx as i64) + (dy as i64) * (dy as i64)
}
