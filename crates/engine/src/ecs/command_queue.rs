//! Deferred structural mutation.
//!
//! [`CommandQueue`] records spawns, despawns, inserts and removals as closures
//! and applies them later at an explicit [`CommandQueue::flush`] barrier. This
//! lets a system request structural changes while it still holds query borrows
//! over the ECS.
//!
//! Commands are applied in submission order, which makes the result
//! deterministic. A queued spawn reserves its entity id immediately (through
//! `hecs::World::reserve_entity`, which only needs `&Ecs`), so the returned
//! handle can be referenced by later queued commands, including a despawn of
//! the not-yet-flushed entity.

use hecs::{Bundle, Entity};

use super::Ecs;

/// A recorded command. Closures keep the queue generic over bundles without
/// storing a type-erased component buffer.
type Command = Box<dyn FnOnce(&mut Ecs) + Send>;

/// Applies a queued spawn, then marks its components as added.
fn apply_spawn<B: Bundle + 'static>(ecs: &mut Ecs, entity: Entity, bundle: B) {
    ecs.world.spawn_at(entity, bundle);
    B::with_static_type_info(|infos| {
        for info in infos {
            ecs.note_added_type(info.id(), entity);
        }
    });
}

/// Applies a queued insert, classifying existing components as changed.
fn apply_insert<B: Bundle + 'static>(ecs: &mut Ecs, entity: Entity, bundle: B) {
    // A pre-insert pass records which components already exist; `on_added`
    // then leaves those classified as changed instead of promoting them.
    B::with_static_type_info(|infos| {
        for info in infos {
            let present = ecs
                .world
                .entity(entity)
                .map(|entity_ref| entity_ref.component_types().any(|id| id == info.id()))
                .unwrap_or(false);
            if present {
                ecs.note_changed_type(info.id(), entity);
            }
        }
    });
    let _ = ecs.world.insert(entity, bundle);
    B::with_static_type_info(|infos| {
        for info in infos {
            ecs.note_added_type(info.id(), entity);
        }
    });
}

/// Applies a queued removal, capturing the removed values first.
fn apply_remove<T: Bundle + 'static>(ecs: &mut Ecs, entity: Entity) {
    T::with_static_type_info(|infos| {
        for info in infos {
            ecs.note_removed_type(info.id(), entity);
        }
    });
    let _ = ecs.world.remove::<T>(entity);
}

/// Records structural changes for later application to an [`Ecs`].
#[derive(Default)]
pub struct CommandQueue {
    commands: Vec<Command>,
}

impl CommandQueue {
    /// Creates an empty queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of queued commands.
    pub fn len(&self) -> usize {
        self.commands.len()
    }

    /// Whether the queue is empty.
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Drops every queued command without applying it.
    ///
    /// Entity ids reserved by queued spawns stay reserved in `hecs`; the next
    /// structural operation materialises them as empty entities. Prefer
    /// [`CommandQueue::flush`] unless the whole batch is being abandoned.
    pub fn clear(&mut self) {
        self.commands.clear();
    }

    /// Queues a spawn and returns the reserved entity handle.
    ///
    /// The entity is not alive until the queue is flushed, but the handle is
    /// stable and can be used by other queued commands.
    pub fn spawn<B>(&mut self, ecs: &Ecs, bundle: B) -> Entity
    where
        B: Bundle + Send + 'static,
    {
        let entity = ecs.world.reserve_entity();
        self.commands.push(Box::new(move |ecs: &mut Ecs| {
            apply_spawn(ecs, entity, bundle)
        }));
        entity
    }

    /// Queues a despawn. A missing entity is ignored at flush time.
    pub fn despawn(&mut self, entity: Entity) {
        self.commands.push(Box::new(move |ecs: &mut Ecs| {
            ecs.note_despawned(entity);
            let _ = ecs.world.despawn(entity);
        }));
    }

    /// Queues an insert of `bundle` into `entity`.
    pub fn insert<B>(&mut self, entity: Entity, bundle: B)
    where
        B: Bundle + Send + 'static,
    {
        self.commands.push(Box::new(move |ecs: &mut Ecs| {
            apply_insert(ecs, entity, bundle)
        }));
    }

    /// Queues removal of the `T` bundle from `entity`.
    pub fn remove<T>(&mut self, entity: Entity)
    where
        T: Bundle + Send + 'static,
    {
        self.commands.push(Box::new(move |ecs: &mut Ecs| {
            apply_remove::<T>(ecs, entity)
        }));
    }

    /// Applies every queued command in submission order, then empties the
    /// queue.
    ///
    /// The ordered-id cache is invalidated once for the whole batch.
    pub fn flush(&mut self, ecs: &mut Ecs) {
        if self.commands.is_empty() {
            return;
        }
        // Invalidate before applying so a panicking command cannot leave a
        // stale cache behind.
        ecs.bump_structural();
        for command in self.commands.drain(..) {
            command(ecs);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::{Health, Position};

    fn summary(ecs: &Ecs) -> Vec<(u64, Option<Position>, Option<Health>)> {
        ecs.entity_ids_ordered()
            .into_iter()
            .map(|entity| {
                let mut position = None;
                let mut health = None;
                ecs.query_one_with::<&Position, _>(entity, |value| position = Some(*value));
                ecs.query_one_with::<&Health, _>(entity, |value| health = Some(*value));
                (entity.to_bits().get(), position, health)
            })
            .collect()
    }

    #[test]
    fn deferred_matches_immediate() {
        let mut immediate = Ecs::new();
        immediate.spawn((Position::new(1, 1), Health::new(5)));
        immediate.spawn((Position::new(2, 2), Health::new(6)));

        let mut deferred = Ecs::new();
        let mut queue = CommandQueue::new();
        queue.spawn(&deferred, (Position::new(1, 1), Health::new(5)));
        queue.spawn(&deferred, (Position::new(2, 2), Health::new(6)));
        queue.flush(&mut deferred);

        assert_eq!(summary(&deferred), summary(&immediate));
    }

    #[test]
    fn submission_order_is_applied() {
        let mut ecs = Ecs::new();
        let a = ecs.spawn((Position::new(0, 0),));
        let mut queue = CommandQueue::new();
        queue.insert(a, (Health::new(3),));
        queue.remove::<(Position,)>(a);
        queue.insert(a, (Position::new(7, 7),));
        queue.flush(&mut ecs);

        assert_eq!(*ecs.get::<Position>(a).unwrap(), Position::new(7, 7));
        assert_eq!(*ecs.get::<Health>(a).unwrap(), Health::new(3));
    }

    #[test]
    fn despawn_of_queued_spawn_works() {
        let mut ecs = Ecs::new();
        let mut queue = CommandQueue::new();
        let entity = queue.spawn(&ecs, (Position::new(1, 2),));
        queue.despawn(entity);
        queue.flush(&mut ecs);

        assert!(!ecs.contains(entity));
        assert!(ecs.is_empty());
    }

    #[test]
    fn queue_tracks_pending_commands() {
        let ecs = Ecs::new();
        let mut queue = CommandQueue::new();
        assert!(queue.is_empty());
        queue.spawn(&ecs, (Position::new(0, 0),));
        assert_eq!(queue.len(), 1);
        queue.clear();
        assert!(queue.is_empty());
    }
}
