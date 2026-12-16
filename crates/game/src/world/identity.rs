//! Game-owned stable entity identity.
//!
//! `StableId` is the identity that survives save/restore. `hecs::Entity`
//! handles are only runtime locators: they are reused and their generations
//! change, while a `StableId` is assigned once at spawn and never changes.
//!
//! Every entity carries a [`StableId`] component. Cross-entity references that
//! are part of the persistent state (`Order::Attack`, `Projectile::target`)
//! store a `StableId`, and the game's identity index resolves it to the current
//! `hecs` handle.

use notmacro_engine::prelude::EntityHandle as Entity;

use super::scratch::slot_index;
use super::Game;

/// A monotonic, game-owned entity identity.
///
/// Ids are handed out from the game's identity counter in spawn order and are
/// never reused, so they are stable across despawn/respawn churn and across a
/// save/restore round trip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StableId(u64);

impl StableId {
    /// Wraps a raw integer, e.g. when decoding a save.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// The raw integer value, used by the save codec and the checksum.
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Initial capacity hint for the identity index.
///
/// The index is now sized by the live entity set (an open-addressing table that
/// grows as entities spawn), so there is nothing to reserve for a whole match:
/// ids are never reused, and reserving by id range was exactly the unbounded
/// growth this table used to have. Kept as a named constant so the construction
/// site stays source-compatible.
pub(super) const ID_SLOT_RESERVE: usize = 0;

/// One open-addressing slot of [`StableIndex`].
#[derive(Clone, Copy, Debug, Default)]
enum Slot {
    /// Never written, or vacated by a backward-shift deletion.
    #[default]
    Empty,
    /// A live mapping.
    Occupied { key: StableId, entity: Entity },
}

/// Live-sized resolution index from persistent identity to runtime handle.
///
/// Keyed by [`StableId`] in an open-addressing table with linear probing, so
/// storage follows the number of live entities rather than the largest id ever
/// issued (ids are monotonic and never reused). `remove` uses backward-shift
/// deletion: no tombstones are left behind, so lookups stay short and no
/// tombstone-driven rehash is ever needed. The table grows only when the live
/// count would exceed ~70% of the slots.
#[derive(Debug, Default)]
pub(super) struct StableIndex {
    slots: Vec<Slot>,
    live: usize,
}

impl StableIndex {
    /// An empty index with room for `capacity` ids before it reallocates.
    pub(super) fn with_capacity(capacity: usize) -> Self {
        if capacity == 0 {
            return Self::default();
        }
        // Two slots per entry keeps the load factor below the 70% threshold.
        let slots = capacity.saturating_mul(2).next_power_of_two().max(8);
        Self {
            slots: vec![Slot::Empty; slots],
            live: 0,
        }
    }

    /// Records `entity` under `id`.
    pub(super) fn insert(&mut self, id: StableId, entity: Entity) {
        if (self.live + 1) * 10 > self.slots.len() * 7 {
            self.grow();
        }
        let mask = self.slots.len() - 1;
        let mut index = slot_index(id.get(), mask);
        loop {
            match self.slots[index] {
                Slot::Empty => {
                    self.slots[index] = Slot::Occupied { key: id, entity };
                    self.live += 1;
                    return;
                }
                Slot::Occupied { key, .. } if key == id => {
                    self.slots[index] = Slot::Occupied { key: id, entity };
                    return;
                }
                Slot::Occupied { .. } => index = (index + 1) & mask,
            }
        }
    }

    /// Drops the mapping for `id`, if any.
    pub(super) fn remove(&mut self, id: StableId) {
        let Some(index) = self.find(id) else {
            return;
        };
        // Backward-shift deletion: pull later entries of the same probe run
        // into the hole when the hole is not on their lookup path, then empty
        // the final hole. This leaves no tombstones behind.
        let mask = self.slots.len() - 1;
        let mut hole = index;
        let mut probe = (hole + 1) & mask;
        while let Slot::Occupied { key, entity } = self.slots[probe] {
            let home = slot_index(key.get(), mask);
            // `home` in `(hole, probe]` means the hole lies on this entry's
            // probe path, so moving it back would make it unreachable.
            let to_home = home.wrapping_sub(hole) & mask;
            let to_probe = probe.wrapping_sub(hole) & mask;
            let blocked = to_home != 0 && to_home <= to_probe;
            if !blocked {
                self.slots[hole] = Slot::Occupied { key, entity };
                hole = probe;
            }
            probe = (probe + 1) & mask;
        }
        self.slots[hole] = Slot::Empty;
        self.live -= 1;
    }

