mod formation;

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use notmacro_engine::prelude::{EntityHandle as Entity, Position};

use super::flowfield::{FLOW_CACHE_LIMIT, INF_DIST};
use super::movement::direct_step;
use super::*;
use crate::world::combat::attack_range;
use crate::world::map::{in_bounds, tile_index, TileKind, MAP_H, MAP_W};
use crate::world::placement::Placement;
use crate::world::{BuildingKind, CombatTarget, Game, Order, StableId, UnitKind, PLAYER_TEAM};

/// Plain full-clear Dijkstra, kept as the reference behavior.
fn reference_dist(game: &Game, target: (i32, i32)) -> Vec<u32> {
    let mut dist = vec![INF_DIST; (MAP_W * MAP_H) as usize];
    let start = tile_index(target.0, target.1);
    dist[start] = 0;
    let mut queue: BinaryHeap<Reverse<(u32, usize)>> = BinaryHeap::new();
    queue.push(Reverse((0, start)));
    while let Some(Reverse((cost, index))) = queue.pop() {
        if cost > dist[index] {
            continue;
        }
        let x = (index as i32) % MAP_W;
        let y = (index as i32) / MAP_W;
        for (dx, dy, step) in NEIGHBORS {
            let nx = x + dx;
            let ny = y + dy;
            if !in_bounds(nx, ny) {
                continue;
            }
            let next_index = tile_index(nx, ny);
            let enter = TileKind::from_u8(game.world.tiles[next_index]).move_cost();
            let next_cost = cost.saturating_add(step * enter);
            if next_cost < dist[next_index] {
                dist[next_index] = next_cost;
                queue.push(Reverse((next_cost, next_index)));
            }
        }
    }
    dist
}

fn all_grass_game() -> Game {
    let mut game = Game::new(7);
    game.world.tiles.fill(TileKind::Grass.as_u8());
    game
}

#[test]
fn known_path_costs_on_uniform_terrain() {
    let game = all_grass_game();
    let field = game.compute_flow_for_test((10, 10), None);
    assert_eq!(field.dist_at(tile_index(10, 10)), 0);
    // Grass costs 3: orthogonal step 10 * 3, diagonal step 14 * 3.
    assert_eq!(field.dist_at(tile_index(11, 10)), 30);
    assert_eq!(field.dist_at(tile_index(10, 11)), 30);
    assert_eq!(field.dist_at(tile_index(11, 11)), 42);
    // Two orthogonal steps are cheaper than any diagonal detour.
    assert_eq!(field.dist_at(tile_index(12, 10)), 60);
}

#[test]
fn stamped_search_matches_reference_dijkstra() {
    let game = Game::new(99);
    let target = (40, 90);
    let field = game.compute_flow_for_test(target, None);
    let expected = reference_dist(&game, target);
    for (index, &expected_value) in expected.iter().enumerate() {
        assert_eq!(field.dist_at(index), expected_value, "tile {index}");
    }
}

#[test]
fn recycled_buffers_do_not_leak_between_searches() {
    let mut game = Game::new(1234);
    // Fill the cache so the next searches recycle evicted buffers.
    for target in [(1, 1), (2, 2), (3, 3), (4, 4)] {
        game.ensure_flow(target);
    }
    assert_eq!(game.path.order.len(), FLOW_CACHE_LIMIT);

    for target in [(200, 15), (77, 88), (5, 250), (128, 64)] {
        game.ensure_flow(target);
        let field = game.path.flows.get(&target).expect("freshly cached field");
        let expected = reference_dist(&game, target);
        for (index, &expected_value) in expected.iter().enumerate() {
            assert_eq!(
                field.dist_at(index),
                expected_value,
                "leaked state at tile {index} for {target:?}"
            );
        }
    }
}

#[test]
fn repeated_search_is_deterministic() {
    let game = Game::new(99);
    let target = (40, 90);
    let first = game.compute_flow_for_test(target, None);
    let second = game.compute_flow_for_test(target, None);
    let expected = reference_dist(&game, target);
    for (index, &expected_value) in expected.iter().enumerate() {
        assert_eq!(first.dist_at(index), expected_value);
        assert_eq!(second.dist_at(index), expected_value);
    }
}

