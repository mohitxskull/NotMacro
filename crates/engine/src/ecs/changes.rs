//! Per-component-type change detection.
//!
//! hecs 0.11 has no `Added<T>`/`Changed<T>` query filters (its `ChangeTracker`
//! stores a `Previous<T>` component in the world), so the engine keeps its own
//! snapshot instead: for each component type it remembers the value of every
//! entity with that component and diffs it against the world on demand. The
//! snapshot lives beside the world, never inside it, so enabling change
//! detection cannot alter archetypes, iteration or checksums.
//!
//! Values are compared with [`PartialEq`], so a mutation through
//! [`Ecs::get_mut`](super::Ecs::get_mut) or [`Ecs::query_mut`](super::Ecs::query_mut)
//! is detected even though those paths do not notify the ECS. The trade-off is
//! that `T` must be `Clone + PartialEq` and a query visits every entity holding
//! `T`.

use std::any::TypeId;
use std::collections::{HashMap, HashSet};

use hecs::{Component, Entity};

use super::Ecs;

/// The changes in one component type since the previous snapshot.
///
/// All three lists are sorted by ascending entity id (the same bit order used
/// by the ordered iteration helpers). `changed` entries are `(entity, old,
/// new)`.
pub struct Changes<T> {
    added: Vec<(Entity, T)>,
    changed: Vec<(Entity, T, T)>,
    removed: Vec<(Entity, T)>,
}

impl<T> Changes<T> {
    /// Entities that gained the component (including brand-new spawns).
    pub fn added(&self) -> &[(Entity, T)] {
        &self.added
    }

    /// Entities whose component value differs from the snapshot.
    pub fn changed(&self) -> &[(Entity, T, T)] {
        &self.changed
    }

    /// Entities that lost the component or were despawned.
    pub fn removed(&self) -> &[(Entity, T)] {
        &self.removed
    }

    /// Whether nothing changed.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.changed.is_empty() && self.removed.is_empty()
    }
}

/// The remembered value of `T` for every entity that had it last time.
struct ChangeTrack<T> {
    previous: HashMap<Entity, T>,
}

impl<T> Default for ChangeTrack<T> {
    fn default() -> Self {
        Self {
            previous: HashMap::new(),
        }
    }
}

impl<T: Clone + PartialEq> ChangeTrack<T> {
    /// Diffs `current` against the snapshot, then adopts `current`.
    fn diff(&mut self, current: &[(Entity, T)]) -> Changes<T> {
        let mut added = Vec::new();
        let mut changed = Vec::new();
        for (entity, value) in current {
            match self.previous.get(entity) {
                None => added.push((*entity, value.clone())),
                Some(old) if old != value => {
                    changed.push((*entity, old.clone(), value.clone()));
                }
                Some(_) => {}
            }
        }

        let present: HashSet<Entity> = current.iter().map(|(entity, _)| *entity).collect();
        let mut removed = Vec::new();
        for (entity, old) in &self.previous {
            if !present.contains(entity) {
                removed.push((*entity, old.clone()));
            }
        }

        self.previous.clear();
        self.previous.reserve(current.len());
        for (entity, value) in current {
            self.previous.insert(*entity, value.clone());
        }

        added.sort_by_key(|(entity, _)| entity.to_bits().get());
        changed.sort_by_key(|(entity, _, _)| entity.to_bits().get());
        removed.sort_by_key(|(entity, _)| entity.to_bits().get());
        Changes {
            added,
            changed,
            removed,
        }
    }
}

