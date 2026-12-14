use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};

use super::*;
use crate::world::pathfinding::NEIGHBORS;

fn grid(width: i32, height: i32, blocked: &[(i32, i32)]) -> ComponentGraph {
    let len = (width * height) as usize;
    let mut passable = vec![true; len];
    for &(x, y) in blocked {
        if x >= 0 && y >= 0 && x < width && y < height {
            passable[(y * width + x) as usize] = false;
        }
    }
    let costs = vec![1u32; len];
    ComponentGraph::build(width, height, &passable, &costs)
}

fn wall(width: i32, height: i32) -> Vec<(i32, i32)> {
    let x = width / 2;
    (0..height).map(|y| (x, y)).collect()
}

fn pseudo_mask(width: i32, height: i32, seed: u64) -> Vec<(i32, i32)> {
    let mut state = seed;
    let mut blocked = Vec::new();
    for y in 0..height {
        for x in 0..width {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            if (state >> 33).is_multiple_of(5) {
                blocked.push((x, y));
            }
        }
    }
    blocked
}

fn reachable(graph: &ComponentGraph, start: (i32, i32), goal: (i32, i32)) -> bool {
    if !graph.is_passable(start.0, start.1) || !graph.is_passable(goal.0, goal.1) {
        return false;
    }
    let from = graph.index(start.0, start.1);
    let to = graph.index(goal.0, goal.1);
    let mut seen = vec![false; graph.passable.len()];
    let mut queue = VecDeque::new();
    seen[from] = true;
    queue.push_back(from);
    while let Some(index) = queue.pop_front() {
        if index == to {
            return true;
        }
        let (x, y) = graph.coords(index);
        for (dx, dy, _) in NEIGHBORS {
            let nx = x + dx;
            let ny = y + dy;
            if !graph.in_bounds(nx, ny) {
                continue;
            }
            let next = graph.index(nx, ny);
            if graph.passable[next] && !seen[next] {
                seen[next] = true;
                queue.push_back(next);
            }
        }
    }
    false
}

fn assert_valid_path(graph: &ComponentGraph, start: (i32, i32), goal: (i32, i32)) {
    let path = graph
        .find_path(start, goal)
        .expect("connected pair has a path");
    assert_eq!(path[0], start);
    assert_eq!(*path.last().unwrap(), goal);
    for window in path.windows(2) {
        let dx = (window[1].0 - window[0].0).abs();
        let dy = (window[1].1 - window[0].1).abs();
        assert!(
            dx <= 1 && dy <= 1 && dx + dy > 0,
            "non-adjacent step {window:?}"
        );
        assert!(graph.is_passable(window[1].0, window[1].1));
    }
}

#[test]
fn open_terrain_is_a_single_component() {
    let graph = grid(16, 16, &[]);
    assert_eq!(graph.component_count(), 1);
    assert_eq!(graph.component_center(0), (0, 0));
    assert!(graph.find_path((0, 0), (15, 15)).is_some());
    assert_valid_path(&graph, (0, 0), (15, 15));
}

#[test]
fn wall_splits_components_and_blocks_paths() {
    let graph = grid(24, 24, &wall(24, 24));
    assert_eq!(graph.component_count(), 2);
    assert!(graph.find_path((0, 0), (23, 23)).is_none());
    assert!(graph.find_path((0, 0), (11, 23)).is_some());
    assert!(graph.find_path((13, 0), (23, 23)).is_some());
}

#[test]
fn blocked_endpoints_have_no_path() {
    let graph = grid(8, 8, &[(3, 3)]);
    assert!(graph.find_path((3, 3), (5, 5)).is_none());
    assert!(graph.find_path((0, 0), (3, 3)).is_none());
    assert!(graph.find_path((-1, 0), (5, 5)).is_none());
    assert!(graph.find_path((0, 0), (99, 5)).is_none());
}

#[test]
fn path_is_deterministic() {
    let graph = grid(32, 32, &pseudo_mask(32, 32, 7));
    let first = graph.find_path((0, 0), (31, 31));
    let second = graph.find_path((0, 0), (31, 31));
    assert_eq!(first, second);
}

#[test]
fn hierarchy_reaches_its_cap() {
    let graph = grid(256, 256, &[]);
    // 8, 64, 512 -> three aggregated levels, the last one a single block.
    assert_eq!(graph.level_count(), 3);
    assert_eq!(graph.node_count(2), 1);
}

