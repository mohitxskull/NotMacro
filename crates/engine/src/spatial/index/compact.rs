//! Opt-in cell-ordered compaction and the contiguous cell query.
//!
//! [`SpatialIndex::finish`](super::SpatialIndex::finish) groups entries by cell
//! in `order`, but the values themselves stay scattered through the
//! handle-addressed slot storage, so a cell scan chases one indirection per
//! entry. [`SpatialIndex::compact`] rewrites the slots in cell order, after
//! which [`SpatialIndex::cell_contiguous`] walks one contiguous slice.
//!
//! Compaction is opt-in and invalidates handles. The default behaviour of the
//! index is unchanged, and [`SpatialIndex::cell`](super::SpatialIndex::cell)
//! keeps working after compaction too (its `order` becomes the identity).

use std::slice::Iter;

use super::{Slot, SpatialIndex};

impl<T> SpatialIndex<T> {
    /// Reorders the live entries so each cell occupies one contiguous slice.
    ///
    /// Requires a preceding [`SpatialIndex::finish`]; does nothing when the
    /// index is dirty. Afterwards the slot storage is ordered by ascending
    /// cell index and, inside a cell, by the order `finish` produced, so
    /// [`SpatialIndex::cell_contiguous`] scans memory linearly.
    ///
    /// Must not be called inside an incremental update bracket (see
    /// [`SpatialIndex::begin_update`](super::SpatialIndex::begin_update)): it
    /// permutes the slots that bracket's bookkeeping is indexed by. Debug
    /// builds assert.
    ///
    /// # Handle invalidation
    ///
    /// [`Handle`](super::Handle)s obtained before this call must not be
    /// relied on: slot indices are reassigned by cell order, so an entry that
    /// did not move may keep its handle while every other one changes. Stale
    /// handles are rejected safely (`get`, `remove` and `update` compare the
    /// stored id), never aliased to another entry. Call this only when
    /// handles are not kept across it - for example when an index is rebuilt
    /// every tick and queried by cell only.
    ///
    /// # Cost
    ///
    /// O(live) moves. The previous allocation is kept as a spare so repeated
    /// rebuild/compact cycles do not allocate.
    pub fn compact(&mut self) {
        debug_assert!(!self.updating, "compact() inside an update bracket");
        debug_assert!(!self.dirty, "compact() requires finish()");
        if self.dirty {
            return;
        }
        let live = self.order.len();
        let mut target = std::mem::take(&mut self.spare);
        target.clear();
        target.reserve(live);
        for &slot in &self.order {
            let source = &mut self.slots[slot as usize];
            let position = target.len();
            if source.key != u32::MAX {
                // Keep the incremental key map pointing at the moved slot.
                self.keys.insert(source.key, position as u32 + 1);
            }
            target.push(Slot {
                value: source.value.take(),
                cell: source.cell,
                id: source.id,
                key: source.key,
            });
        }
        self.order.clear();
        self.order.extend(0..live as u32);
        self.free.clear();
        self.spare = std::mem::replace(&mut self.slots, target);
        self.compacted = true;
    }

    /// Live entries in `cell`, walking a contiguous slice after
    /// [`SpatialIndex::compact`].
    ///
    /// Falls back to the handle-indexed order when the index was not
    /// compacted, so it is always equivalent to
    /// [`SpatialIndex::cell`](super::SpatialIndex::cell). Requires a preceding
    /// [`SpatialIndex::finish`].
    pub fn cell_contiguous(&self, cell: usize) -> CellValues<'_, T> {
        debug_assert!(!self.dirty, "call finish() before querying");
        let (start, len) = self.cell_range(cell);
        CellValues {
            slots: &self.slots,
            order: self.order[start..start + len].iter(),
            contiguous: self.slots[start..start + len].iter(),
            compacted: self.compacted,
        }
    }
}

