//! Per-component-type change detection with dirty tracking.
//!
//! hecs 0.11 has no `Added<T>`/`Changed<T>` query filters (its `ChangeTracker`
//! stores a `Previous<T>` component in the world), so the engine keeps its own
//! bookkeeping beside the world. Instead of cloning and diffing every component
//! on demand (O(n) per call), mutation sites mark only the entities they touch:
//!
//! - [`Ecs::spawn`](super::Ecs::spawn) and a queued insert of a *new* component
//!   mark the entity **added**.
//! - [`Ecs::get_mut`](super::Ecs::get_mut) marks **changed** the first time the
//!   returned guard is dereferenced mutably, and
//!   [`Ecs::for_each_mut`](super::Ecs::for_each_mut) marks every entity it
//!   yields.
//! - [`Ecs::despawn`](super::Ecs::despawn), `despawn_sorted`, `remove_dead` and
//!   a queued remove mark **removed**, capturing the value at removal.
//!
//! A report therefore costs O(changed), not O(n); the only O(n) step is the
//! one-time baseline the first time a component type is observed.
//!
//! # Exact semantics
//!
//! - One track per type, one implicit reader: a read (`changes`, `added`,
//!   `changed`, `removed`, `for_each_*`) **drains** what it reports, so a
//!   change is visible for exactly one read, never once per system.
//! - A change that is not read for many ticks stays pending; it is not lost
//!   and is reported whenever the next read happens.
//! - Multiple mutations of one entity between reads coalesce: *added* wins
//!   over *changed*, and an entity that was added and then despawned reports
//!   nothing (the reader never saw it).
//! - A value changed and changed back (`A -> B -> A`) is still reported as
//!   *changed*: the track records a touch, not a value difference.
//!   Removed-then-re-added entities are reported as both *removed* (old value)
//!   and *added* (current value).
//! - The first observation of a type reports every current entity as *added*
//!   (there is no earlier baseline): that is the one O(n) pass.
//! - [`Ecs::clear`](super::Ecs::clear) and
//!   [`Ecs::clear_changes`](super::Ecs::clear_changes) drop the tracks, so the
//!   next read starts a fresh baseline.
//! - Mutations made through [`Ecs::query_mut`](super::Ecs::query_mut) are
//!   **not** tracked: a type-erased `hecs::Query` does not reveal which
//!   component types it writes. Use [`Ecs::for_each_mut`](super::Ecs::for_each_mut)
//!   for iteration that is tracked.
//!
//! Reported lists ascend by entity id, so output is hash-order independent.

use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};

use hecs::{Component, ComponentError, Entity, World};

use super::Ecs;

/// The per-type track map stored on [`Ecs`].
pub(crate) type ChangeMap = HashMap<TypeId, Box<dyn TrackOps>>;

/// The changes drained in one report. All lists ascend by entity id.
///
/// `changed` holds entities whose component was mutated (their current value);
/// `removed` holds the value each entity had when it lost the component.
pub struct Changes<T> {
    added: Vec<(Entity, T)>,
    changed: Vec<(Entity, T)>,
    removed: Vec<(Entity, T)>,
}

impl<T> Changes<T> {
    /// Entities that gained the component (including brand-new spawns).
    pub fn added(&self) -> &[(Entity, T)] {
        &self.added
    }

    /// Entities whose component was touched, with the current value.
    pub fn changed(&self) -> &[(Entity, T)] {
        &self.changed
    }

    /// Entities that lost the component (or were despawned), with the last
    /// value.
    pub fn removed(&self) -> &[(Entity, T)] {
        &self.removed
    }

    /// Whether nothing changed.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.changed.is_empty() && self.removed.is_empty()
    }
}

/// Type-erased operations the ECS runs at spawn/despawn time, when all it has
/// is a [`TypeId`] from a bundle or an entity's component list.
pub(crate) trait TrackOps: Any + Send + Sync {
    /// Downcast hook for the typed paths (`changes::<T>`, `get_mut::<T>`).
    fn as_any_mut(&mut self) -> &mut dyn Any;
    /// The entity gained this component.
    fn on_added(&mut self, world: &World, entity: Entity);
    /// The entity is about to lose this component (the value is captured now).
    fn on_removed(&mut self, world: &World, entity: Entity);
    /// The entity's component existed and was mutated.
    fn on_changed(&mut self, entity: Entity);
}

/// Dirty sets for one component type.
pub(crate) struct ChangeTrack<T> {
    initialized: bool,
    added: HashSet<Entity>,
    changed: HashSet<Entity>,
    removed: HashMap<Entity, T>,
}

