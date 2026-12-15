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

/// Dense id slots reserved for a whole match.
///
/// Ids are monotonic and never reused, so the slot vector only ever grows.
/// Reserving for a match up front keeps reallocation (and the copy of the live
/// table) out of combat; growing past it is still correct, just slower.
pub(super) const ID_SLOT_RESERVE: usize = 65_536;

/// Dense resolution index from persistent identity to runtime handle.
///
/// Ids are handed out monotonically, so a `Vec` slot per id is both compact and
/// O(1) to read, write and clear. Unlike the `BTreeMap` this replaces, insert
/// and remove never allocate or free a node in steady state: the backing `Vec`
/// only grows when a new maximum id appears.
#[derive(Debug, Default)]
pub(super) struct StableIndex {
    slots: Vec<Option<Entity>>,
    live: usize,
}

impl StableIndex {
    /// An empty index with room for `capacity` ids before it reallocates.
    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self {
            slots: Vec::with_capacity(capacity),
            live: 0,
        }
    }

    /// Records `entity` under `id`.
    pub(super) fn insert(&mut self, id: StableId, entity: Entity) {
        let index = id.get() as usize;
        if index >= self.slots.len() {
            self.slots.resize(index + 1, None);
        }
        if self.slots[index].is_none() {
            self.live += 1;
        }
        self.slots[index] = Some(entity);
    }

    /// Drops the mapping for `id`, if any.
    pub(super) fn remove(&mut self, id: StableId) {
        if let Some(slot) = self.slots.get_mut(id.get() as usize) {
            if slot.is_some() {
                *slot = None;
                self.live -= 1;
            }
        }
    }

    /// The runtime handle currently mapped to `id` (used by persistence tests).
    #[cfg(test)]
    pub(super) fn get(&self, id: StableId) -> Option<Entity> {
        self.slots.get(id.get() as usize).copied().flatten()
    }

    /// Number of live mappings (used by persistence tests).
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.live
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