#[test]
fn generation_wraparound_clears_stamps_once() {
    let mut field = FlowField {
        dist: vec![0; 4],
        stamp: vec![u32::MAX; 4],
        search_id: u32::MAX,
    };
    let id = field.begin_search();
    assert_eq!(id, 1);
    assert!(field.stamp.iter().all(|stamp| *stamp == 0));
    assert_eq!(field.dist_at(0), INF_DIST);
}

#[test]
fn hierarchical_path_reaches_across_the_map() {
    let game = Game::new(7);
    let start = (5, 5);
    let goal = (250, 250);
    let path = game
        .find_path(start, goal)
        .expect("open terrain is connected");
    assert_eq!(path[0], start);
    assert_eq!(*path.last().unwrap(), goal);
    for window in path.windows(2) {
        let dx = (window[1].0 - window[0].0).abs();
        let dy = (window[1].1 - window[0].1).abs();
        assert!(dx <= 1 && dy <= 1 && dx + dy > 0);
    }
    // Repeated queries are deterministic.
    assert_eq!(game.find_path(start, goal), Some(path));
}

#[test]
fn hierarchical_reachability_agrees_with_flow_field() {
    let game = Game::new(99);
    let targets = [(40, 90), (200, 15), (128, 128), (1, 250)];
    for target in targets {
        let field = game.compute_flow_for_test(target, None);
        for start in [(5, 5), (128, 64), (250, 250), (77, 88)] {
            let reached = field.dist_at(tile_index(start.0, start.1)) != INF_DIST;
            assert_eq!(
                game.find_path(start, target).is_some(),
                reached,
                "{start:?} -> {target:?}"
            );
        }
    }
}

// --- Movement regressions ---------------------------------------------------

/// Spawns one unit at `pos` and gives it `order`.
fn spawn_ordered(game: &mut Game, team: u8, kind: UnitKind, pos: Position, order: Order) -> Entity {
    game.spawn_unit_at(team, kind, pos);
    let entity = game
        .ecs()
        .query::<(Entity, &Position)>()
        .iter()
        .find(|(_, position)| **position == pos)
        .map(|(entity, _)| entity)
        .expect("freshly spawned unit is queryable");
    *game
        .ecs_mut()
        .get_mut::<Order>(entity)
        .expect("units carry an order") = order;
    entity
}

fn stable_of(game: &Game, entity: Entity) -> StableId {
    *game
        .ecs()
        .get::<StableId>(entity)
        .expect("entities carry a stable id")
}

fn position_of(game: &Game, entity: Entity) -> Position {
    *game
        .ecs()
        .get::<Position>(entity)
        .expect("entities carry a position")
}

/// Runs one movement pass, advancing the clock so step periods stay realistic.
fn step_movement(game: &mut Game) {
    game.sim.tick += 1;
    game.build_occupancy();
    game.movement_system();
}

fn set_attack(game: &mut Game, attacker: Entity, target: Entity) {
    let target = stable_of(game, target);
    *game
        .ecs_mut()
        .get_mut::<CombatTarget>(attacker)
        .expect("units carry a combat target") = CombatTarget(Some(target));
}

#[test]
fn flow_cache_refreshes_recently_used_targets() {
    let mut game = Game::empty(6);
    for target in [(1, 1), (2, 2), (3, 3), (4, 4)] {
        game.ensure_flow(target);
    }
    // Touching the oldest entry must protect it from the next eviction.
    game.ensure_flow((1, 1));
    game.ensure_flow((5, 5));
    assert!(game.path.flows.contains_key(&(1, 1)));
    assert!(!game.path.flows.contains_key(&(2, 2)));
    assert_eq!(game.path.order, vec![(3, 3), (4, 4), (1, 1), (5, 5)]);
}

#[test]
fn units_keep_moving_when_targets_exceed_the_flow_cache() {
    let mut game = Game::empty(8);
    let mut units = Vec::new();
    for index in 0..FLOW_CACHE_LIMIT + 3 {
        let y = 30 + index as i32 * 10;
        let start = Position::new(10, y);
        let entity = spawn_ordered(
            &mut game,
            PLAYER_TEAM,
            UnitKind::Infantry,
            start,
            Order::MoveTo { x: 200, y },
        );
        units.push((entity, start));
    }
    for _ in 0..20 {
        step_movement(&mut game);
    }
    for (entity, start) in units {
        let end = position_of(&game, entity);
        assert!(end.x > start.x, "unit at {start:?} froze at {end:?}");
    }
}