impl<T> Default for ChangeTrack<T> {
    fn default() -> Self {
        Self {
            initialized: false,
            added: HashSet::new(),
            changed: HashSet::new(),
            removed: HashMap::new(),
        }
    }
}

impl<T: Component + Clone> TrackOps for ChangeTrack<T> {
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn on_added(&mut self, world: &World, entity: Entity) {
        // An insert over an existing component was recorded as *changed*
        // before the insert; keep that classification instead of promoting it.
        if self.changed.contains(&entity) {
            return;
        }
        if world.get::<&T>(entity).is_ok() {
            self.added.insert(entity);
        }
    }

    fn on_removed(&mut self, world: &World, entity: Entity) {
        let Ok(value) = world.get::<&T>(entity) else {
            return;
        };
        let value = (*value).clone();
        self.changed.remove(&entity);
        if self.added.remove(&entity) {
            // Spawned and despawned between reports: the reader never saw it,
            // so this is a net no-op rather than a phantom removal.
        } else {
            self.removed.insert(entity, value);
        }
    }

    fn on_changed(&mut self, entity: Entity) {
        self.removed.remove(&entity);
        if !self.added.contains(&entity) {
            self.changed.insert(entity);
        }
    }
}

fn order_key(entity: Entity) -> (u32, u64) {
    (entity.id(), entity.to_bits().get())
}

impl<T: Component + Clone> ChangeTrack<T> {
    fn take_added(&mut self, world: &World) -> Vec<(Entity, T)> {
        let mut out: Vec<(Entity, T)> = self
            .added
            .drain()
            .filter_map(|entity| {
                world
                    .get::<&T>(entity)
                    .ok()
                    .map(|value| (entity, (*value).clone()))
            })
            .collect();
        out.sort_by_key(|(entity, _)| order_key(*entity));
        out
    }

    fn take_changed(&mut self, world: &World) -> Vec<(Entity, T)> {
        let mut out: Vec<(Entity, T)> = self
            .changed
            .drain()
            .filter_map(|entity| {
                world
                    .get::<&T>(entity)
                    .ok()
                    .map(|value| (entity, (*value).clone()))
            })
            .collect();
        out.sort_by_key(|(entity, _)| order_key(*entity));
        out
    }

    fn take_removed(&mut self) -> Vec<(Entity, T)> {
        let mut out: Vec<(Entity, T)> = self.removed.drain().collect();
        out.sort_by_key(|(entity, _)| order_key(*entity));
        out
    }
}

/// A mutable component guard that records the access for change detection.
///
/// The entity is marked *changed* the first time the guard is dereferenced
/// mutably (plain reads through [`Deref`] do not mark it), matching the
/// `Mut`-on-`DerefMut` convention used by hecs/bevy.
pub struct Mut<'a, T> {
    inner: hecs::RefMut<'a, T>,
    entity: Entity,
    track: Option<&'a mut ChangeTrack<T>>,
    marked: bool,
}

impl<T> Deref for Mut<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.inner
    }
}

impl<T> DerefMut for Mut<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        if !self.marked {
            self.marked = true;
            if let Some(track) = self.track.as_deref_mut() {
                track.changed.insert(self.entity);
            }
        }
        &mut self.inner
    }
}

