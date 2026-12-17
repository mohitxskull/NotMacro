//! Reusable, generation-stamped tables for the simulation hot paths.
//!
//! Both replace containers that were `clear()`ed and refilled every tick
//! (`BTreeMap`/`BTreeSet`), whose clearing frees nodes and therefore allocates
//! on the next fill. These only ever bump a generation counter or overwrite a
//! slot, so steady-state ticks do not allocate.

/// Fixed 64-bit mixing function (the SplitMix64 finalizer).
///
/// The tables here are keyed by stable ids, which are handed out
/// monotonically. A fixed, process-independent hash keeps results
/// deterministic across runs; `std`'s `RandomState` must never be used because
/// its seed is random per process. The identifiers are not attacker-controlled
/// in a way that matters for the simulation, and the finalizer already spreads
/// sequential ids over all bits.
pub(crate) fn hash_u64(key: u64) -> u64 {
    let mut z = key.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Slot index for `key` in a table whose capacity is `mask + 1`.
///
/// The mask is applied in `u64` *before* narrowing to `usize`, so only the low
/// `log2(capacity)` bits are ever consumed. That makes the cast lossless in
/// effect even on 32-bit targets, where `usize` is narrower than the id.
#[inline]
pub(crate) fn slot_index(key: u64, mask: usize) -> usize {
    (hash_u64(key) & mask as u64) as usize
}

/// One open-addressing slot. `stamp == epoch` means the slot holds a live entry
/// for the current generation; any other stamp means it is free.
#[derive(Clone, Copy, Debug)]
struct Slot<T> {
    stamp: u32,
    key: u64,
    value: T,
}

impl<T: Copy + Default> Slot<T> {
    fn empty() -> Self {
        Self {
            stamp: 0,
            key: 0,
            value: T::default(),
        }
    }
}

/// Generation-stamped open-addressing table keyed by a monotonic integer id.
///
/// `begin` bumps a generation counter (an O(1) clear), `insert` probes with
/// [`hash_u64`] and `get` returns a value only when its slot belongs to the
/// live generation.
///
/// Storage is sized by the number of live entries, not by the largest id ever
/// issued: ids are monotonic and never reused, so a dense `Vec` indexed by id
/// would grow forever even though few entries are live at once. Slots are
/// reused across generations and capacity is retained across `begin`, so a
/// steady-state tick does not allocate.
///
/// Collision handling is linear probing over a power-of-two slot count (index
/// masking). There are no deletions within a generation, hence no tombstones:
/// an insert takes the first slot that is free this generation, and a lookup
/// stops at the first such slot. Stale slots from older generations count as
/// free, which is correct because an insert never places an entry past one.
/// The table grows (rehashing only the live entries) once the live count would
/// exceed ~70% of the slots.
#[derive(Debug)]
pub(crate) struct StampedTable<T: Copy + Default> {
    epoch: u32,
    /// Entries inserted since the last `begin`.
    live: usize,
    slots: Vec<Slot<T>>,
}

impl<T: Copy + Default> StampedTable<T> {
    pub(crate) fn new() -> Self {
        Self {
            epoch: 0,
            live: 0,
            slots: Vec::new(),
        }
    }

    /// Starts a new generation, invalidating every previously inserted slot.
    pub(crate) fn begin(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            // Generation 0 is reserved for "never written"; after wrapping,
            // clear once and resume at 1.
            for slot in &mut self.slots {
                slot.stamp = 0;
            }
            self.epoch = 1;
        }
        self.live = 0;
    }

    /// Writes `value` under `key` for the current generation.
    pub(crate) fn insert(&mut self, key: u64, value: T) {
        if self.epoch == 0 {
            self.begin();
        }
        if self.slots.is_empty() {
            self.grow();
        }
        // An overwrite must not grow: probe for the key before checking load.
        if let Ok(index) = self.probe(key) {
            self.slots[index].value = value;
            return;
        }
        if (self.live + 1) * 10 > self.slots.len() * 7 {
            self.grow();
        }
        let index = match self.probe(key) {
            Err(index) => index,
            Ok(_) => unreachable!("an absent key stays absent across a grow"),
        };
        self.slots[index] = Slot {
            stamp: self.epoch,
            key,
            value,
        };
        self.live += 1;
    }

    /// The value written under `key` this generation, if any.
    pub(crate) fn get(&self, key: u64) -> Option<T> {
        if self.slots.is_empty() {
            return None;
        }
        self.probe(key).ok().map(|index| self.slots[index].value)
    }

    /// Slot count (used by tests to check capacity retention).
    #[cfg(test)]
    pub(crate) fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// Probes `key`: `Ok(index)` for an existing entry, `Err(index)` for the
    /// first slot free this generation.
    fn probe(&self, key: u64) -> Result<usize, usize> {
        debug_assert!(!self.slots.is_empty());
        let mask = self.slots.len() - 1;
        let mut index = slot_index(key, mask);
        let mut probes = 0usize;
        loop {
            debug_assert!(probes <= self.slots.len(), "probe loop must terminate");
            probes += 1;
            let slot = &self.slots[index];
            if slot.stamp != self.epoch {
                return Err(index);
            }
            if slot.key == key {
                return Ok(index);
            }
            index = (index + 1) & mask;
        }
    }

    /// Doubles the slot count (or allocates the first slots), rehashing only
    /// the entries of the live generation. Entries from older generations are
    /// dropped on the way.
    fn grow(&mut self) {
        debug_assert_ne!(self.epoch, 0, "occupancy is compared against the epoch");
        let capacity = if self.slots.is_empty() {
            8
        } else {
            self.slots.len() * 2
        };
        let mask = capacity - 1;
        let mut slots = vec![Slot::empty(); capacity];
        for slot in &self.slots {
            if slot.stamp != self.epoch {
                continue;
            }
            let mut index = slot_index(slot.key, mask);
            let mut probes = 0usize;
            while slots[index].stamp == self.epoch {
                debug_assert!(probes <= capacity, "rehash probe loop must terminate");
                probes += 1;
                index = (index + 1) & mask;
            }
            slots[index] = Slot {
                stamp: self.epoch,
                key: slot.key,
                value: slot.value,
            };
        }
        self.slots = slots;
    }
}

/// Generation-stamped per-tile flags (used for movement reservations).
#[derive(Debug)]
pub(crate) struct TileStamps {
    epoch: u32,
    stamps: Vec<u32>,
}

impl TileStamps {
    pub(crate) fn new(len: usize) -> Self {
        Self {
            epoch: 0,
            stamps: vec![0; len],
        }
    }

    /// Starts a new generation, clearing every flag.
    pub(crate) fn begin(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.stamps.fill(0);
            self.epoch = 1;
        }
    }

    /// Whether the flag at `index` is set in the current generation.
    pub(crate) fn contains(&self, index: usize) -> bool {
        self.epoch != 0 && self.stamps[index] == self.epoch
    }

    /// Sets the flag at `index`, returning `true` when it was not already set.
    pub(crate) fn insert(&mut self, index: usize) -> bool {
        if self.stamps[index] == self.epoch {
            false
        } else {
            self.stamps[index] = self.epoch;
            true
        }
    }
}

#[cfg(test)]
mod tests;
