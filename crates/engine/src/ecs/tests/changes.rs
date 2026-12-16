//! Change-detection coverage: dirty tracking semantics and O(changed) cost.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use hecs::Entity;

use crate::ecs::{CommandQueue, Ecs, Position};

#[test]
fn spawn_is_added_then_quiet() {
    let mut ecs = Ecs::new();
    let a = ecs.spawn((Position::new(1, 2),));
    let changes = ecs.changes::<Position>();
    assert_eq!(changes.added(), &[(a, Position::new(1, 2))]);
    assert!(changes.changed().is_empty());
    assert!(changes.removed().is_empty());

    let again = ecs.changes::<Position>();
    assert!(again.is_empty(), "no mutation since the last report");
}

#[test]
fn get_mut_is_changed_only_on_mutable_deref() {
    let mut ecs = Ecs::new();
    let a = ecs.spawn((Position::new(1, 2),));
    let _ = ecs.changes::<Position>();

    // A read through the guard is not a change.
    assert_eq!(ecs.get_mut::<Position>(a).unwrap().x, 1);
    assert!(ecs.changes::<Position>().is_empty());

    *ecs.get_mut::<Position>(a).unwrap() = Position::new(9, 9);
    let changes = ecs.changes::<Position>();
    assert!(changes.added().is_empty());
    assert_eq!(changes.changed(), &[(a, Position::new(9, 9))]);
    assert!(ecs.changes::<Position>().is_empty());
}

#[test]
fn reverted_value_is_still_reported() {
    let mut ecs = Ecs::new();
    let a = ecs.spawn((Position::new(1, 2),));
    let _ = ecs.changes::<Position>();

    *ecs.get_mut::<Position>(a).unwrap() = Position::new(9, 9);
    *ecs.get_mut::<Position>(a).unwrap() = Position::new(1, 2);

    let changes = ecs.changes::<Position>();
    assert_eq!(
        changes.changed(),
        &[(a, Position::new(1, 2))],
        "a touched entity is reported even if the value reverted"
    );
}

#[test]
fn remove_then_readd_is_both_removed_and_added() {
    let mut ecs = Ecs::new();
    let a = ecs.spawn((Position::new(1, 2),));
    let _ = ecs.changes::<Position>();

    let mut queue = CommandQueue::new();
    queue.remove::<(Position,)>(a);
    queue.insert(a, (Position::new(3, 4),));
    queue.flush(&mut ecs);

    let changes = ecs.changes::<Position>();
    assert_eq!(changes.removed(), &[(a, Position::new(1, 2))]);
    assert_eq!(changes.added(), &[(a, Position::new(3, 4))]);
}

#[test]
fn spawn_then_mutate_is_added_not_changed() {
    let mut ecs = Ecs::new();
    // Create the track first, so the spawn is recorded as added instead of
    // being re-derived by the one-time baseline on the later read.
    let _ = ecs.changes::<Position>();
    let a = ecs.spawn((Position::new(1, 2),));
    *ecs.get_mut::<Position>(a).unwrap() = Position::new(3, 4);

    let changes = ecs.changes::<Position>();
    assert_eq!(changes.added(), &[(a, Position::new(3, 4))]);
    assert!(
        changes.changed().is_empty(),
        "a mutation of a pending spawn coalesces into added"
    );
}

#[test]
fn for_each_mut_coalesces_with_added() {
    let mut ecs = Ecs::new();
    let _ = ecs.changes::<Position>();
    let a = ecs.spawn((Position::new(1, 2),));
    ecs.for_each_mut::<Position, _>(|_, position| position.x = 9);

    let changes = ecs.changes::<Position>();
    assert_eq!(changes.added(), &[(a, Position::new(9, 2))]);
    assert!(changes.changed().is_empty());
}

#[test]
fn remove_readd_then_mutate_stays_removed_and_added() {
    let mut ecs = Ecs::new();
    let a = ecs.spawn((Position::new(1, 2),));
    let _ = ecs.changes::<Position>();

    let mut queue = CommandQueue::new();
    queue.remove::<(Position,)>(a);
    queue.insert(a, (Position::new(3, 4),));
    queue.flush(&mut ecs);
    *ecs.get_mut::<Position>(a).unwrap() = Position::new(5, 6);

    let changes = ecs.changes::<Position>();
    assert_eq!(changes.removed(), &[(a, Position::new(1, 2))]);
    assert_eq!(changes.added(), &[(a, Position::new(5, 6))]);
    assert!(
        changes.changed().is_empty(),
        "added wins over changed, and the removal is not collapsed"
    );
}

#[test]
fn multi_tick_visibility_is_one_shot() {
    let mut ecs = Ecs::new();
    let a = ecs.spawn((Position::new(0, 0),));
    let _ = ecs.changes::<Position>();

    *ecs.get_mut::<Position>(a).unwrap() = Position::new(1, 1);
    // Several ticks pass with no read: the change stays pending.
    for _ in 0..3 {
        let _ = ecs.query::<&Position>().iter().count();
    }
    assert_eq!(ecs.changes::<Position>().changed().len(), 1);
    // The same tick's second read sees nothing: the change was drained.
    assert!(ecs.changes::<Position>().is_empty());

    // A later mutation is visible again on the next read.
    *ecs.get_mut::<Position>(a).unwrap() = Position::new(2, 2);
    assert_eq!(ecs.changes::<Position>().changed().len(), 1);
}

#[test]
fn per_category_reads_drain_independently() {
    let mut ecs = Ecs::new();
    let a = ecs.spawn((Position::new(0, 0),));
    let _ = ecs.changes::<Position>();
    *ecs.get_mut::<Position>(a).unwrap() = Position::new(1, 1);
    assert_eq!(ecs.changed::<Position>().len(), 1);
    assert!(ecs.changes::<Position>().is_empty());
}

/// Clone counter: proves a report only clones the changed entities.
struct Counted(Arc<AtomicUsize>);

impl Clone for Counted {
    fn clone(&self) -> Self {
        self.0.fetch_add(1, Ordering::SeqCst);
        Counted(Arc::clone(&self.0))
    }
}

#[test]
fn unchanged_entities_cost_nothing_per_report() {
    let clones = Arc::new(AtomicUsize::new(0));
    let mut ecs = Ecs::new();
    let ids: Vec<Entity> = (0..1_000)
        .map(|_| ecs.spawn((Counted(Arc::clone(&clones)),)))
        .collect();
    // First report is the one-time baseline and reads every entity.
    assert_eq!(ecs.changes::<Counted>().added().len(), 1_000);
    clones.store(0, Ordering::SeqCst);

    for id in ids.iter().take(3) {
        *ecs.get_mut::<Counted>(*id).unwrap() = Counted(Arc::clone(&clones));
    }
    let changes = ecs.changes::<Counted>();
    assert_eq!(changes.changed().len(), 3);
    assert_eq!(
        clones.load(Ordering::SeqCst),
        3,
        "a report clones O(changed) values, not all 1000 entities"
    );
}

#[test]
fn despawn_is_removed_and_ordered_by_id() {
    let mut ecs = Ecs::new();
    let ids: Vec<Entity> = (0..6).map(|i| ecs.spawn((Position::new(i, 0),))).collect();
    let _ = ecs.changes::<Position>();
    assert!(ecs.despawn(ids[2]));
    assert!(ecs.despawn(ids[4]));
    let removed = ecs.changes::<Position>();
    let reported: Vec<u32> = removed.removed().iter().map(|(e, _)| e.id()).collect();
    let mut sorted = reported.clone();
    sorted.sort_unstable();
    assert_eq!(reported, sorted);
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
