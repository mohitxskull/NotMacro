//! Fog-of-war tests over the game state.

mod los;
mod los_properties;

use super::incremental::FOG_PARALLEL_MIN;
use super::los::{collect_visible_tiles, occluder};
use super::VISION;
use crate::world::buildings::Building;
use crate::world::map::{tile_index, MAP_H, MAP_W, TILE_FOREST, TILE_GRASS};
use crate::world::{Game, Team, UnitKind, PLAYER_TEAM};
use notmacro_engine::prelude::{EntityHandle as Entity, Position};

#[test]
fn forest_tiles_are_opaque_and_generated() {
    for seed in [0u64, 7, 99, 0xABCD] {
        let game = Game::new(seed);
        let forest = game
            .world
            .tiles
            .iter()
            .filter(|t| **t == TILE_FOREST)
            .count();
        let total = (MAP_W * MAP_H) as usize;
        assert!(forest > 0, "seed {seed} generated no occluding terrain");
        assert!(forest * 2 < total, "seed {seed} is mostly opaque");
        let index = game
            .world
            .tiles
            .iter()
            .position(|t| *t == TILE_FOREST)
            .unwrap();
        let x = index as i32 % MAP_W;
        let y = index as i32 / MAP_W;
        assert!(game.blocks_sight(x, y));
    }
}

#[test]
fn buildings_block_sight() {
    let game = Game::new(3);
    let mut query = game.ecs.query::<(&Position, &Building)>();
    let (pos, _) = query.iter().next().expect("a starting building");
    let pos = *pos;
    drop(query);
    assert!(game.blocks_sight(pos.x, pos.y));
    assert!(!game.blocks_sight(-1, -1));
}

#[test]
fn move_away_and_clear_occluder_restores_visibility() {
    let mut game = Game::new(0x5EED);
    // Isolate a single eye far from every other unit and building.
    let players: Vec<Entity> = game
        .ecs
        .query::<(Entity, &Team, &UnitKind)>()
        .iter()
        .filter(|(_, team, _)| team.0 == PLAYER_TEAM)
        .map(|(entity, _, _)| entity)
        .collect();
    for (offset, entity) in players.iter().enumerate() {
        *game.ecs.get_mut::<Position>(*entity).unwrap() =
            Position::new(200 + (offset as i32 % 20), 200 + (offset as i32 / 20));
    }
    let eye = players[0];
    *game.ecs.get_mut::<Position>(eye).unwrap() = Position::new(20, 20);
    // Clear terrain around the eye, then place one opaque tile.
    for y in 10..=30 {
        for x in 10..=30 {
            game.world.tiles[tile_index(x, y)] = TILE_GRASS;
        }
    }
    game.world.tiles[tile_index(22, 20)] = TILE_FOREST;
    game.rebuild_fog();
    game.tick();
    assert!(game.is_visible(21, 20));
    assert!(!game.is_visible(24, 20), "sight passes through the thicket");

    game.world.tiles[tile_index(22, 20)] = TILE_GRASS;
    // Terrain is static during play, so the fog system only reacts to eye
    // and building changes; a direct terrain edit needs a rebuild.
    game.rebuild_fog();
    assert!(
        game.is_visible(24, 20),
        "clearing the occluder restores sight"
    );
}

#[test]
fn incremental_fog_matches_rebuild_over_many_ticks() {
    for seed in [7u64, 99, 0xABCD] {
        let mut game = Game::new(seed);
        game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
        game.issue_move(128, 128);
        let _ = game.queue_unit(PLAYER_TEAM, UnitKind::Infantry);

        for tick in 0..240 {
            if tick == 120 {
                game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
                game.issue_move(32, 32);
            }
            game.tick();
            if tick % 20 == 19 {
                let visible = game.world.visible.clone();
                let explored = game.world.explored.clone();
                game.rebuild_fog();
                assert_eq!(game.world.visible, visible, "seed {seed} tick {tick}");
                assert_eq!(game.world.explored, explored, "seed {seed} tick {tick}");
            }
        }
    }
}

