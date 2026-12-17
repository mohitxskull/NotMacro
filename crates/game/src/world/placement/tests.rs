//! Tests for the shared placement grid.

use super::*;

fn entity(id: u32) -> Entity {
    Entity::from_bits((1u64 << 32) | (u64::from(id) + 1)).expect("valid entity bits")
}

#[test]
fn placement_tracks_units_and_buildings_separately() {
    let mut placement = Placement::new();
    let unit = entity(1);
    let building = entity(2);
    let pos = Position::new(10, 10);

    placement.place_building(building, BuildingKind::Hq, pos.x, pos.y);
    assert!(placement.blocked_by_building(pos.x, pos.y));
    assert!(!placement.is_free_for_unit(pos.x, pos.y));
    assert!(!placement.place_unit(unit, pos), "a building blocks a unit");
    assert!(
        placement.blocked_by_building(pos.x, pos.y),
        "unit did not erase it"
    );

    // A neighbouring tile is free and can be claimed once per generation.
    placement.begin_tick();
    assert!(!placement.is_reserved(11, 10));
    assert!(placement.try_claim(tile_index(11, 10)));
    assert!(placement.is_reserved(11, 10), "a claim is a reservation");
    assert!(!placement.try_claim(tile_index(11, 10)), "already reserved");
    placement.begin_tick();
    assert!(!placement.is_reserved(11, 10), "a new tick releases it");
    assert!(placement.try_claim(tile_index(11, 10)));
    assert!(!placement.is_reserved(12, 10));
}

#[test]
fn rebuild_counts_overlaps_deterministically() {
    let mut placement = Placement::new();
    let conflicts = placement.rebuild(&Ecs::new());
    assert!(conflicts.is_empty());
    assert_eq!(
        placement.free_tile_near(Position::new(0, 0)),
        Some(Position::new(0, 0))
    );

    // One overlap of each kind, on separate tiles.
    let mut ecs = Ecs::new();
    for (id, x, y) in [(1u64, 5, 5), (2, 5, 5)] {
        ecs.spawn((Position::new(x, y), StableId::new(id), UnitKind::Infantry));
    }
    ecs.spawn((
        Position::new(6, 6),
        StableId::new(3),
        Building::new(BuildingKind::Barracks, 0),
    ));
    ecs.spawn((Position::new(6, 6), StableId::new(4), UnitKind::Tank));
    for id in [5u64, 6] {
        ecs.spawn((
            Position::new(7, 7),
            StableId::new(id),
            Building::new(BuildingKind::Hq, 0),
        ));
    }

    let conflicts = placement.rebuild(&ecs);
    assert_eq!(conflicts.units_share_tile, 1);
    assert_eq!(conflicts.unit_on_building, 1);
    assert_eq!(conflicts.buildings_share_tile, 1);
    assert!(!conflicts.is_empty());
    // A fresh grid can claim immediately (generation 1, not 0).
    assert!(placement.try_claim(tile_index(8, 8)));
}

#[test]
fn free_tile_search_skips_occupied_rings() {
    let mut placement = Placement::new();
    let origin = Position::new(50, 50);
    // Occupy the whole 3x3 block around the origin.
    let mut id = 0;
    for dy in -1..=1 {
        for dx in -1..=1 {
            let pos = Position::new(origin.x + dx, origin.y + dy);
            assert!(placement.place_unit(entity(id), pos));
            id += 1;
        }
    }
    let found = placement.free_tile_near(origin).expect("map has room");
    assert_eq!(
        (found.x - origin.x).abs().max((found.y - origin.y).abs()),
        2,
        "the first free ring is radius 2"
    );
    // Row-major within the ring: dy = -2 first, then dx = -2.
    assert_eq!(found, Position::new(48, 48));
}

#[test]
fn footprint_is_the_anchor_tile_for_every_kind() {
    for kind in [BuildingKind::Hq, BuildingKind::Barracks] {
        assert_eq!(footprint(kind, 7, 9), [(7, 9)]);
    }
}