#[test]
fn hierarchical_reachability_matches_brute_force() {
    let scenarios = [
        (24, 24, Vec::new()),
        (24, 24, wall(24, 24)),
        (24, 24, pseudo_mask(24, 24, 7)),
        (20, 20, pseudo_mask(20, 20, 99)),
        (32, 32, pseudo_mask(32, 32, 12345)),
    ];
    for (width, height, blocked) in scenarios {
        let graph = grid(width, height, &blocked);
        for sy in (0..height).step_by(5) {
            for sx in (0..width).step_by(5) {
                for gy in (0..height).step_by(7) {
                    for gx in (0..width).step_by(7) {
                        let start = (sx, sy);
                        let goal = (gx, gy);
                        let expected = reachable(&graph, start, goal);
                        let found = graph.find_path(start, goal);
                        assert_eq!(
                            found.is_some(),
                            expected,
                            "{width}x{height} {start:?} -> {goal:?} blocked={}",
                            blocked.len()
                        );
                        if found.is_some() && start != goal {
                            assert_valid_path(&graph, start, goal);
                        }
                    }
                }
            }
        }
    }
}

/// Plain full-clear Dijkstra over tiles, the reference for the stamped A*.
fn reference_dist(graph: &ComponentGraph, start: (i32, i32)) -> Vec<u32> {
    let mut dist = vec![u32::MAX; graph.passable.len()];
    let from = graph.index(start.0, start.1);
    dist[from] = 0;
    let mut open: BinaryHeap<Reverse<(u32, usize)>> = BinaryHeap::new();
    open.push(Reverse((0, from)));
    while let Some(Reverse((cost, index))) = open.pop() {
        if cost > dist[index] {
            continue;
        }
        let (x, y) = graph.coords(index);
        for (dx, dy, step) in NEIGHBORS {
            let nx = x + dx;
            let ny = y + dy;
            if !graph.in_bounds(nx, ny) {
                continue;
            }
            let next = graph.index(nx, ny);
            if !graph.passable[next] {
                continue;
            }
            let next_cost = cost.saturating_add(step * graph.move_cost[next]);
            if next_cost < dist[next] {
                dist[next] = next_cost;
                open.push(Reverse((next_cost, next)));
            }
        }
    }
    dist
}

fn path_cost(graph: &ComponentGraph, path: &[(i32, i32)]) -> u32 {
    let mut total = 0u32;
    for pair in path.windows(2) {
        let dx = (pair[1].0 - pair[0].0).abs();
        let dy = (pair[1].1 - pair[0].1).abs();
        let step = if dx == 1 && dy == 1 { 14 } else { 10 };
        total += step * graph.move_cost[graph.index(pair[1].0, pair[1].1)];
    }
    total
}

#[test]
fn stamped_tile_search_matches_reference_dijkstra() {
    let scenarios = [
        (24, 24, Vec::new()),
        (24, 24, wall(24, 24)),
        (32, 32, pseudo_mask(32, 32, 12345)),
    ];
    for (width, height, blocked) in scenarios {
        let graph = grid(width, height, &blocked);
        for sy in (0..height).step_by(5) {
            for sx in (0..width).step_by(5) {
                let start = (sx, sy);
                let reference = reference_dist(&graph, start);
                for gy in (0..height).step_by(7) {
                    for gx in (0..width).step_by(7) {
                        let goal = (gx, gy);
                        let expected = reference[graph.index(gx, gy)];
                        if !graph.is_passable(start.0, start.1)
                            || !graph.is_passable(goal.0, goal.1)
                        {
                            assert!(graph.find_path_unconstrained(start, goal).is_none());
                            continue;
                        }
                        match graph.find_path_unconstrained(start, goal) {
                            Some(path) => {
                                assert_eq!(path[0], start);
                                assert_eq!(*path.last().unwrap(), goal);
                                assert_eq!(
                                    path_cost(&graph, &path),
                                    expected,
                                    "{width}x{height} {start:?} -> {goal:?}"
                                );
                            }
                            None => assert_eq!(expected, u32::MAX),
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn stamped_queries_match_fresh_graphs() {
    let blocked = pseudo_mask(32, 32, 12345);
    let graph = grid(32, 32, &blocked);
    let queries = [
        ((0, 0), (31, 31)),
        ((5, 9), (20, 3)),
        ((31, 0), (0, 31)),
        ((12, 12), (12, 12)),
        ((3, 4), (30, 2)),
    ];
    // Repeated rounds exercise stale entries from earlier generations.
    for _round in 0..3 {
        for &(start, goal) in &queries {
            let fresh = grid(32, 32, &blocked);
            assert_eq!(
                graph.find_path(start, goal),
                fresh.find_path(start, goal),
                "reused buffers changed {start:?} -> {goal:?}"
            );
        }
    }
}

#[test]
fn search_generation_wraparound_clears_stamps_once() {
    let graph = grid(16, 16, &[]);
    graph.search.borrow_mut().search_id = u32::MAX;
    let path = graph.find_path((0, 0), (15, 15)).expect("connected");
    assert_eq!(path[0], (0, 0));
    assert_eq!(*path.last().unwrap(), (15, 15));
    assert_eq!(graph.search.borrow().search_id, 1, "wrap resumes at 1");
    // The next query continues from generation 2 without another clear.
    assert!(graph.find_path((0, 0), (15, 15)).is_some());
    assert_eq!(graph.search.borrow().search_id, 2);
}
