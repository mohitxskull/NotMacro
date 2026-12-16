//! Deterministic, entity-id-ordered iteration over the world.

use std::sync::MutexGuard;

use hecs::{Entity, Query, World};

use super::Ecs;

/// Reusable scratch owned by [`Ecs`] for ordered iteration.
///
/// It holds two buffers:
///
/// - `matching`: ids matching the current query, rebuilt on every
///   [`Ecs::for_each_ordered`] call (capacity is reused).
/// - `all`: every living entity id, sorted ascending, cached until the ECS
///   structural version changes. This backs [`Ecs::entity_ids_ordered`], the
///   spine of deterministic snapshots.
#[derive(Default)]
pub struct OrderedQuery {
    matching: Vec<Entity>,
    all: Vec<Entity>,
    all_version: Option<u64>,
}

impl OrderedQuery {
    /// Creates empty scratch buffers.
    pub fn new() -> Self {
        Self::default()
    }

    /// Capacity of the reusable matching-id buffer.
    pub fn capacity(&self) -> usize {
        self.matching.capacity()
    }

    /// Capacity of the cached all-entity-id buffer.
    pub fn all_capacity(&self) -> usize {
        self.all.capacity()
    }

    /// Number of ids currently in the matching buffer.
    pub fn len(&self) -> usize {
        self.matching.len()
    }

    /// Whether the matching buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.matching.is_empty()
    }

    /// Ids left in the matching buffer by the last ordered query.
    pub fn ids(&self) -> &[Entity] {
        &self.matching
    }

    /// Sort key that makes iteration ascending by entity **id** first.
    ///
    /// `Entity::to_bits` alone is wrong for this: hecs packs the generation in
    /// the high 32 bits, so sorting by bits orders by generation first and a
    /// recycled id would jump to the end. `(id, bits)` keeps id primary and
    /// generation (part of `bits`) as the tie-breaker.
    fn order_key(entity: Entity) -> (u32, u64) {
        (entity.id(), entity.to_bits().get())
    }

    /// Sorted, cached list of every living entity id.
    fn all_ids(&mut self, world: &World, version: u64) -> &[Entity] {
        if self.all_version != Some(version) {
            self.all.clear();
            self.all
                .extend(world.iter().map(|entity_ref| entity_ref.entity()));
            self.all.sort_by_key(|entity| Self::order_key(*entity));
            self.all_version = Some(version);
        }
        &self.all
    }

    /// Collects and sorts the ids matching `query` into `matching`.
    fn collect_matching<Q: Query>(
        matching: &mut Vec<Entity>,
        query: &mut hecs::QueryBorrow<'_, (Entity, Q)>,
    ) {
        matching.clear();
        matching.extend(query.iter().map(|(entity, _)| entity));
        matching.sort_by_key(|entity| Self::order_key(*entity));
    }
}

impl Ecs {
    fn lock_ordered(&self) -> MutexGuard<'_, OrderedQuery> {
        self.ordered
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Takes only the matching buffer out, leaving the all-id cache intact.
    ///
    /// Callbacks run while the buffer is out, so they can re-enter the ECS
    /// (and even use `entity_ids_ordered` without discarding its cache).
    fn take_matching(&self) -> Vec<Entity> {
        let mut slot = self.lock_ordered();
        std::mem::take(&mut slot.matching)
    }

    /// Returns the matching buffer, keeping the larger capacity.
    fn return_matching(&self, matching: Vec<Entity>) {
        let mut slot = self.lock_ordered();
        if matching.capacity() >= slot.matching.capacity() {
            slot.matching = matching;
        }
    }

    /// Mutable access to the ordered-query scratch (mainly for inspection).
    pub fn ordered_query(&mut self) -> &mut OrderedQuery {
        self.ordered
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Calls `f` once per entity matching `Q`, in ascending entity id order.
    ///
    /// This is the deterministic iteration helper: two runs of the same
    /// simulation visit entities in the same order regardless of archetype
    /// layout, spawn history or allocator behaviour. Items are borrowed from
    /// the world, so they are handed to the callback instead of collected into
    /// a vector.
    ///
    /// The scratch is not locked while `f` runs, so `f` may call back into the
    /// ECS.
    pub fn for_each_ordered<Q, F>(&self, mut f: F)
    where
        Q: Query,
        F: FnMut(Entity, Q::Item<'_>),
    {
        let mut matching = self.take_matching();
        {
            let mut query = self.world.query::<(Entity, Q)>();
            OrderedQuery::collect_matching(&mut matching, &mut query);
            // A `View` caches the matching fetch per archetype, so random
            // access by entity is O(1): one dense index lookup instead of the
            // archetype search `query_one` repeats for every entity.
            let mut view = query.view();
            for &entity in matching.iter() {
                if let Some((_, item)) = view.get_mut(entity) {
                    f(entity, item);
                }
            }
        }
        self.return_matching(matching);
    }

    /// [`Ecs::for_each_ordered`] for callers that already hold `&mut self`.
    ///
    /// Bypasses the scratch mutex entirely. Re-entrancy is impossible while
    /// the exclusive borrow is held, so the lock is not needed.
    pub fn for_each_ordered_mut<Q, F>(&mut self, mut f: F)
    where
        Q: Query,
        F: FnMut(Entity, Q::Item<'_>),
    {
        let Ecs { world, ordered, .. } = self;
        let ordered = ordered
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut query = world.query::<(Entity, Q)>();
        OrderedQuery::collect_matching(&mut ordered.matching, &mut query);
        let mut view = query.view();
        for &entity in ordered.matching.iter() {
            if let Some((_, item)) = view.get_mut(entity) {
                f(entity, item);
            }
        }
    }

    /// Whether `entity` is a fully allocated (flushed) living entity.
    ///
    /// [`hecs::World::contains`] is also true for handles reserved by a queued
    /// spawn that has not been flushed; those have no metadata yet, so a
    /// single-entity query on them can index out of bounds. The sorted all-id
    /// cache is built from `World::iter`, which only yields flushed entities.
    pub(crate) fn is_living(&self, entity: Entity) -> bool {
        let mut ordered = self.lock_ordered();
        ordered
            .all_ids(&self.world, self.structural_version)
            .binary_search_by_key(&OrderedQuery::order_key(entity), |id| {
                OrderedQuery::order_key(*id)
            })
            .is_ok()
    }

    /// Returns every living entity id in ascending order.
    ///
    /// This is the stable spine of a world snapshot: serialise entities in
    /// this order and the resulting bytes depend only on world state, not on
    /// archetype layout, spawn history or allocator behaviour. The sorted list
    /// is cached until the next structural change.
    pub fn entity_ids_ordered(&self) -> Vec<Entity> {
        let mut ordered = self.lock_ordered();
        ordered
            .all_ids(&self.world, self.structural_version)
            .to_vec()
    }

    /// [`Ecs::entity_ids_ordered`] without taking the scratch lock.
    pub fn entity_ids_ordered_mut(&mut self) -> Vec<Entity> {
        let Ecs {
            world,
            ordered,
            structural_version,
            ..
        } = self;
        let version = *structural_version;
        let ordered = ordered
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ordered.all_ids(world, version).to_vec()
    }
}
