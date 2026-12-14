//! Deterministic, entity-id-ordered iteration over the world.

use hecs::{Entity, Query};

use super::Ecs;

impl Ecs {
    /// Takes the reusable id buffer out of its slot.
    fn take_scratch(&self) -> Vec<Entity> {
        let mut slot = self
            .ordered_scratch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *slot)
    }

    /// Returns an id buffer to the slot, keeping the larger allocation.
    fn return_scratch(&self, buffer: Vec<Entity>) {
        let mut slot = self
            .ordered_scratch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if slot.capacity() < buffer.capacity() {
            *slot = buffer;
        }
    }

    /// Calls `f` once per entity matching `Q`, in ascending entity id order.
    ///
    /// This is the deterministic iteration helper: two runs of the same
    /// simulation visit entities in the same order regardless of archetype
    /// layout, spawn history or allocator behaviour. Items are borrowed from
    /// the world, so they are handed to the callback instead of collected into
    /// a vector.
    pub fn for_each_ordered<Q, F>(&self, mut f: F)
    where
        Q: Query,
        F: FnMut(Entity, Q::Item<'_>),
    {
        let mut entities = self.take_scratch();
        entities.clear();

        {
            let mut query = self.world.query::<(Entity, Q)>();
            entities.extend(query.iter().map(|(entity, _)| entity));
            entities.sort_by_key(|entity| entity.to_bits().get());

            // A `View` caches the matching fetch per archetype, so random
            // access by entity is O(1): one dense index lookup instead of the
            // archetype search `query_one` repeats for every entity.
            let mut view = query.view();
            for entity in entities.drain(..) {
                if let Some((_, item)) = view.get_mut(entity) {
                    f(entity, item);
                }
            }
        }

        self.return_scratch(entities);
    }

    /// Returns every living entity id in ascending order.
    ///
    /// This is the stable spine of a world snapshot: serialise entities in
    /// this order and the resulting bytes depend only on world state, not on
    /// archetype layout, spawn history or allocator behaviour.
    pub fn entity_ids_ordered(&self) -> Vec<Entity> {
        let mut entities: Vec<Entity> = self
            .world
            .iter()
            .map(|entity_ref| entity_ref.entity())
            .collect();
        entities.sort_by_key(|entity| entity.to_bits().get());
        entities
    }
}