/// Sequential reference: union every player eye's shadowcast disc.
fn brute_force_visible(game: &Game) -> Vec<bool> {
    let mut seen = vec![false; (MAP_W * MAP_H) as usize];
    let mut buildings: Vec<(i32, i32)> = game
        .ecs
        .query::<(&Position, &Building)>()
        .iter()
        .map(|(pos, _)| (pos.x, pos.y))
        .collect();
    buildings.sort_unstable();
    buildings.dedup();
    let opaque = occluder(&game.world.tiles, &buildings);
    let mut out = Vec::new();
    for (pos, team, _) in game.ecs.query::<(&Position, &Team, &UnitKind)>().iter() {
        if team.0 != PLAYER_TEAM {
            continue;
        }
        collect_visible_tiles(*pos, VISION, &opaque, &mut out);
        for &index in &out {
            seen[index] = true;
        }
    }
    seen
}

/// Number of player-team vision sources.
fn player_eyes(game: &Game) -> usize {
    game.ecs
        .query::<(&Team, &UnitKind)>()
        .iter()
        .filter(|(team, _)| team.0 == PLAYER_TEAM)
        .count()
}

#[test]
fn parallel_batch_matches_sequential_brute_force() {
    let mut game = Game::new(7);
    // Enough extra units that the player team crosses the parallel threshold,
    // so both the rebuild and the per-tick update take the batched path.
    game.stress_spawn(8_000);
    assert!(
        player_eyes(&game) >= FOG_PARALLEL_MIN,
        "only {} player eyes, the parallel path is not exercised",
        player_eyes(&game)
    );

    game.rebuild_fog();
    assert_eq!(game.world.visible, brute_force_visible(&game), "rebuild");

    // Move the whole army so the incremental diff also produces a large batch.
    for step in 0..3 {
        game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
        game.issue_move(64 + step * 20, 128);
        game.tick();
        assert!(
            player_eyes(&game) >= FOG_PARALLEL_MIN,
            "army shrank below the parallel threshold at step {step}"
        );
        assert_eq!(
            game.world.visible,
            brute_force_visible(&game),
            "tick {step}"
        );
    }
}

#[test]
fn overlapping_eyes_are_refcounted() {
    let mut game = Game::new(31);
    let players: Vec<Entity> = game
        .ecs
        .query::<(Entity, &Team, &UnitKind)>()
        .iter()
        .filter(|(_, team, _)| team.0 == PLAYER_TEAM)
        .map(|(entity, _, _)| entity)
        .collect();
    let (a, b) = (players[0], players[1]);

    let tile = Position::new(10, 10);
    let index = tile_index(tile.x, tile.y);
    *game.ecs.get_mut::<Position>(a).unwrap() = tile;
    *game.ecs.get_mut::<Position>(b).unwrap() = tile;
    game.tick();
    assert_eq!(game.scratch.fog_counts[index], 2);
    assert!(game.world.visible[index]);

    // Moving one eye away must keep the tile visible (one eye remains).
    *game.ecs.get_mut::<Position>(b).unwrap() = Position::new(200, 200);
    game.tick();
    assert_eq!(game.scratch.fog_counts[index], 1);
    assert!(game.world.visible[index]);

    // Moving the last eye away hides it again.
    *game.ecs.get_mut::<Position>(a).unwrap() = Position::new(20, 20);
    game.tick();
    assert_eq!(game.scratch.fog_counts[index], 0);
    assert!(!game.world.visible[index]);
}

#[test]
fn fog_is_deterministic_across_runs() {
    let mut a = Game::new(0xF0F0);
    let mut b = Game::new(0xF0F0);
    a.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    b.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    a.issue_move(128, 128);
    b.issue_move(128, 128);
    for _ in 0..120 {
        a.tick();
        b.tick();
    }
    assert_eq!(a.world.visible, b.world.visible);
    assert_eq!(a.world.explored, b.world.explored);
    assert_eq!(a.checksum(), b.checksum());
}