#[test]
fn attack_chaser_closes_from_outside_range() {
    let mut game = Game::empty(3);
    let shooter = spawn_ordered(
        &mut game,
        PLAYER_TEAM,
        UnitKind::Infantry,
        Position::new(10, 10),
        Order::Idle,
    );
    let target = spawn_ordered(
        &mut game,
        1,
        UnitKind::Infantry,
        Position::new(22, 10),
        Order::Idle,
    );
    set_attack(&mut game, shooter, target);

    let range = attack_range(UnitKind::Infantry) as i64;
    let start = position_of(&game, shooter).distance_squared(position_of(&game, target));
    assert!(
        start > range * range,
        "the test must start outside firing range"
    );
    for _ in 0..20 {
        step_movement(&mut game);
    }
    let end = position_of(&game, shooter).distance_squared(position_of(&game, target));
    assert!(end < start, "the chaser did not close the distance");
    assert!(
        end <= range * range,
        "the chaser stopped outside firing range: {end}"
    );
}

#[test]
fn attack_chaser_follows_a_building_target() {
    let mut game = Game::empty(4);
    let shooter = spawn_ordered(
        &mut game,
        PLAYER_TEAM,
        UnitKind::Infantry,
        Position::new(10, 10),
        Order::Idle,
    );
    let building = game.spawn_building(BuildingKind::Hq, 1, 20, 10);
    set_attack(&mut game, shooter, building);

    let range = attack_range(UnitKind::Infantry) as i64;
    let start = position_of(&game, shooter).distance_squared(position_of(&game, building));
    assert!(start > range * range);
    for _ in 0..20 {
        step_movement(&mut game);
    }
    let end = position_of(&game, shooter).distance_squared(position_of(&game, building));
    assert!(end < start, "the chaser ignored the building target");
    assert!(
        end <= range * range,
        "the chaser stopped outside range: {end}"
    );
}

#[test]
fn direct_step_never_moves_away_from_the_target() {
    let mut game = Game::empty(5);
    spawn_ordered(
        &mut game,
        PLAYER_TEAM,
        UnitKind::Infantry,
        Position::new(11, 9),
        Order::Idle,
    );
    let blocker = game
        .ecs()
        .query::<(Entity, &Position)>()
        .iter()
        .find(|(_, position)| **position == Position::new(11, 9))
        .map(|(entity, _)| entity)
        .expect("the blocker is queryable");
    let pos = Position::new(10, 10);

    // Every strictly closer neighbour of (10, 10) toward (20, 10) is blocked:
    // a monotone step must hold instead of drifting sideways or backwards.
    let mut placement = Placement::new();
    for (x, y) in [(11, 9), (11, 10), (11, 11)] {
        assert!(placement.place_unit(blocker, Position::new(x, y)));
    }
    placement.begin_tick();
    let next = direct_step(pos, (20, 10), &mut placement);
    assert_eq!(next, pos, "a blocked step must not move away");

    // With the way open it takes the unique closest neighbour.
    let mut placement = Placement::new();
    placement.begin_tick();
    let next = direct_step(pos, (20, 10), &mut placement);
    assert_eq!(next, Position::new(11, 10));

    // A reserved (but unoccupied) closest tile is skipped in favour of the
    // next-best one; ties break on the sorted (distance, x, y) key.
    let mut placement = Placement::new();
    placement.begin_tick();
    assert!(placement.reserve(tile_index(11, 10)));
    let next = direct_step(pos, (20, 10), &mut placement);
    assert_eq!(next, Position::new(11, 9));

    // When even that is reserved and the remaining closer tiles are equal,
    // the deterministic tie-break still picks the same tile every time.
    let mut placement = Placement::new();
    placement.begin_tick();
    assert!(placement.reserve(tile_index(11, 10)));
    assert!(placement.reserve(tile_index(11, 9)));
    let next = direct_step(pos, (20, 10), &mut placement);
    assert_eq!(next, Position::new(11, 11));
}
