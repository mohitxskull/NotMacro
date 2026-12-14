//! The [`Ecs`] world facade and single-entity access.

use std::collections::HashMap;
use std::sync::Mutex;

use hecs::{Bundle, ComponentError, Entity, Query, QueryBorrow, QueryMut, World};

use super::components::Health;
use super::ordered::OrderedQuery;
use super::Ecs;

impl Ecs {
    /// Creates an empty ECS world.
    pub fn new() -> Self {
        Self {
            world: World::new(),
            ordered: Mutex::new(OrderedQuery::new()),
            structural_version: 0,
            changes: HashMap::new(),
        }
    }

    /// Marks the ordered id cache stale after a structural change.
    pub(crate) fn bump_structural(&mut self) {
        self.structural_version = self.structural_version.wrapping_add(1);
    }

    /// Spawns a bundle and returns its entity handle.
    ///
    /// This is the generic spawn entry point; game code builds its own
    /// component tuples and keeps genre-specific helpers in its own crate.
    pub fn spawn<B: Bundle>(&mut self, bundle: B) -> Entity {
        let entity = self.world.spawn(bundle);
        self.bump_structural();
        entity
    }

    /// Despawns `entity`. Returns `false` if it did not exist.
    pub fn despawn(&mut self, entity: Entity) -> bool {
        let removed = self.world.despawn(entity).is_ok();
        if removed {
            self.bump_structural();
        }
        removed
    }

    /// Whether `entity` is still alive in this world.
    pub fn contains(&self, entity: Entity) -> bool {
        self.world.contains(entity)
    }

    /// Number of living entities.
    pub fn len(&self) -> usize {
        self.world.len() as usize
    }

    /// Whether the world has no entities.
    pub fn is_empty(&self) -> bool {
        self.world.is_empty()
    }

    /// Read-only query over all entities matching `Q`.
    ///
    /// Iteration order follows hecs archetype storage, so use
    /// [`Ecs::for_each_ordered`] whenever order can affect the result.
    pub fn query<Q: Query>(&self) -> QueryBorrow<'_, Q> {
        self.world.query::<Q>()
    }

    /// Mutable query over all entities matching `Q`.
    pub fn query_mut<Q: Query>(&mut self) -> QueryMut<'_, Q> {
        self.world.query_mut::<Q>()
    }

    /// Runs `f` on one entity's components if it matches `Q`.
    ///
    /// Returns `true` when the entity exists and matches (so `f` ran), and
    /// `false` otherwise. Combined with [`Ecs::entity_ids_ordered`] this lets a
    /// game serialise one entity at a time without collecting borrowed query
    /// items into a vector:
    ///
    /// ```ignore
    /// for id in ecs.entity_ids_ordered() {
    ///     ecs.query_one_with::<(&Position, &Health), _>(id, |(p, h)| {
    ///         // append entity id, p and h to the snapshot
    ///     });
    /// }
    /// ```
    pub fn query_one_with<Q, F>(&self, entity: Entity, f: F) -> bool
    where
        Q: Query,
        F: for<'b> FnOnce(Q::Item<'b>),
    {
        let mut one = self.world.query_one::<Q>(entity);
        let matched = match one.get() {
            Ok(item) => {
                f(item);
                true
            }
            Err(_) => false,
        };
        matched
    }

    /// Reads one component from one entity.
    ///
    /// Returns a hecs `Ref<T>` guard; dereference it to read the value.
    pub fn get<'a, T: hecs::Component>(
        &'a self,
        entity: Entity,
    ) -> Result<hecs::Ref<'a, T>, ComponentError> {
        self.world.get::<&'a T>(entity)
    }

    /// Mutably accesses one component from one entity.
    ///
    /// Returns a hecs `RefMut<T>` guard; dereference it to mutate the value.
    /// The `&mut self` receiver guarantees exclusive access to the world.
    pub fn get_mut<'a, T: hecs::Component>(
        &'a mut self,
        entity: Entity,
    ) -> Result<hecs::RefMut<'a, T>, ComponentError> {
        self.world.get::<&'a mut T>(entity)
    }

    /// Sorts, deduplicates and despawns `entities`.
    ///
    /// Sorting makes removal stable regardless of archetype layout or of the
    /// order in which callers discovered the entities. Returns the handles that
    /// were actually despawned, in ascending id order.
    fn despawn_in_order(&mut self, mut entities: Vec<Entity>) -> Vec<Entity> {
        entities.sort_by_key(|e| e.to_bits().get());
        entities.dedup();
        let mut removed = Vec::with_capacity(entities.len());
        for entity in entities {
            if self.world.despawn(entity).is_ok() {
                removed.push(entity);
            }
        }
        if !removed.is_empty() {
            self.bump_structural();
        }
        removed
    }

    /// Despawns the given entities in ascending id order.
    ///
    /// Duplicates are ignored. Returns the number actually despawned.
    pub fn despawn_sorted(&mut self, entities: Vec<Entity>) -> usize {
        self.despawn_in_order(entities).len()
    }

    /// Despawns every entity whose `Health::current <= 0`, in id order.
    ///
    /// Returns the despawned handles, also sorted by id.
    pub fn remove_dead(&mut self) -> Vec<Entity> {
        let dead: Vec<Entity> = self
            .world
            .query::<(Entity, &Health)>()
            .iter()
            .filter(|(_, health)| health.is_dead())
            .map(|(entity, _)| entity)
            .collect();
        self.despawn_in_order(dead)
    }

    /// Removes everything. Used by tests and by full restarts.
    ///
    /// Change-detection snapshots are dropped too: the next
    /// [`Ecs::changes`] call reports the new world from a clean baseline
    /// instead of flooding the caller with removals for the old one.
    pub fn clear(&mut self) {
        self.world.clear();
        self.changes.clear();
        self.bump_structural();
    }
}
