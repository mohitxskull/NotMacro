use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::flowfield::{FLOW_CACHE_LIMIT, INF_DIST};
use super::movement::{write_components_batched, write_components_single};
use super::*;
use crate::world::map::{in_bounds, tile_index, TileKind, MAP_H, MAP_W};
use crate::world::scratch::StampedTable;
use crate::world::{Game, Order, StableId};
use notmacro_engine::prelude::{Ecs, Position, Velocity};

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
fn batched_write_back_matches_per_decision_writes() {
    let mut single = Ecs::new();
    let mut batched = Ecs::new();
    let mut decisions = Vec::new();
    let mut outcomes = StampedTable::new();
    outcomes.begin();

    for index in 0..1_000u64 {
        let old = Position::new(index as i32, 5);
        let new = Position::new(index as i32 + 1, 6);
        let order = if index % 3 == 0 {
            Some(Order::Idle)
        } else {
            None
        };
        let stable = StableId::new(index);
        let start = Order::MoveTo { x: 9, y: 9 };
        let entity = single.spawn((stable, old, Velocity::default(), start));
        batched.spawn((stable, old, Velocity::default(), start));
        decisions.push((entity, old, new, order));
        outcomes.insert(index as usize, (old, new, order));
    }

    write_components_single(&mut single, &decisions);
    write_components_batched(&mut batched, &outcomes);

    fn dump(ecs: &mut Ecs) -> Vec<(u64, Position, Velocity, Order)> {
        let mut rows: Vec<_> = ecs
            .query::<(&StableId, &Position, &Velocity, &Order)>()
            .iter()
            .map(|(stable, pos, vel, order)| (stable.get(), *pos, *vel, *order))
            .collect();
        rows.sort_unstable_by_key(|row| row.0);
        rows
    }
    assert_eq!(dump(&mut single), dump(&mut batched));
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
