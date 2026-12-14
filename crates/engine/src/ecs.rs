//! Thin deterministic facade over `hecs::World`.
//!
//! The engine ECS is deliberately generic: it only ships primitive,
//! genre-agnostic components ([`Position`], [`Velocity`], [`Health`]). Game
//! specific components live in the game crate.
//!
//! Components are plain, `Copy` data. No component ever stores an `f32` or a
//! wall-clock value. Entity removal is always performed in ascending entity
//! id order so that iteration order never depends on archetype internals, and
//! the inner [`hecs::World`] is private so callers cannot accidentally rely on
//! its storage-order iteration.
//!
//! # Snapshots
//!
//! The engine has no game components, so it cannot implement
//! [`Snapshot`](crate::persistence::Snapshot) for a game world. A game does it
//! on top of the ordered iteration helpers:
//!
//! ```ignore
//! fn snapshot(&self, out: &mut Vec<u8>) {
//!     let ids = self.ecs.entity_ids_ordered();
//!     put_u32(out, ids.len() as u32);
//!     for id in ids {
//!         put_u64(out, id.to_bits().get());
//!         self.ecs.query_one_with::<(&Position, &Health), _>(id, |(p, h)| {
//!             put_i32(out, p.x); put_i32(out, p.y);
//!             put_i32(out, h.current); put_i32(out, h.max);
//!         });
//!     }
//! }
//! ```
//!
//! Restoring mirrors it: read the id, then use [`Ecs::get_mut`] per component.
//! Iterating by ascending entity id is what makes the bytes reproducible.

use std::sync::Mutex;

use hecs::{Bundle, ComponentError, Entity, Query, QueryBorrow, QueryMut, World};

pub use hecs::Entity as EntityHandle;

/// Integer grid position (tile coordinates), never sub-tile floating point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Position {
    pub x: i32,
    pub y: i32,
}

impl Position {
    pub fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    /// Squared euclidean distance to `other` in tile units (no floats).
    pub fn distance_squared(self, other: Self) -> i64 {
        let dx = self.x as i64 - other.x as i64;
        let dy = self.y as i64 - other.y as i64;
        dx * dx + dy * dy
    }
}

/// Movement for one tick, in tiles per tick.
///
/// For units this is the actual integer step taken last tick. Projectiles and
/// other fixed-point movers may interpret it as 1/16 tile units per tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Velocity {
    pub dx: i32,
    pub dy: i32,
}

/// Hit points. An entity with `current <= 0` is removed by
/// [`Ecs::remove_dead`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Health {
    pub current: i32,
    pub max: i32,
}

impl Health {
    pub fn new(max: i32) -> Self {
        Self { current: max, max }
    }

    pub fn is_dead(self) -> bool {
        self.current <= 0
    }
}

/// A deterministic wrapper around `hecs::World`.
///
/// The inner world is private: all access goes through this facade, which
/// guarantees stable, entity-id-ordered iteration where order matters.
pub struct Ecs {
    world: World,
    /// Reusable id buffer for ordered iteration.
    ///
    /// The buffer is *taken out* of the mutex while it is in use and returned
    /// afterwards, so a callback that re-enters the ECS never deadlocks: the
    /// nested call simply finds an empty buffer and allocates its own once.
    /// `Mutex` (rather than `RefCell`) keeps `Ecs: Send + Sync`.
    ordered_scratch: Mutex<Vec<Entity>>,
}

impl Default for Ecs {
    fn default() -> Self {
        Self::new()
    }
}

impl Ecs {
    /// Creates an empty ECS world.
    pub fn new() -> Self {
        Self {
            world: World::new(),
            ordered_scratch: Mutex::new(Vec::new()),
        }
    }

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

    /// Spawns a bundle and returns its entity handle.
    ///
    /// This is the generic spawn entry point; game code builds its own
    /// component tuples and keeps genre-specific helpers in its own crate.
    pub fn spawn<B: Bundle>(&mut self, bundle: B) -> Entity {
        self.world.spawn(bundle)
    }

    /// Despawns `entity`. Returns `false` if it did not exist.
    pub fn despawn(&mut self, entity: Entity) -> bool {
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
        self.world.len() == 0
    }

