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
    /// # Handle invalidation
    ///
    /// Every [`Handle`](super::Handle) obtained before this call becomes
    /// stale, because slot indices are reassigned by cell order. Stale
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
            target.push(Slot {
                value: source.value.take(),
                cell: source.cell,
                id: source.id,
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