impl<T> SpatialIndex<T> {
    /// Recomputes the per-cell counts, start offsets and occupied list.
    ///
    /// Shared by [`SpatialIndex::finish`](super::SpatialIndex::finish) and
    /// [`SpatialIndex::finish_compact`]. Returns the number of live entries.
    pub(super) fn regroup(&mut self) -> usize {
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
            return 0;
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
        *live
    }

    /// Fills `order` with the slot indices grouped by cell (the default query
    /// layout).
    pub(super) fn fill_order(&mut self, live: usize) {
        if live == 0 {
            return;
        }
        self.order.resize(live, 0);
        for (slot_index, slot) in self.slots.iter().enumerate() {
            if slot.value.is_some() {
                let cell = slot.cell as usize;
                let at = &mut self.cursor[cell];
                self.order[*at as usize] = slot_index as u32;
                *at += 1;
            }
        }
    }

    /// [`SpatialIndex::finish`](super::SpatialIndex::finish) fused with
    /// [`SpatialIndex::compact`].
    ///
    /// The counting sort that `finish` already performs knows each cell's
    /// start offset and entry count, so this writes each live value straight
    /// into its final cell-ordered slot instead of first filling `order` and
    /// then permuting the slots. That removes the second random pass over the
    /// slot storage: one sequential read pass with random writes, rather than
    /// a random read pass plus a sequential write pass.
    ///
    /// Afterwards the index is in the same state as `finish(); compact();`:
    /// `order` is the identity, entries ascend by cell (and keep the previous
    /// per-cell order), handles are invalidated and the spare allocation is
    /// rotated for the next rebuild. Default [`SpatialIndex::finish`] behaviour
    /// is untouched. Must not be called inside an incremental update bracket;
    /// debug builds assert.
    pub fn finish_compact(&mut self) {
        debug_assert!(!self.updating, "finish_compact() inside an update bracket");
        if !self.dirty {
            if !self.compacted {
                self.compact();
            }
            return;
        }
        self.dirty = false;
        self.compacted = false;
        let live = self.regroup();

        // The empty case still rotates the spare allocation and clears the
        // free list, exactly like `compact()` with zero live entries, so a
        // later insert reuses the same slots on both paths.
        let mut target = std::mem::take(&mut self.spare);
        target.clear();
        target.reserve(live);
        if live != 0 {
            target.resize_with(live, || Slot {
                value: None,
                cell: 0,
                id: 0,
                key: u32::MAX,
            });
            for &cell in &self.occupied {
                self.cursor[cell as usize] = self.starts[cell as usize];
            }
            let keys = &mut self.keys;
            for slot in self.slots.iter_mut() {
                if let Some(value) = slot.value.take() {
                    let cell = slot.cell as usize;
                    let at = &mut self.cursor[cell];
                    let position = *at as usize;
                    if slot.key != u32::MAX {
                        keys.insert(slot.key, position as u32 + 1);
                    }
                    target[position] = Slot {
                        value: Some(value),
                        cell: slot.cell,
                        id: slot.id,
                        key: slot.key,
                    };
                    *at += 1;
                }
            }
        }
        self.order.clear();
        self.order.extend(0..live as u32);
        self.free.clear();
        self.spare = std::mem::replace(&mut self.slots, target);
        self.compacted = true;
    }
}

/// Iterator over one cell's live entries.
///
/// Uses the contiguous slot slice when the index is compacted, otherwise the
/// per-cell handle order. Created by
/// [`SpatialIndex::cell_contiguous`](super::SpatialIndex::cell_contiguous).
pub struct CellValues<'a, T> {
    slots: &'a [Slot<T>],
    order: Iter<'a, u32>,
    contiguous: Iter<'a, Slot<T>>,
    compacted: bool,
}

impl<'a, T> Iterator for CellValues<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<&'a T> {
        if self.compacted {
            self.contiguous.find_map(|slot| slot.value.as_ref())
        } else {
            let slots = self.slots;
            self.order
                .find_map(|&slot| slots[slot as usize].value.as_ref())
        }
    }
}
