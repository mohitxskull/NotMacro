//! Component, ordering and removal coverage for the ECS facade.

use hecs::Entity;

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
fn for_each_ordered_mut_matches_shared_order() {
    let mut ecs = Ecs::new();
    for i in 0..10 {
        ecs.spawn((Position::new(10 - i, i),));
    }
    let mut shared = Vec::new();
    ecs.for_each_ordered::<&Position, _>(|entity, _| shared.push(entity.to_bits().get()));
    let mut exclusive = Vec::new();
    ecs.for_each_ordered_mut::<&Position, _>(|entity, _| exclusive.push(entity.to_bits().get()));
    assert_eq!(shared, exclusive);
}

#[test]
fn ordered_scratch_capacity_is_reused() {
    let mut ecs = Ecs::new();
    for i in 0..64 {
        ecs.spawn((Position::new(i, 0),));
    }
    let mut visits = 0;
    ecs.for_each_ordered::<&Position, _>(|_, _| visits += 1);
    let capacity = ecs.ordered_query().capacity();
    assert!(capacity >= 64);
    ecs.for_each_ordered::<&Position, _>(|_, _| visits += 1);
    assert_eq!(ecs.ordered_query().capacity(), capacity);
    assert_eq!(visits, 128);
}

#[test]
fn entity_id_cache_tracks_structural_changes() {
    let mut ecs = Ecs::new();
    let a = ecs.spawn((Position::new(0, 0),));
    assert_eq!(ecs.entity_ids_ordered(), vec![a]);
    let b = ecs.spawn((Position::new(1, 0),));
    assert_eq!(ecs.entity_ids_ordered(), vec![a, b]);
    assert!(ecs.despawn(a));
    assert_eq!(ecs.entity_ids_ordered_mut(), vec![b]);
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
