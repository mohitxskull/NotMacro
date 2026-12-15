//! A generation-stamped, reusable bucket index over a [`Grid`].

mod compact;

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
/// Cells are visited in ascending row-major order and entries inside a cell
/// follow their handle slot index, so iteration is fully determined by the
/// sequence of index operations.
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
    pub fn clear(&mut self) {
        self.slots.clear();
        self.free.clear();
        self.live = 0;
        self.order.clear();
        self.occupied.clear();
        self.dirty = true;
        self.compacted = false;
    }

    /// Inserts `value` at world position `(x, y)` and returns its handle.
    pub fn insert(&mut self, (x, y): (i32, i32), value: T) -> Handle {
        let cell = self.grid.cell_index(x, y) as u32;
        let id = self.next_id;
        self.next_id += 1;
        let slot = match self.free.pop() {
            Some(index) => {
                let slot = &mut self.slots[index as usize];
                slot.value = Some(value);
                slot.cell = cell;
                slot.id = id;
                index
            }
            None => {
                self.slots.push(Slot {
                    value: Some(value),
                    cell,
                    id,
                });
                (self.slots.len() - 1) as u32
            }
        };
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

        let Self {
            epoch,
            stamps,
            counts,
            starts,
            cursor,
            touched,
            slots,
            live,
            order,
            occupied,
            ..
        } = self;

        *epoch = epoch.wrapping_add(1);
        if *epoch == 0 {
            stamps.fill(0);
            *epoch = 1;
        }
        occupied.clear();
        if *live == 0 {
            order.clear();
            return;
        }

        for slot in slots.iter() {
            if slot.value.is_some() {
                let cell = slot.cell as usize;
                if stamps[cell] != *epoch {
                    stamps[cell] = *epoch;
                    counts[cell] = 0;
                    touched[cell / 64] |= 1 << (cell % 64);
                }
                counts[cell] += 1;
            }
        }

        // Cells are discovered in ascending row-major order from the bitmap,
        // so no sort is needed and `occupied` is cache-friendly to scan.
        let mut running = 0u32;
        for (word_index, word) in touched.iter_mut().enumerate() {
            let mut bits = *word;
            *word = 0;
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let cell = word_index * 64 + bit;
                starts[cell] = running;
                cursor[cell] = running;
                occupied.push(cell as u32);
                running += counts[cell];
            }
        }
        debug_assert_eq!(running as usize, *live);

        order.resize(*live, 0);
        for (slot_index, slot) in slots.iter().enumerate() {
            if slot.value.is_some() {
                let cell = slot.cell as usize;
                let at = &mut cursor[cell];
                order[*at as usize] = slot_index as u32;
                *at += 1;
            }
        }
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