    /// The runtime handle currently mapped to `id` (used by persistence tests).
    #[cfg(test)]
    pub(super) fn get(&self, id: StableId) -> Option<Entity> {
        match self.slots.get(self.find(id)?)? {
            Slot::Occupied { entity, .. } => Some(*entity),
            Slot::Empty => None,
        }
    }

    /// Number of live mappings (used by persistence tests).
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.live
    }

    /// Slot count (used by tests to check capacity retention).
    #[cfg(test)]
    pub(super) fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// Slot index holding `id`, if it is live.
    fn find(&self, id: StableId) -> Option<usize> {
        if self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut index = slot_index(id.get(), mask);
        loop {
            match self.slots[index] {
                Slot::Empty => return None,
                Slot::Occupied { key, .. } if key == id => return Some(index),
                Slot::Occupied { .. } => index = (index + 1) & mask,
            }
        }
    }

    /// Doubles the slot count and reinserts every live mapping.
    fn grow(&mut self) {
        let capacity = if self.slots.is_empty() {
            8
        } else {
            self.slots.len() * 2
        };
        let mask = capacity - 1;
        let mut slots = vec![Slot::Empty; capacity];
        for slot in &self.slots {
            let Slot::Occupied { key, entity } = *slot else {
                continue;
            };
            let mut index = slot_index(key.get(), mask);
            while !matches!(slots[index], Slot::Empty) {
                index = (index + 1) & mask;
            }
            slots[index] = Slot::Occupied { key, entity };
        }
        self.slots = slots;
    }
}

/// Takes the next id from a raw counter.
///
/// Free function so callers that already borrow `Game` fields disjointly (for
/// example [`Game::spawn_armies`]) can use it without borrowing all of `self`.
pub(super) fn take_stable_id(next: &mut u64) -> StableId {
    let id = StableId::new(*next);
    *next += 1;
    id
}

/// Records a freshly spawned entity in the stable-id index.
pub(super) fn track_entity(index: &mut StableIndex, id: StableId, entity: Entity) {
    index.insert(id, entity);
}

impl Game {
    /// Allocates the next stable id.
    pub(super) fn alloc_stable_id(&mut self) -> StableId {
        take_stable_id(&mut self.identity.next_id)
    }

    /// Records a freshly spawned entity in the stable-id index.
    pub(super) fn register_stable(&mut self, id: StableId, entity: Entity) {
        track_entity(&mut self.identity.index, id, entity);
    }

