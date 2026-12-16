use super::incremental::FOG_PARALLEL_MIN;
use super::los::{collect_visible_tiles, occluder};
use super::VISION;
use crate::world::buildings::Building;
use crate::world::map::{in_bounds, tile_index, MAP_H, MAP_W, TILE_FOREST, TILE_GRASS};
use crate::world::{Game, Team, UnitKind, PLAYER_TEAM};
use notmacro_engine::prelude::{EntityHandle as Entity, Position};

#[test]
fn extreme_eye_positions_do_not_overflow() {
    let opaque = |_: i32, _: i32| false;
    for eye in [
        Position::new(i32::MAX, i32::MAX),
        Position::new(i32::MIN, i32::MIN),
        Position::new(i32::MAX, i32::MIN),
        Position::new(i32::MIN, i32::MAX),
    ] {
        let mut out = Vec::new();
        collect_visible_tiles(eye, VISION, &opaque, &mut out);
        assert!(
            out.is_empty(),
            "an off-map eye at ({}, {}) sees nothing",
            eye.x,
            eye.y
        );
    }
}

fn tile_visible_set(eye: Position, radius: i32, walls: &[(i32, i32)]) -> Vec<bool> {
    let mut seen = vec![false; (MAP_W * MAP_H) as usize];
    let mut out = Vec::new();
    let opaque = |x: i32, y: i32| walls.contains(&(x, y));
    collect_visible_tiles(eye, radius, &opaque, &mut out);
    for index in out {
        seen[index] = true;
    }
    seen
}

/// Straightforward reference: cast an integer Bresenham ray at every tile
/// in the radius and keep it when no earlier tile on the line occludes.
fn brute_force(eye: Position, radius: i32, walls: &[(i32, i32)]) -> Vec<bool> {
    let mut seen = vec![false; (MAP_W * MAP_H) as usize];
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            if dx * dx + dy * dy > radius * radius {
                continue;
            }
            let tx = eye.x + dx;
            let ty = eye.y + dy;
            if !in_bounds(tx, ty) {
                continue;
            }
            if ray_clear(eye.x, eye.y, tx, ty, walls) {
                seen[tile_index(tx, ty)] = true;
            }
        }
    }
    seen
}

/// Whether the Bresenham line from `(x0, y0)` to `(x1, y1)` hits no wall
/// before its target tile (the target itself may be a wall).
fn ray_clear(x0: i32, y0: i32, x1: i32, y1: i32, walls: &[(i32, i32)]) -> bool {
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    let (mut x, mut y) = (x0, y0);
    while (x, y) != (x1, y1) {
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
        if (x, y) != (x1, y1) && walls.contains(&(x, y)) {
            return false;
        }
    }
    true
}

fn count_true(tiles: &[bool]) -> usize {
    tiles.iter().filter(|seen| **seen).count()
}

#[test]
fn open_area_is_fully_visible() {
    let eye = Position::new(20, 20);
    let seen = tile_visible_set(eye, 8, &[]);
    let expected: usize = (-8..=8)
        .flat_map(|dy| (-8..=8).map(move |dx| (dx, dy)))
        .filter(|(dx, dy)| dx * dx + dy * dy <= 64)
        .count();
    assert_eq!(count_true(&seen), expected);
    for dy in -8..=8 {
        for dx in -8..=8 {
            if dx * dx + dy * dy <= 64 {
                assert!(seen[tile_index(eye.x + dx, eye.y + dy)], "({dx}, {dy})");
            }
        }
    }
}

#[test]
fn wall_blocks_sight_behind_it() {
    let eye = Position::new(10, 10);
    let walls: Vec<(i32, i32)> = (0..40).map(|y| (13, y)).collect();
    let seen = tile_visible_set(eye, 10, &walls);

    assert!(seen[tile_index(13, 10)], "the wall itself is visible");
    assert!(seen[tile_index(12, 10)], "the tile in front is visible");
    for x in 14..=20 {
        assert!(!seen[tile_index(x, 10)], "({x}, 10) is behind the wall");
    }
}

#[test]
fn diagonal_corner_behaves_sanely() {
    // A diagonal wall through the eye's diagonal: a fully enclosed cell
    // must stay hidden, while the wall tiles themselves are visible.
    let eye = Position::new(10, 10);
    let walls = [(11, 10), (10, 11), (11, 11)];
    let seen = tile_visible_set(eye, 5, &walls);
    assert!(seen[tile_index(11, 10)]);
    assert!(seen[tile_index(10, 11)]);
    assert!(!seen[tile_index(12, 12)], "diagonal corner leaks through");

    // Symmetric occluders produce a mirror-symmetric result.
    let left = tile_visible_set(eye, 6, &[(12, 9), (12, 10), (12, 11)]);
    let right = tile_visible_set(eye, 6, &[(8, 9), (8, 10), (8, 11)]);
    for dy in -6..=6 {
        for dx in -6..=6 {
            if dx * dx + dy * dy > 36 {
                continue;
            }
            assert_eq!(
                left[tile_index(eye.x + dx, eye.y + dy)],
                right[tile_index(eye.x - dx, eye.y + dy)],
                "asymmetric at ({dx}, {dy})"
            );
        }
    }
}

#[test]
fn shadowcasting_matches_brute_force_raycast() {
    let eye = Position::new(32, 32);
    let scenarios: [(&str, Vec<(i32, i32)>); 3] = [
        ("open", Vec::new()),
        ("full wall", (0..=64).map(|y| (35, y)).collect()),
        (
            "double wall",
            (0..=64)
                .flat_map(|y| [(30, y), (34, y)])
                .collect::<Vec<_>>(),
        ),
    ];
    for (name, walls) in scenarios {
        for radius in [3, 6, 10] {
            let shadow = tile_visible_set(eye, radius, &walls);
            let reference = brute_force(eye, radius, &walls);
            // The wall faces themselves are lit by shadowcasting, while a
            // strict ray reference can hide one wall tile behind another
            // along the same line. What matters is open-space visibility:
            // both must agree exactly there.
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    if dx * dx + dy * dy > radius * radius {
                        continue;
                    }
                    let (x, y) = (eye.x + dx, eye.y + dy);
                    if walls.contains(&(x, y)) {
                        continue;
                    }
                    let index = tile_index(x, y);
                    assert_eq!(
                        shadow[index], reference[index],
                        "{name} at radius {radius}, offset ({dx}, {dy})"
                    );
                }
            }
        }
    }
}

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
