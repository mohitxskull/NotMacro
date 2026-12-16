//! A generation-stamped, reusable bucket index over a [`Grid`].

mod compact;
mod incremental;

pub use compact::CellValues;

use super::grid::{CellRect, Grid};

/// Opaque handle to one entry in a [`SpatialIndex`].
///
/// Handles stay valid across [`SpatialIndex::finish`] and unrelated inserts.
/// Removing, clearing, dropping or [`SpatialIndex::compact`] may invalidate
/// them (compaction reorders slots by cell); a stale handle never addresses a
/// recycled slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Handle {
    slot: u32,
    id: u64,
}

struct Slot<T> {
    value: Option<T>,
    cell: u32,
    id: u64,
    /// Caller key for incremental updates, or `u32::MAX` when inserted through
    /// the handle API. Fits the padding of the default layout, so keyed support
    /// costs the hot path no extra bytes.
    key: u32,
}

impl<T> Slot<T> {
    fn new(value: T, cell: u32, id: u64, key: u32) -> Self {
        Self {
            value: Some(value),
            cell,
            id,
            key,
        }
    }
}

/// A uniform-grid broadphase index with reusable storage.
///
/// Entries are addressed by [`Handle`], so they can be updated or removed in
/// O(1) without searching a bucket. [`SpatialIndex::finish`] groups the live
/// entries by cell with a counting sort; queries then walk contiguous,
/// cache-friendly slices.
///
/// Every buffer (bucket table, ordering, handle slots) is retained across
/// [`SpatialIndex::clear`], so a per-tick rebuild performs no allocation once
/// the working set has been reached. Clearing is O(1): a generation counter
/// invalidates the previous cell stamps instead of touching every cell.
///
/// # Determinism
///
/// Cell-based queries visit cells in ascending row-major order, circle queries
/// visit rings around the centre, and entries inside a cell follow their
/// handle slot index, so iteration is fully determined by the sequence of
/// index operations.
///
/// Slots are recycled: after a [`SpatialIndex::remove`], the freed slot is
/// handed to the next [`SpatialIndex::insert`], so a cell's order is insertion
/// order only until something is removed - a recycled slot sorts at its old
/// (low) index. This is deterministic, but callers needing strict insertion
/// order must key on their own sequence number, not iteration order.
pub struct SpatialIndex<T> {
    grid: Grid,
    /// Generation of the current grouping; bumped by every [`Self::finish`].
    epoch: u32,
    /// Last generation that touched each cell.
    stamps: Vec<u32>,
    /// Entries per touched cell.
    counts: Vec<u32>,
    /// First slot of each cell in `order`.
    starts: Vec<u32>,
    /// Next free position of each cell while filling `order`.
    cursor: Vec<u32>,
    /// One bit per cell: cells touched this generation.
    touched: Vec<u64>,
    /// Handle-addressed entries. Removed entries are tombstones.
    slots: Vec<Slot<T>>,
    /// Recycled tombstone slots.
    free: Vec<u32>,
    /// Number of live entries.
    live: usize,
    /// Monotonic id source; never reused, even across `clear`.
    next_id: u64,
    /// Slot indices grouped by cell.
    order: Vec<u32>,
    /// Cells with at least one entry, ascending.
    occupied: Vec<u32>,
    /// Whether the grouping must be rebuilt before querying.
    dirty: bool,
    /// Spare allocation rotated with `slots` by `compact` (no per-rebuild alloc).
    spare: Vec<Slot<T>>,
    /// Whether `slots[..live]` is already in cell order (see `compact`).
    compacted: bool,
    /// Caller key -> slot + 1, for incremental updates.
    keys: std::collections::HashMap<u32, u32>,
    /// Parallel to `slots`: update generation each slot was last seen in.
    ///
    /// Empty unless an incremental update has run, so the default layout pays
    /// nothing for it.
    slot_seen: Vec<u32>,
    /// Generation for `slot_seen`.
    seen_epoch: u32,
    /// Whether an update bracket is open.
    updating: bool,
}

