//! Incremental per-entity broadphase updates.
//!
//! Rebuilding a 300k-entry index every tick is dominated by re-gathering every
//! value into cell order. [`SpatialIndex::begin_update`] /
//! [`SpatialIndex::upsert`] / [`SpatialIndex::end_update`] let a caller
//! re-submit only the entries it still has: unchanged entities keep their slot,
//! moved entities are re-bucketed, and entries that are not re-submitted are
//! removed. The cell order is then rebuilt once.
//!
//! The per-slot bookkeeping (caller key, seen generation) fits in the slot's
//! existing padding plus one parallel `Vec<u32>` that only exists once an
//! update has run, so the default handle-based layout pays nothing for it.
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
//! leave a hole or a duplicate in the order table. Do not call `compact` or
//! `finish_compact` inside a bracket (they permute the slots the update
//! bookkeeping is indexed by); debug builds assert. `clear` ends a bracket.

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
            self.slot_seen.fill(0);
            self.seen_epoch = 1;
        }
        if self.slot_seen.len() < self.slots.len() {
            self.slot_seen.resize(self.slots.len(), 0);
        }
    }

    /// Inserts or moves the entry registered under `key`.
    ///
    /// `key` is a caller-chosen identifier (for example a runtime entity id);
    /// re-submitting a key replaces that entry. `u32::MAX` is reserved as the
    /// "no key" sentinel and panics. Must be called between
    /// [`SpatialIndex::begin_update`] and [`SpatialIndex::end_update`].
    pub fn upsert(&mut self, key: u32, (x, y): (i32, i32), value: T) {
        assert!(
            key != u32::MAX,
            "u32::MAX is reserved as the no-key sentinel"
        );
        debug_assert!(self.updating, "call begin_update first");
        let cell = self.grid.cell_index(x, y) as u32;
        let epoch = self.seen_epoch;
        if let Some(&mapped) = self.keys.get(&key) {
            let index = (mapped - 1) as usize;
            let slot = &mut self.slots[index];
            if slot.value.is_some() && slot.key == key {
                let moved = slot.cell != cell;
                slot.value = Some(value);
                slot.cell = cell;
                self.slot_seen[index] = epoch;
                if moved {
                    self.dirty = true;
                    self.compacted = false;
                }
                return;
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        let index = match self.free.pop() {
            Some(index) => {
                self.slots[index as usize] = Slot::new(value, cell, id, key);
                index
            }
            None => {
                self.slots.push(Slot::new(value, cell, id, key));
                (self.slots.len() - 1) as u32
            }
        };
        if self.slot_seen.len() <= index as usize {
            self.slot_seen.resize(index as usize + 1, 0);
        }
        self.slot_seen[index as usize] = epoch;
        self.keys.insert(key, index + 1);
        // A newly allocated (or recycled tombstone) slot is a new live entry,
        // and the grouping no longer matches the slots.
        self.live += 1;
        self.dirty = true;
        self.compacted = false;
    }

    /// Ends the bracket: removes unseen entries and rebuilds the cell order.
    ///
    /// Returns the number of live entries. Counts and the live total are
    /// recomputed from the slots, so handle-API mutations inside the bracket
    /// are absorbed rather than leaving the order table inconsistent. Queries
    /// are valid afterwards; the compacted slot layout is not maintained.
    ///
    /// If no bracket is open (for example because [`SpatialIndex::clear`]
    /// ended it), debug builds assert and release builds repair the query state
    /// with [`SpatialIndex::finish`] and return the current live total, so an
    /// abandoned bracket cannot drop entries or leave stale cell slices.
    pub fn end_update(&mut self) -> usize {
        debug_assert!(self.updating, "no incremental update in progress");
        if !self.updating {
            // `clear` ends the bracket and leaves the index dirty: rebuild so
            // queries never read a stale order table, then report the truth.
            self.finish();
            return self.live;
        }
        self.updating = false;
        let epoch = self.seen_epoch;
        for index in 0..self.slots.len() {
            let seen = self.slot_seen.get(index).copied().unwrap_or(0);
            let slot = &mut self.slots[index];
            if slot.value.is_some() && seen != epoch {
                slot.value = None;
                if slot.key != u32::MAX {
                    self.keys.remove(&slot.key);
                    slot.key = u32::MAX;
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
