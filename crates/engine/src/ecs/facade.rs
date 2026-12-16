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
        // Static type info is allocation-free (unlike `bundle.type_info()`),
        // which matters in the steady-state no-allocation path.
        B::with_static_type_info(|infos| {
            for info in infos {
                self.note_added_type(info.id(), entity);
            }
        });
        entity
    }

    /// Despawns `entity`. Returns `false` if it did not exist.
    pub fn despawn(&mut self, entity: Entity) -> bool {
        self.note_despawned(entity);
        // `hecs::World::despawn` flushes reserved entities *before* it checks
        // the handle, so even a failed attempt can change the living set.
        self.bump_structural();
        self.world.despawn(entity).is_ok()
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
    ///
    /// Despite taking `&self`, `Q` may yield `&mut T` items, and this path does
    /// **not** feed change detection: a type-erased `hecs::Query` does not
    /// reveal which component types it writes. Use [`Ecs::for_each_mut`] when
    /// the mutations must be observed by [`Ecs::changes`].
    pub fn query<Q: Query>(&self) -> QueryBorrow<'_, Q> {
        self.world.query::<Q>()
    }

    /// Mutable query over all entities matching `Q`.
    ///
    /// This path does **not** feed change detection: a type-erased
    /// `hecs::Query` does not reveal which component types it writes. Use
    /// [`Ecs::for_each_mut`] when the mutations must be observed by
    /// [`Ecs::changes`].
    pub fn query_mut<Q: Query>(&mut self) -> QueryMut<'_, Q> {
        self.world.query_mut::<Q>()
    }

    /// Runs `f` on one entity's components if it matches `Q`.
    ///
    /// Returns `true` when the entity is alive and matches (so `f` ran), and
    /// `false` otherwise. A handle reserved by a queued spawn is
    /// `contains`-true but not alive until the queue is flushed; it is
    /// rejected here because `hecs::World::query_one` can index past the
    /// entity metadata for such a handle when `Q` contains `Entity`.
    ///
    /// Combined with [`Ecs::entity_ids_ordered`] this lets a game serialise
    /// one entity at a time without collecting borrowed query items into a
    /// vector:
    ///
    /// ```
    /// # use notmacro_engine::ecs::{Ecs, Health, Position};
    /// # let mut ecs = Ecs::new();
    /// # let _ = ecs.spawn((Position::new(4, 5), Health::new(7)));
    /// for id in ecs.entity_ids_ordered() {
    ///     ecs.query_one_with::<(&Position, &Health), _>(id, |(p, h)| {
    ///         // append entity id, p and h to the snapshot
    ///         let _ = (p.x, p.y, h.current, h.max);
    ///     });
    /// }
    /// ```
    pub fn query_one_with<Q, F>(&self, entity: Entity, f: F) -> bool
    where
        Q: Query,
        F: for<'b> FnOnce(Q::Item<'b>),
    {
        if !self.is_living(entity) {
            return false;
        }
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

    /// Sorts, deduplicates and despawns `entities`.
    ///
    /// Sorting makes removal stable regardless of archetype layout or of the
    /// order in which callers discovered the entities. Returns the handles that
    /// were actually despawned, in ascending id order.
    fn despawn_in_order(&mut self, mut entities: Vec<Entity>) -> Vec<Entity> {
        // `to_bits` alone is generation-major (hecs packs the generation in the
        // high 32 bits); key on the id first so this is really ascending id.
        entities.sort_by_key(|e| (e.id(), e.to_bits().get()));
        entities.dedup();
        if !entities.is_empty() {
            // See `despawn`: every attempt flushes reserved entities, even
            // when the handle turns out to be dangling.
            self.bump_structural();
        }
        let mut removed = Vec::with_capacity(entities.len());
        for entity in entities {
            self.note_despawned(entity);
            if self.world.despawn(entity).is_ok() {
                removed.push(entity);
            }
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