impl<T> SpatialIndex<T> {
    /// Creates an empty index over `grid`.
    pub fn new(grid: Grid) -> Self {
        let cells = grid.cell_count();
        Self {
            grid,
            epoch: 0,
            stamps: vec![0; cells],
            counts: vec![0; cells],
            starts: vec![0; cells],
            cursor: vec![0; cells],
            touched: vec![0; cells.div_ceil(64)],
            slots: Vec::new(),
            free: Vec::new(),
            live: 0,
            next_id: 0,
            order: Vec::new(),
            occupied: Vec::new(),
            dirty: true,
            spare: Vec::new(),
            compacted: false,
            keys: std::collections::HashMap::new(),
            slot_seen: Vec::new(),
            seen_epoch: 0,
            updating: false,
        }
    }

    /// The grid geometry this index was built over.
    pub fn grid(&self) -> Grid {
        self.grid
    }

    /// Number of live entries.
    pub fn len(&self) -> usize {
        self.live
    }

    /// Whether the index holds no live entries.
    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    /// Capacity of the handle slot storage, retained across `clear`.
    ///
    /// Includes compaction's spare allocation, so it is stable across cycles.
    pub fn capacity(&self) -> usize {
        self.slots.capacity().max(self.spare.capacity())
    }

    /// Whether [`SpatialIndex::compact`] has run since the last mutation.
    pub fn is_compacted(&self) -> bool {
        self.compacted && !self.dirty
    }

    /// Drops every entry, keeping all buffers for reuse.
    ///
    /// O(1) apart from dropping the entries themselves: the cell stamps are
    /// invalidated by the next generation instead of being cleared here.
    ///
    /// This also ends an open incremental update bracket (see
    /// [`SpatialIndex::begin_update`]): there is nothing left for a later
    /// [`SpatialIndex::end_update`] to close.
    pub fn clear(&mut self) {
        self.slots.clear();
        self.free.clear();
        self.live = 0;
        self.order.clear();
        self.occupied.clear();
        self.dirty = true;
        self.compacted = false;
        self.keys.clear();
        self.slot_seen.clear();
        self.updating = false;
    }

    /// Inserts `value` at world position `(x, y)` and returns its handle.
    pub fn insert(&mut self, (x, y): (i32, i32), value: T) -> Handle {
        let cell = self.grid.cell_index(x, y) as u32;
        let id = self.next_id;
        self.next_id += 1;
        let slot = match self.free.pop() {
            Some(index) => {
                self.slots[index as usize] = Slot::new(value, cell, id, u32::MAX);
                index
            }
            None => {
                self.slots.push(Slot::new(value, cell, id, u32::MAX));
                (self.slots.len() - 1) as u32
            }
        };
        if self.updating {
            // A handle-inserted entry inside an incremental bracket counts as
            // seen, so `end_update` does not remove it.
            if self.slot_seen.len() <= slot as usize {
                self.slot_seen.resize(slot as usize + 1, 0);
            }
            self.slot_seen[slot as usize] = self.seen_epoch;
        }
        self.live += 1;
        self.dirty = true;
        self.compacted = false;
        Handle { slot, id }
    }

    /// Moves `handle` to `(x, y)`. Returns false for a stale handle.
    ///
    /// Only the bucket assignment changes: if `T` itself carries a position,
    /// the caller is responsible for keeping that copy in sync.
    pub fn update(&mut self, handle: Handle, (x, y): (i32, i32)) -> bool {
        let cell = self.grid.cell_index(x, y) as u32;
        let Some(slot) = self.slots.get_mut(handle.slot as usize) else {
            return false;
        };
        if slot.id != handle.id || slot.value.is_none() {
            return false;
        }
        if slot.cell != cell {
            slot.cell = cell;
            self.dirty = true;
            self.compacted = false;
        }
        true
    }

    /// Removes `handle` and returns its value, or `None` if it was stale.
    pub fn remove(&mut self, handle: Handle) -> Option<T> {
        let slot = self.slots.get_mut(handle.slot as usize)?;
        if slot.id != handle.id {
            return None;
        }
        let value = slot.value.take()?;
        if slot.key != u32::MAX {
            self.keys.remove(&slot.key);
        }
        self.free.push(handle.slot);
        self.live -= 1;
        self.dirty = true;
        self.compacted = false;
        Some(value)
    }

    /// The value behind `handle`, if it is still live.
    pub fn get(&self, handle: Handle) -> Option<&T> {
        let slot = self.slots.get(handle.slot as usize)?;
        if slot.id != handle.id {
            return None;
        }
        slot.value.as_ref()
    }

