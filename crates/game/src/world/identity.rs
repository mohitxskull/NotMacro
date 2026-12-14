//! Game-owned stable entity identity.
//!
//! `StableId` is the identity that survives save/restore. `hecs::Entity`
//! handles are only runtime locators: they are reused and their generations
//! change, while a `StableId` is assigned once at spawn and never changes.
//!
//! Every entity carries a [`StableId`] component. Cross-entity references that
//! are part of the persistent state (`Order::Attack`, `Projectile::target`)
//! store a `StableId`, and the game's identity index resolves it to the current
//! `hecs` handle in O(log n).

use std::collections::BTreeMap;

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
pub(super) fn track_entity(index: &mut BTreeMap<StableId, Entity>, id: StableId, entity: Entity) {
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
            self.identity.index.remove(&id);
        }
        self.ecs.despawn(entity)
    }
}