impl Ecs {
    /// Looks up (creating if needed) the track for `T` and seeds its baseline.
    ///
    /// `world` is only read for the one-time baseline, so the returned track
    /// borrows `changes` alone and the caller can keep querying the world.
    fn track_in<'a, T: Component + Clone>(
        changes: &'a mut ChangeMap,
        world: &World,
    ) -> &'a mut ChangeTrack<T> {
        let boxed = changes
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::new(ChangeTrack::<T>::default()));
        let track = boxed
            .as_any_mut()
            .downcast_mut::<ChangeTrack<T>>()
            .expect("one change track per component type");
        if !track.initialized {
            track.initialized = true;
            for (entity, _) in world.query::<(Entity, &T)>().iter() {
                track.added.insert(entity);
            }
        }
        track
    }

    /// Mutably accesses one component, recording the access as a change.
    ///
    /// The access is recorded only when the returned [`Mut`] guard is
    /// dereferenced mutably, so a read through `get_mut` does not create a
    /// false positive.
    pub fn get_mut<'a, T: Component>(
        &'a mut self,
        entity: Entity,
    ) -> Result<Mut<'a, T>, ComponentError> {
        let Ecs { world, changes, .. } = self;
        let inner = world.get::<&'a mut T>(entity)?;
        let track = changes
            .get_mut(&TypeId::of::<T>())
            .and_then(|boxed| boxed.as_any_mut().downcast_mut::<ChangeTrack<T>>());
        Ok(Mut {
            inner,
            entity,
            track,
            marked: false,
        })
    }

    /// Calls `f` for every entity with `T`, marking each visit as a change.
    ///
    /// This is the tracked alternative to [`Ecs::query_mut`], which cannot be
    /// instrumented for arbitrary type-erased queries.
    pub fn for_each_mut<T: Component, F: FnMut(Entity, &mut T)>(&mut self, mut f: F) {
        let Ecs { world, changes, .. } = self;
        let mut track = changes
            .get_mut(&TypeId::of::<T>())
            .and_then(|boxed| boxed.as_any_mut().downcast_mut::<ChangeTrack<T>>());
        for (entity, value) in world.query::<(Entity, &mut T)>().iter() {
            if let Some(track) = track.as_deref_mut() {
                track.changed.insert(entity);
            }
            f(entity, value);
        }
    }

    /// Reports and drains every pending change of `T`.
    ///
    /// Requires `T: Clone` because added/changed values are read from the world
    /// and removed values were captured earlier. This is O(changed) after the
    /// one-time baseline; see the module docs for the exact semantics.
    pub fn changes<T: Component + Clone>(&mut self) -> Changes<T> {
        let Ecs { world, changes, .. } = self;
        let track = Self::track_in::<T>(changes, world);
        Changes {
            added: track.take_added(world),
            changed: track.take_changed(world),
            removed: track.take_removed(),
        }
    }

    /// Drains only the entities that gained `T` since the last read.
    pub fn added<T: Component + Clone>(&mut self) -> Vec<(Entity, T)> {
        let Ecs { world, changes, .. } = self;
        let track = Self::track_in::<T>(changes, world);
        track.take_added(world)
    }

    /// Drains only the entities whose `T` was touched since the last read.
    pub fn changed<T: Component + Clone>(&mut self) -> Vec<(Entity, T)> {
        let Ecs { world, changes, .. } = self;
        let track = Self::track_in::<T>(changes, world);
        track.take_changed(world)
    }

    /// Drains only the entities that lost `T` since the last read.
    pub fn removed<T: Component + Clone>(&mut self) -> Vec<(Entity, T)> {
        let Ecs { world, changes, .. } = self;
        let track = Self::track_in::<T>(changes, world);
        track.take_removed()
    }

    /// Calls `f` for each added `T`, in ascending entity id order.
    pub fn for_each_added<T, F>(&mut self, mut f: F)
    where
        T: Component + Clone,
        F: FnMut(Entity, &T),
    {
        for (entity, value) in self.added::<T>() {
            f(entity, &value);
        }
    }

    /// Calls `f` for each changed `T` (current value), in id order.
    pub fn for_each_changed<T, F>(&mut self, mut f: F)
    where
        T: Component + Clone,
        F: FnMut(Entity, &T),
    {
        for (entity, value) in self.changed::<T>() {
            f(entity, &value);
        }
    }

    /// Drops the track for `T`; the next read starts a fresh baseline.
    pub fn clear_changes<T: Component>(&mut self) {
        self.changes.remove(&TypeId::of::<T>());
    }

    /// Marks one component type as added on `entity`.
    pub(crate) fn note_added_type(&mut self, type_id: TypeId, entity: Entity) {
        let Ecs { world, changes, .. } = self;
        if let Some(track) = changes.get_mut(&type_id) {
            track.on_added(world, entity);
        }
    }

    /// Marks one component type as changed on `entity`.
    pub(crate) fn note_changed_type(&mut self, type_id: TypeId, entity: Entity) {
        if let Some(track) = self.changes.get_mut(&type_id) {
            track.on_changed(entity);
        }
    }

    /// Captures one component type of `entity` as removed (call before the
    /// removal actually happens).
    pub(crate) fn note_removed_type(&mut self, type_id: TypeId, entity: Entity) {
        let Ecs { world, changes, .. } = self;
        if let Some(track) = changes.get_mut(&type_id) {
            track.on_removed(world, entity);
        }
    }

    /// Captures every component of `entity` as removed (call before despawn).
    ///
    /// Iterates the entity's component types in place: no temporary vector is
    /// allocated, so despawns stay allocation-free.
    pub(crate) fn note_despawned(&mut self, entity: Entity) {
        let Ecs { world, changes, .. } = self;
        let Ok(entity_ref) = world.entity(entity) else {
            return;
        };
        for type_id in entity_ref.component_types() {
            if let Some(track) = changes.get_mut(&type_id) {
                track.on_removed(world, entity);
            }
        }
    }
}