    /// Regroups live entries by cell after inserts, updates or removals.
    ///
    /// Must be called before querying; repeated calls without mutations are
    /// free. Allocates only when the live set or the touched cell set grows
    /// beyond its previous high-water mark.
    pub fn finish(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        self.compacted = false;
        let live = self.regroup();
        self.fill_order(live);
    }

    /// Live entries in `cell`, in handle-slot order.
    ///
    /// This is insertion order until a slot is recycled; see the type-level
    /// determinism notes. Requires a preceding [`SpatialIndex::finish`].
    pub fn cell(&self, cell: usize) -> impl Iterator<Item = &T> {
        debug_assert!(!self.dirty, "call finish() before querying");
        let (start, len) = self.cell_range(cell);
        self.order[start..start + len]
            .iter()
            .filter_map(|&slot| self.slots[slot as usize].value.as_ref())
    }

    /// The `(start, len)` of `cell` inside `order` (empty when untouched).
    fn cell_range(&self, cell: usize) -> (usize, usize) {
        if cell < self.stamps.len() && self.stamps[cell] == self.epoch {
            (self.starts[cell] as usize, self.counts[cell] as usize)
        } else {
            (0, 0)
        }
    }

    /// Cells with at least one live entry, ascending.
    ///
    /// Requires a preceding [`SpatialIndex::finish`].
    pub fn occupied(&self) -> &[u32] {
        debug_assert!(!self.dirty, "call finish() before querying");
        &self.occupied
    }

    /// Calls `f` for every live entry whose cell intersects `rect`.
    ///
    /// Chooses between scanning the occupied cells and scanning the rectangle
    /// cells, whichever is cheaper for the current density.
    pub fn for_each_in_rect(&self, rect: CellRect, mut f: impl FnMut(&T)) {
        debug_assert!(!self.dirty, "call finish() before querying");
        let rect = rect.clamped(&self.grid);
        if rect.area() == 0 {
            return;
        }
        if self.occupied.len() * 2 < rect.area() {
            for &cell in &self.occupied {
                let (cx, cy) = self.grid.cell_xy(cell as usize);
                if rect.contains(cx, cy) {
                    for value in self.cell(cell as usize) {
                        f(value);
                    }
                }
            }
        } else {
            for cy in rect.min_y()..=rect.max_y() {
                for cx in rect.min_x()..=rect.max_x() {
                    for value in self.cell(self.grid.cell_offset(cx, cy)) {
                        f(value);
                    }
                }
            }
        }
    }

    /// Calls `f` for every live entry in a cell that intersects the circle
    /// `center`/`radius` (world units).
    ///
    /// This is a conservative broadphase: an entry may be yielded when its
    /// cell intersects the circle even if the entry's exact position is
    /// outside it. Callers that need exactness filter by distance.
    pub fn for_each_in_circle(&self, center: (i32, i32), radius: i32, mut f: impl FnMut(&T)) {
        debug_assert!(!self.dirty, "call finish() before querying");
        let radius = radius.max(0);
        let limit = i64::from(radius) * i64::from(radius);
        let cell_size = i64::from(self.grid.cell_size());
        let (cx, cy) = self.grid.cell_coords(center.0, center.1);
        // Rings past the grid's own reach emit no cells, so clamp there: a
        // huge radius must not turn into a multi-billion iteration loop.
        let reach = i64::from(
            cx.max(self.grid.cells_w() - 1 - cx)
                .max(cy.max(self.grid.cells_h() - 1 - cy))
                .max(0),
        ) + 1;
        let max_ring = (i64::from(radius) / cell_size + 2).min(reach);
        for ring in 0..=max_ring {
            // Any cell of this ring is at least (ring - 1) cells away.
            let lower = (ring - 1).max(0) * cell_size;
            if lower.saturating_mul(lower) > limit {
                break;
            }
            self.grid
                .for_each_cell_in_ring(cx, cy, ring as i32, |cell| {
                    let (x, y) = self.grid.cell_xy(cell);
                    if self.grid.cell_distance_sq(center, x, y) <= limit {
                        for value in self.cell(cell) {
                            f(value);
                        }
                    }
                });
        }
    }

    /// Alias for [`SpatialIndex::for_each_in_circle`]: the entries around
    /// `position` within `radius` world units.
    pub fn neighbors(&self, position: (i32, i32), radius: i32, f: impl FnMut(&T)) {
        self.for_each_in_circle(position, radius, f);
    }
}
