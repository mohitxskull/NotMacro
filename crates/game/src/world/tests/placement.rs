//! Placement invariants: one unit per tile, never inside a building.

use std::collections::BTreeSet;

use notmacro_engine::prelude::{Position, Snapshot};

use super::super::*;
use crate::world::placement;

/// Every living unit's tile.
fn unit_tiles(game: &Game) -> Vec<(i32, i32)> {
    game.ecs()
        .query::<(&Position, &UnitKind)>()
        .iter()
        .map(|(pos, _)| (pos.x, pos.y))
        .collect()
}

/// Every tile blocked by a building, from the shared footprint rule.
fn building_tiles(game: &Game) -> BTreeSet<(i32, i32)> {
    let mut out = BTreeSet::new();
    for (pos, building) in game.ecs().query::<(&Position, &Building)>().iter() {
        out.extend(placement::footprint(building.kind(), pos.x, pos.y));
    }
    out
}

fn sorted_unit_tiles(game: &Game) -> Vec<(i32, i32)> {
    let mut tiles = unit_tiles(game);
    tiles.sort_unstable();
    tiles
}

#[test]
fn initial_armies_have_one_unit_per_tile_and_avoid_buildings() {
    for seed in [0u64, 1, 7, 99, 0xABCD] {
        let game = Game::new(seed);
        let buildings = building_tiles(&game);
        let mut seen = BTreeSet::new();
        for (x, y) in unit_tiles(&game) {
            assert!(
                (0..MAP_W).contains(&x) && (0..MAP_H).contains(&y),
                "seed {seed}: unit out of bounds at ({x}, {y})"
            );
            assert!(seen.insert((x, y)), "seed {seed}: two units on ({x}, {y})");
            assert!(
                !buildings.contains(&(x, y)),
                "seed {seed}: unit inside a building at ({x}, {y})"
            );
        }
        assert_eq!(seen.len(), game.unit_count(), "seed {seed}: unit count");
    }
}

#[test]
fn initial_layout_is_deterministic_per_seed_and_varies_across_seeds() {
    assert_eq!(
        sorted_unit_tiles(&Game::new(42)),
        sorted_unit_tiles(&Game::new(42)),
        "the same seed must place the same army"
    );
    assert_ne!(
        sorted_unit_tiles(&Game::new(42)),
        sorted_unit_tiles(&Game::new(43)),
        "different seeds must place a different army"
    );
}

#[test]
fn occupancy_stays_valid_after_many_movement_ticks() {
    let mut game = Game::new(7);
    game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    game.issue_move(128, 128);
    for _ in 0..120 {
        game.tick();
    }
    let conflicts = game.scratch.placement.rebuild(&game.ecs);
    assert!(conflicts.is_empty(), "after movement: {conflicts:?}");
}

#[test]
fn the_incremental_grid_matches_a_rebuild_after_movement() {
    let mut game = Game::empty(31);
    for index in 0..40 {
        game.spawn_unit_at(
            PLAYER_TEAM,
            UnitKind::Infantry,
            Position::new(40 + index % 8, 40 + index / 8),
        );
    }
    game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    game.issue_move(100, 100);
    for _ in 0..30 {
        game.tick();
    }

    // Deliberately do NOT rebuild the live grid first: it must already agree
    // with the ECS after the movement pass maintained it incrementally.
    let mut reference = placement::Placement::new();
    let conflicts = reference.rebuild(&game.ecs);
    assert!(conflicts.is_empty());
    let mut mismatches = Vec::new();
    for y in 0..MAP_H {
        for x in 0..MAP_W {
            let live = game.scratch.placement.tile_occupants(x, y);
            let rebuilt = reference.tile_occupants(x, y);
            if live != rebuilt {
                mismatches.push(((x, y), live, rebuilt));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "incremental grid diverged from a rebuild: {mismatches:?}"
    );
}

#[test]
fn restored_world_has_valid_occupancy() {
    let mut game = Game::new(0x1234);
    for _ in 0..40 {
        game.tick();
    }
    let mut bytes = Vec::new();
    game.snapshot(&mut bytes);
    let mut loaded = Game::from_snapshot(game.sim().seed, &bytes).expect("valid snapshot");
    let conflicts = loaded.scratch.placement.rebuild(&loaded.ecs);
    assert!(conflicts.is_empty(), "after restore: {conflicts:?}");
}