    /// Despawns an entity and drops its stable-id mapping.
    pub(super) fn despawn_tracked(&mut self, entity: Entity) -> bool {
        let id = self.ecs.get::<StableId>(entity).ok().map(|id| *id);
        if let Some(id) = id {
            self.identity.index.remove(id);
        }
        self.ecs.despawn(entity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(index: u32) -> Entity {
        // Build a valid runtime handle without an ECS: hecs entities are
        // `(id, generation)` pairs and `from_bits` rejects a zero generation.
        Entity::from_bits((1u64 << 32) | (u64::from(index) + 1)).expect("valid entity bits")
    }

    /// `count` distinct non-maximal ids whose home slot is `home`.
    fn keys_with_home(home: usize, mask: usize, count: usize) -> Vec<u64> {
        (0u64..u64::MAX)
            .filter(|&key| slot_index(key, mask) == home)
            .take(count)
            .collect()
    }

    #[test]
    fn removal_shifts_entries_across_the_ring_end() {
        let mut index = StableIndex::default();
        let mask = 7; // capacity 8 after the first insert
        let keys = keys_with_home(mask, mask, 2);
        index.insert(StableId::new(keys[0]), entity(1)); // last slot
        index.insert(StableId::new(keys[1]), entity(2)); // wraps to slot 0
        assert_eq!(index.capacity(), 8);

        index.remove(StableId::new(keys[0]));
        assert_eq!(index.get(StableId::new(keys[0])), None);
        assert_eq!(
            index.get(StableId::new(keys[1])),
            Some(entity(2)),
            "the wrapped entry must shift back across the end"
        );
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn removing_an_absent_id_is_a_no_op() {
        let mut index = StableIndex::default();
        index.remove(StableId::new(42));
        assert_eq!(index.len(), 0);
        index.insert(StableId::new(1), entity(1));
        index.remove(StableId::new(42));
        assert_eq!(index.len(), 1);
        assert_eq!(index.get(StableId::new(1)), Some(entity(1)));
    }

    #[test]
    fn max_id_survives_collisions_and_removals() {
        let mut index = StableIndex::default();
        index.insert(StableId::new(u64::MAX), entity(99));
        let mask = index.capacity() - 1;
        let keys = keys_with_home(slot_index(u64::MAX, mask), mask, 3);
        for (offset, &key) in keys.iter().enumerate() {
            index.insert(StableId::new(key), entity(offset as u32));
        }

        index.remove(StableId::new(keys[1]));
        assert_eq!(index.get(StableId::new(u64::MAX)), Some(entity(99)));
        assert_eq!(index.get(StableId::new(keys[0])), Some(entity(0)));
        assert_eq!(index.get(StableId::new(keys[1])), None);
        assert_eq!(index.get(StableId::new(keys[2])), Some(entity(2)));
    }

    #[test]
    fn capacity_is_retained_after_many_removals() {
        let mut index = StableIndex::default();
        for id in 0..100u64 {
            index.insert(StableId::new(id), entity(id as u32));
        }
        let capacity = index.capacity();
        for id in 0..100u64 {
            index.remove(StableId::new(id));
        }
        assert_eq!(index.len(), 0);
        assert_eq!(index.capacity(), capacity, "removal does not shrink");
        assert_eq!(index.get(StableId::new(0)), None);
    }

    #[test]
    fn inserts_and_resolves_ids() {
        let mut index = StableIndex::default();
        index.insert(StableId::new(3), entity(0));
        index.insert(StableId::new(1), entity(1));
        assert_eq!(index.get(StableId::new(3)), Some(entity(0)));
        assert_eq!(index.get(StableId::new(1)), Some(entity(1)));
        assert_eq!(index.get(StableId::new(2)), None);
        assert_eq!(index.len(), 2);
    }

    #[test]
    fn remove_keeps_later_collisions_reachable() {
        // Fill enough that collisions happen, then remove every other id and
        // check that the rest still resolve.
        let mut index = StableIndex::default();
        for id in 0..200u64 {
            index.insert(StableId::new(id), entity(id as u32));
        }
        for id in (0..200u64).step_by(2) {
            index.remove(StableId::new(id));
        }
        assert_eq!(index.len(), 100);
        for id in 0..200u64 {
            let expected = (id % 2 == 1).then(|| entity(id as u32));
            assert_eq!(index.get(StableId::new(id)), expected, "id {id}");
        }
    }

    #[test]
    fn remove_then_reinsert_reuses_the_slot() {
        let mut index = StableIndex::default();
        index.insert(StableId::new(5), entity(1));
        let capacity = index.capacity();
        index.remove(StableId::new(5));
        assert_eq!(index.get(StableId::new(5)), None);
        index.insert(StableId::new(5), entity(2));
        assert_eq!(index.get(StableId::new(5)), Some(entity(2)));
        assert_eq!(index.capacity(), capacity);
    }

    #[test]
    fn capacity_follows_the_live_set_not_the_id_range() {
        let mut index = StableIndex::default();
        index.insert(StableId::new(u64::MAX), entity(0));
        assert!(index.capacity() <= 8, "a huge id must not size the table");
        for id in 0..100u64 {
            index.insert(StableId::new(id), entity(id as u32));
        }
        assert!(index.capacity() < 512, "capacity tracks the live count");
        assert_eq!(index.len(), 101);
        assert_eq!(index.get(StableId::new(u64::MAX)), Some(entity(0)));
    }

    #[test]
    fn random_insert_remove_matches_a_reference_map() {
        use std::collections::BTreeMap;

        let mut index = StableIndex::default();
        let mut reference = BTreeMap::new();
        let mut state = 0x1234_5678_9ABC_DEF0u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..2_000 {
            let id = next() % 300;
            if next() % 3 == 0 {
                index.remove(StableId::new(id));
                reference.remove(&id);
            } else {
                let handle = entity(id as u32);
                index.insert(StableId::new(id), handle);
                reference.insert(id, handle);
            }
            assert_eq!(index.len(), reference.len());
        }
        for id in 0..300u64 {
            assert_eq!(
                index.get(StableId::new(id)),
                reference.get(&id).copied(),
                "id {id}"
            );
        }
    }
}