    /// Read-only query over all entities matching `Q`.
    ///
    /// Iteration order follows hecs archetype storage, so use
    /// [`Ecs::query_ordered`] whenever order can affect the result.
    pub fn query<Q: Query>(&self) -> QueryBorrow<'_, Q> {
        self.world.query::<Q>()
    }

    /// Mutable query over all entities matching `Q`.
    pub fn query_mut<Q: Query>(&mut self) -> QueryMut<'_, Q> {
        self.world.query_mut::<Q>()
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

    /// Despawns the given entities in ascending id order.
    ///
    /// Sorting makes removal stable regardless of archetype layout or of the
    /// order in which callers discovered the entities. Duplicates are ignored.
    /// Returns the number actually despawned.
    pub fn despawn_sorted(&mut self, mut entities: Vec<Entity>) -> usize {
        entities.sort_by_key(|e| e.to_bits().get());
        entities.dedup();
        let mut removed = 0;
        for entity in entities {
            if self.world.despawn(entity).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    /// Despawns every entity whose `Health::current <= 0`, in id order.
    ///
    /// Returns the despawned handles, also sorted by id.
    pub fn remove_dead(&mut self) -> Vec<Entity> {
        let mut dead: Vec<Entity> = self
            .world
            .query::<(Entity, &Health)>()
            .iter()
            .filter(|(_, health)| health.is_dead())
            .map(|(entity, _)| entity)
            .collect();
        dead.sort_by_key(|e| e.to_bits().get());
        dead.dedup();
        for entity in dead.iter().copied() {
            let _ = self.world.despawn(entity);
        }
        dead
    }

    /// Removes everything. Used by tests and by full restarts.
    pub fn clear(&mut self) {
        self.world.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_query_and_remove_dead_are_stable() {
        let mut ecs = Ecs::new();
        let a = ecs.spawn((Position::new(1, 2), Velocity::default(), Health::new(10)));
        let b = ecs.spawn((Position::new(3, 4), Velocity::default(), Health::new(10)));
        assert_eq!(ecs.len(), 2);
        *ecs.get_mut::<Health>(a).unwrap() = Health {
            current: 0,
            max: 10,
        };
        let dead = ecs.remove_dead();
        assert_eq!(dead, vec![a]);
        assert!(ecs.contains(b));
        assert!(!ecs.contains(a));
    }

    #[test]
    fn despawn_sorted_accepts_unsorted_input() {
        let mut ecs = Ecs::new();
        let ids: Vec<Entity> = (0..8)
            .map(|i| ecs.spawn((Position::new(i, 0), Health::new(1))))
            .collect();
        let mut input = ids.clone();
        input.reverse();
        assert_eq!(ecs.despawn_sorted(input), 8);
        assert!(ecs.is_empty());
    }

    #[test]
    fn entity_ids_ordered_is_sorted_and_complete() {
        let mut ecs = Ecs::new();
        let ids: Vec<Entity> = (0..12)
            .map(|i| ecs.spawn((Position::new(i, 0), Health::new(1))))
            .collect();
        let removed = ids[3];
        assert!(ecs.despawn(removed));

        let ordered = ecs.entity_ids_ordered();
        let mut sorted = ordered.clone();
        sorted.sort_by_key(|entity| entity.to_bits().get());
        assert_eq!(ordered, sorted);
        assert_eq!(ordered.len(), 11);
        assert!(!ordered.contains(&removed));
        for id in ids.iter().filter(|id| **id != removed) {
            assert!(ordered.contains(id));
        }
    }

    #[test]
    fn query_one_with_reports_match() {
        let mut ecs = Ecs::new();
        let entity = ecs.spawn((Position::new(4, 5), Health::new(7)));
        let bare = ecs.spawn((Position::new(0, 0),));

        let mut seen = None;
        assert!(
            ecs.query_one_with::<(&Position, &Health), _>(entity, |(position, health)| {
                seen = Some((position.x, position.y, health.current));
            })
        );
        assert_eq!(seen, Some((4, 5, 7)));

        let mut called = false;
        assert!(!ecs.query_one_with::<(&Position, &Health), _>(bare, |_| called = true));
        assert!(!called, "callback must not run for a non-matching entity");
        assert!(!ecs.query_one_with::<(&Position,), _>(Entity::DANGLING, |_| {}));
    }

    #[test]
    fn for_each_ordered_visits_entities_by_id() {
        let mut ecs = Ecs::new();
        for i in 0..16 {
            ecs.spawn((Position::new(i, 0), Health::new(1)));
        }
        let mut ordered: Vec<u64> = Vec::new();
        ecs.for_each_ordered::<&Position, _>(|entity, _| ordered.push(entity.to_bits().get()));
        let mut sorted = ordered.clone();
        sorted.sort_unstable();
        assert_eq!(ordered, sorted);
        assert_eq!(ordered.len(), 16);
    }

    #[test]
    fn for_each_ordered_filters_and_orders_across_archetypes() {
        let mut ecs = Ecs::new();
        let mut expected = Vec::new();
        for i in 0..24 {
            let entity = match i % 3 {
                0 => ecs.spawn((Position::new(i, -i),)),
                1 => ecs.spawn((Position::new(i, -i), Health::new(i))),
                _ => ecs.spawn((Velocity::default(),)),
            };
            if i % 3 != 2 {
                expected.push((entity, i));
            }
        }
        // Remove one matching entity in the middle so the result must reflect
        // the current world, not a stale cache.
        let removed = expected.remove(4).0;
        assert!(ecs.despawn(removed));

        for _ in 0..3 {
            let mut seen = Vec::new();
            ecs.for_each_ordered::<&Position, _>(|entity, position| {
                seen.push((entity, position.x));
            });
            assert_eq!(seen, expected);
            let ids: Vec<u64> = seen.iter().map(|(e, _)| e.to_bits().get()).collect();
            let mut sorted = ids.clone();
            sorted.sort_unstable();
            assert_eq!(ids, sorted, "visitation must be ascending by entity id");
        }
    }

    #[test]
    fn for_each_ordered_supports_exclusive_items() {
        // `&mut T` is a valid query even through `&self`: hecs enforces the
        // borrow at runtime, and the ordered helper hands out one item at a time.
        let mut ecs = Ecs::new();
        for i in 0..8 {
            ecs.spawn((Position::new(i, 0),));
        }
        ecs.for_each_ordered::<&mut Position, _>(|_, position| {
            position.y = position.x * 2;
        });
        let mut pairs = Vec::new();
        ecs.for_each_ordered::<&Position, _>(|_, position| pairs.push((position.x, position.y)));
        assert_eq!(pairs, (0..8).map(|i| (i, i * 2)).collect::<Vec<_>>());
    }
}