impl Ecs {
    /// Reports changes in `T` since the previous call, then updates the
    /// snapshot.
    ///
    /// Semantics:
    ///
    /// - The first call reports every entity that already has `T` as *added*
    ///   (there is no earlier baseline).
    /// - A second call without any mutation returns nothing: the snapshot was
    ///   advanced by the first call.
    /// - Mutating through [`Ecs::get_mut`] or [`Ecs::query_mut`] is detected by
    ///   value comparison; no change flag has to be set manually.
    /// - Despawns and component removals are reported as *removed*.
    /// - [`Ecs::clear`] and [`Ecs::clear_changes`] drop the snapshot, so the
    ///   next call starts a fresh baseline instead of reporting removals for
    ///   the discarded world.
    ///
    /// Requires `T: Clone + PartialEq`.
    pub fn changes<T: Component + Clone + PartialEq>(&mut self) -> Changes<T> {
        let Ecs { world, changes, .. } = self;
        let mut current: Vec<(Entity, T)> = world
            .query::<(Entity, &T)>()
            .iter()
            .map(|(entity, value)| (entity, value.clone()))
            .collect();
        current.sort_by_key(|(entity, _)| entity.to_bits().get());

        let track = changes
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::new(ChangeTrack::<T>::default()));
        let track = track
            .downcast_mut::<ChangeTrack<T>>()
            .expect("one change tracker per component type");
        track.diff(&current)
    }

    /// Calls `f` for each added `T`, in ascending entity id order.
    pub fn for_each_added<T, F>(&mut self, mut f: F)
    where
        T: Component + Clone + PartialEq,
        F: FnMut(Entity, &T),
    {
        for (entity, value) in self.changes::<T>().added {
            f(entity, &value);
        }
    }

    /// Calls `f` for each changed `T` as `(entity, old, new)`, in id order.
    pub fn for_each_changed<T, F>(&mut self, mut f: F)
    where
        T: Component + Clone + PartialEq,
        F: FnMut(Entity, &T, &T),
    {
        for (entity, old, new) in self.changes::<T>().changed {
            f(entity, &old, &new);
        }
    }

    /// Drops the snapshot for `T`; the next [`Ecs::changes`] starts fresh.
    pub fn clear_changes<T: Component>(&mut self) {
        self.changes.remove(&TypeId::of::<T>());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::{CommandQueue, Position};

    #[test]
    fn spawn_is_added_then_quiet() {
        let mut ecs = Ecs::new();
        let a = ecs.spawn((Position::new(1, 2),));
        let changes = ecs.changes::<Position>();
        assert_eq!(changes.added(), &[(a, Position::new(1, 2))]);
        assert!(changes.changed().is_empty());
        assert!(changes.removed().is_empty());

        let again = ecs.changes::<Position>();
        assert!(again.is_empty(), "no mutation since the last snapshot");
    }

    #[test]
    fn get_mut_is_changed() {
        let mut ecs = Ecs::new();
        let a = ecs.spawn((Position::new(1, 2),));
        let _ = ecs.changes::<Position>();

        *ecs.get_mut::<Position>(a).unwrap() = Position::new(9, 9);
        let changes = ecs.changes::<Position>();
        assert!(changes.added().is_empty());
        assert_eq!(
            changes.changed(),
            &[(a, Position::new(1, 2), Position::new(9, 9))]
        );
        assert!(ecs.changes::<Position>().is_empty());
    }

    #[test]
    fn insert_through_command_queue_is_added() {
        let mut ecs = Ecs::new();
        let a = ecs.spawn(());
        let _ = ecs.changes::<Position>();
        let mut queue = CommandQueue::new();
        queue.insert(a, (Position::new(3, 4),));
        queue.flush(&mut ecs);
        assert_eq!(
            ecs.changes::<Position>().added(),
            &[(a, Position::new(3, 4))]
        );
    }

    #[test]
    fn despawn_is_removed_and_ordered() {
        let mut ecs = Ecs::new();
        let ids: Vec<Entity> = (0..6).map(|i| ecs.spawn((Position::new(i, 0),))).collect();
        let _ = ecs.changes::<Position>();
        assert!(ecs.despawn(ids[2]));
        assert!(ecs.despawn(ids[4]));
        let removed = ecs.changes::<Position>();
        let keys: Vec<u64> = removed
            .removed()
            .iter()
            .map(|(entity, _)| entity.to_bits().get())
            .collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        assert_eq!(keys, sorted);
        assert_eq!(removed.removed().len(), 2);
    }

    #[test]
    fn clear_resets_the_baseline() {
        let mut ecs = Ecs::new();
        ecs.spawn((Position::new(1, 1),));
        let _ = ecs.changes::<Position>();
        ecs.clear();
        assert!(ecs.changes::<Position>().is_empty());
    }
}
