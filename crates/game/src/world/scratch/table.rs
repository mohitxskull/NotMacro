//! Reusable, generation-stamped tables for the simulation hot paths.
//!
//! Both replace containers that were `clear()`ed and refilled every tick
//! (`BTreeMap`/`BTreeSet`), whose clearing frees nodes and therefore allocates
//! on the next fill. These only ever bump a generation counter or overwrite a
//! slot, so steady-state ticks do not allocate.

/// Dense, generation-stamped table keyed by a monotonic integer id.
///
/// `begin` bumps a generation counter, `insert` overwrites a slot (growing the
/// backing `Vec` only when a new maximum id appears) and `get` returns a value
/// only when its stamp matches the live generation. Lookup is O(1) and
/// deterministic.
#[derive(Debug)]
pub(crate) struct StampedTable<T: Copy + Default> {
    epoch: u32,
    slots: Vec<(u32, T)>,
}

impl<T: Copy + Default> StampedTable<T> {
    pub(crate) fn new() -> Self {
        Self {
            epoch: 0,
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
                slot.0 = 0;
            }
            self.epoch = 1;
        }
    }

    /// Writes `value` at `index` for the current generation.
    pub(crate) fn insert(&mut self, index: usize, value: T) {
        if index >= self.slots.len() {
            self.slots.resize(index + 1, (0, T::default()));
        }
        self.slots[index] = (self.epoch, value);
    }

    /// The value written at `index` this generation, if any.
    pub(crate) fn get(&self, index: usize) -> Option<T> {
        self.slots
            .get(index)
            .and_then(|&(stamp, value)| (stamp == self.epoch).then_some(value))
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
