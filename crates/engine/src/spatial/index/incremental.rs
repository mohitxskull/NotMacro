//! Incremental per-entity broadphase updates.
//!
//! Rebuilding a 300k-entry index every tick is dominated by re-gathering every
//! value into cell order. [`SpatialIndex::begin_update`] /
//! [`SpatialIndex::upsert`] / [`SpatialIndex::end_update`] let a caller
//! re-submit only the entries it still has: unchanged entities keep their slot,
//! moved entities are re-bucketed, and entries that are not re-submitted are
//! removed. The cell order is then rebuilt once.
//!
//! # Determinism
//!
//! The order is the same documented order as [`SpatialIndex::finish`]:
//! ascending cell index and, inside a cell, ascending slot index. Slot indices
//! are assigned by the sequence of inserts/reuses, which is a deterministic
//! function of the operation sequence. Two peers that perform the same
//! operations see the same order; a caller comparing against a full rebuild
//! must compare per-cell contents as multisets, because incremental reuse can
//! assign different slot indices than a fresh build.
//!
//! # Mixing with the handle API
//!
//! `insert`/`update`/`remove` may be called inside a bracket: `end_update`
//! recomputes the cell counts and the live total from the slots, so it cannot
//! leave a hole or a duplicate in the order table. The key map is only touched
//! by the keyed operations (and by `remove`, which drops the removed slot's
//! key).

use super::{Slot, SpatialIndex};

impl<T> SpatialIndex<T> {
    /// Starts an incremental update bracket.
    ///
    /// Every live entry that should survive must be re-submitted with
    /// [`SpatialIndex::upsert`] before [`SpatialIndex::end_update`]; entries
    /// not seen are removed, so despawns need no explicit handle. The index
    /// may come from `finish`/`finish_compact`, a previous update or `clear`.
    pub fn begin_update(&mut self) {
        debug_assert!(!self.updating, "nested incremental update");
        self.updating = true;
        self.seen_epoch = self.seen_epoch.wrapping_add(1);
        if self.seen_epoch == 0 {
            for slot in &mut self.slots {
                slot.seen = 0;
            }
            self.seen_epoch = 1;
        }
    }

    /// Inserts or moves the entry registered under `key`.
    ///
    /// `key` is a caller-chosen identifier (for example a runtime entity id);
    /// re-submitting a key replaces that entry. Any `u32` is a valid key - the
    /// map is sparse, so a large key costs no more than a small one. Must be
    /// called between [`SpatialIndex::begin_update`] and
    /// [`SpatialIndex::end_update`].
    pub fn upsert(&mut self, key: u32, (x, y): (i32, i32), value: T) {
        debug_assert!(self.updating, "call begin_update first");
        let cell = self.grid.cell_index(x, y) as u32;
        let epoch = self.seen_epoch;
        if let Some(&mapped) = self.keys.get(&key) {
            let index = (mapped - 1) as usize;
            let slot = &mut self.slots[index];
            if slot.value.is_some() && slot.key == Some(key) {
                slot.seen = epoch;
                slot.value = Some(value);
                slot.cell = cell;
                return;
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        let index = match self.free.pop() {
            Some(index) => {
                self.slots[index as usize] = Slot::new(value, cell, id, Some(key));
                index
            }
            None => {
                self.slots.push(Slot::new(value, cell, id, Some(key)));
                (self.slots.len() - 1) as u32
            }
        };
        self.slots[index as usize].seen = epoch;
        self.keys.insert(key, index + 1);
    }

    /// Ends the bracket: removes unseen entries and rebuilds the cell order.
    ///
    /// Returns the number of live entries. Counts and the live total are
    /// recomputed from the slots, so handle-API mutations inside the bracket
    /// are absorbed rather than leaving the order table inconsistent. Queries
    /// are valid afterwards; the compacted slot layout is not maintained.
    pub fn end_update(&mut self) -> usize {
        debug_assert!(self.updating, "no incremental update in progress");
        self.updating = false;
        let epoch = self.seen_epoch;
        for index in 0..self.slots.len() {
            let slot = &mut self.slots[index];
            if slot.value.is_some() && slot.seen != epoch {
                slot.value = None;
                if let Some(key) = slot.key {
                    self.keys.remove(&key);
                }
                self.free.push(index as u32);
            }
        }

        // Recompute rather than trust the per-operation bookkeeping: this is
        // one sequential pass and makes any interleaving of the handle API
        // safe.
        self.counts.fill(0);
        let mut live = 0usize;
        for slot in &self.slots {
            if slot.value.is_some() {
                self.counts[slot.cell as usize] += 1;
                live += 1;
            }
        }
        self.live = live;
        self.dirty = false;
        self.rebuild_order();
        self.live
    }

    /// Rebuilds `starts`, `occupied` and `order` from the recomputed counts.
    fn rebuild_order(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.stamps.fill(0);
            self.epoch = 1;
        }
        self.occupied.clear();
        let mut running = 0u32;
        for cell in 0..self.counts.len() {
            let count = self.counts[cell];
            if count > 0 {
                self.stamps[cell] = self.epoch;
                self.starts[cell] = running;
                self.cursor[cell] = running;
                self.occupied.push(cell as u32);
                running += count;
            }
        }
        debug_assert_eq!(running as usize, self.live);

        self.order.resize(self.live, 0);
        for (slot_index, slot) in self.slots.iter().enumerate() {
            if slot.value.is_some() {
                let cell = slot.cell as usize;
                let at = &mut self.cursor[cell];
                self.order[*at as usize] = slot_index as u32;
                *at += 1;
            }
        }
        self.compacted = false;
    }
}
