mod los;

use super::*;
use crate::world::scratch::{block_index, SpatialEntry, SPATIAL_BLOCKS};
use notmacro_engine::prelude::{Ecs, Grid};

/// Acquisition radii: firing-range sized up to the old 24-tile sight.
const RANGES: [i32; 4] = [7, 12, 13, 24];

/// No tile blocks sight.
fn never(_: i32, _: i32) -> bool {
    false
}

#[test]
fn query_rect_is_the_legacy_3x3_block() {
    let rect = QueryRect::around(Position::new(40, 40));
    // 40 is in 16-tile cell 2, so the block spans tiles 16..=63.
    assert!(rect.contains(16, 16));
    assert!(rect.contains(63, 63));
    assert!(!rect.contains(15, 40));
    assert!(!rect.contains(64, 40));
}

#[test]
fn disc_query_derives_bounds_from_the_radius() {
    let rect = QueryRect::disc(Position::new(40, 40), 10);
    assert_eq!(rect.bounds(), (30, 30, 50, 50));

    // The legacy rectangle at x=15 stopped at 31, excluding a 17-tile target;
    // the disc is alignment independent and includes it.
    let at_edge = QueryRect::disc(Position::new(15, 15), 24);
    assert_eq!(at_edge.bounds(), (0, 0, 39, 39));
    assert!(at_edge.contains(32, 15));
    let next_block = QueryRect::disc(Position::new(16, 16), 24);
    assert!(next_block.contains(33, 16));

    // Clamped to the map, and empty for a position far outside it.
    assert_eq!(
        QueryRect::disc(Position::new(2, 2), 10).bounds(),
        (0, 0, 12, 12)
    );
    let outside = QueryRect::disc(Position::new(1000, 1000), 10);
    assert!(outside.bounds().0 > outside.bounds().2);
}

#[test]
fn integer_sqrt_is_the_exact_floor() {
    // Exhaustive small range plus the boundaries around large squares:
    // the optimised version must stay bit-identical to floor(sqrt).
    for value in 0..10_000i64 {
        let root = integer_sqrt(value);
        assert!(root * root <= value, "{value}");
        assert!((root + 1) * (root + 1) > value, "{value}");
    }
    for base in [1i64, 2, 4096, 3_037_000_499, i32::MAX as i64] {
        for delta in [-1i64, 0, 1] {
            let Some(value) = base.checked_mul(base).and_then(|sq| sq.checked_add(delta)) else {
                continue;
            };
            if value < 0 {
                continue;
            }
            let root = integer_sqrt(value);
            assert!(root * root <= value, "{value}");
            assert!(
                (root + 1)
                    .checked_mul(root + 1)
                    .is_none_or(|next| next > value),
                "{value}"
            );
        }
    }
}

#[test]
fn integer_sqrt_handles_huge_inputs() {
    assert_eq!(integer_sqrt(0), 0);
    assert_eq!(integer_sqrt(1), 1);
    assert_eq!(integer_sqrt(99), 9);

    // Near `i64::MAX`: the old `(x + 1) / 2` seed overflowed here.
    let huge = i64::MAX;
    let root = integer_sqrt(huge);
    assert_eq!(root, 3_037_000_499);
    assert!((root as i128).pow(2) <= huge as i128);
    assert!((root as i128 + 1).pow(2) > huge as i128);
}

/// Brute-force reference: scan the whole map for the nearest visible enemy
/// within `range`, with the same `(distance, stable id)` tie-break.
fn brute_force(
    pos: Position,
    team: Team,
    grid: &SpatialIndex<SpatialEntry>,
    range: i32,
) -> Option<StableId> {
    let geometry = grid.grid();
    let limit = i64::from(range) * i64::from(range);
    let mut best: Option<(i64, StableId)> = None;
    for cy in 0..geometry.cells_h() {
        for cx in 0..geometry.cells_w() {
            for entry in grid.cell(geometry.cell_offset(cx, cy)) {
                if entry.team == team {
                    continue;
                }
                let distance = pos.distance_squared(entry.pos);
                if distance > limit {
                    continue;
                }
                let candidate = (distance, entry.stable);
                if best.is_none_or(|current| {
                    candidate.0 < current.0 || (candidate.0 == current.0 && candidate.1 < current.1)
                }) {
                    best = Some(candidate);
                }
            }
        }
    }
    best.map(|(_, stable)| stable)
}

/// Builds a clustered grid of `count` entries and checks every query point
/// against the brute-force reference for every acquisition radius.
fn assert_matches_brute_force(count: u64) {
    let mut ecs = Ecs::new();
    let entity = ecs.spawn(());

    let mut grid = SpatialIndex::new(Grid::new(MAP_W, MAP_H, 1).expect("map fits a spatial grid"));
    let mut team_blocks = vec![0u32; SPATIAL_BLOCKS * TEAM_COUNT];
    let mut state = 0x1234_5678_9ABC_DEF0u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for id in 0..count {
        // Cluster around the middle so cells hold several entries.
        let x = 80 + (next() % 96) as i32;
        let y = 80 + (next() % 96) as i32;
        let team = Team((id % 2) as u8);
        grid.insert(
            (x, y),
            SpatialEntry {
                entity,
                stable: StableId::new(id),
                pos: Position::new(x, y),
                team,
            },
        );
        team_blocks[block_index(x, y) * TEAM_COUNT + team.0 as usize] += 1;
    }
    grid.finish();

    // Every block offset: the candidate set must not depend on where the
    // shooter sits inside its 16-tile block.
    for oy in 0..16 {
        for ox in 0..16 {
            let pos = Position::new(64 + ox, 64 + oy);
            for range in RANGES {
                for team in [Team(0), Team(1)] {
                    assert_eq!(
                        nearest_enemy(pos, team, &grid, &team_blocks, range, &never),
                        brute_force(pos, team, &grid, range),
                        "search diverged at ({}, {}) for team {} at range {range} ({count} entries)",
                        pos.x,
                        pos.y,
                        team.0
                    );
                }
            }
        }
    }

    for y in (70..200).step_by(7) {
        for x in (70..200).step_by(9) {
            let pos = Position::new(x, y);
            for range in RANGES {
                for team in [Team(0), Team(1)] {
                    assert_eq!(
                        nearest_enemy(pos, team, &grid, &team_blocks, range, &never),
                        brute_force(pos, team, &grid, range),
                        "search diverged at ({x}, {y}) for team {} at range {range} ({count} entries)",
                        team.0
                    );
                }
            }
        }
    }

    // The rectangle clamps at the map edges, and an out-of-map query point
    // is clamped into the grid: cover both against the reference.
    for pos in [
        Position::new(0, 0),
        Position::new(MAP_W - 1, 0),
        Position::new(0, MAP_H - 1),
        Position::new(MAP_W - 1, MAP_H - 1),
        Position::new(-10, -10),
        Position::new(MAP_W + 10, MAP_H + 10),
    ] {
        for range in RANGES {
            for team in [Team(0), Team(1)] {
                assert_eq!(
                    nearest_enemy(pos, team, &grid, &team_blocks, range, &never),
                    brute_force(pos, team, &grid, range),
                    "search diverged at the edge ({}, {}) for team {} at range {range}",
                    pos.x,
                    pos.y,
                    team.0
                );
            }
        }
    }
}

#[test]
fn sparse_search_matches_brute_force() {
    // Few occupied cells: the block-indexed traversal is selected.
    assert_matches_brute_force(400);
}

#[test]
fn dense_search_matches_brute_force() {
    // Many occupied cells: the distance-pruned ring traversal is selected.
    assert_matches_brute_force(8_000);
}

#[test]
fn every_block_offset_includes_the_same_disc() {
    let mut ecs = Ecs::new();
    let entity = ecs.spawn(());
    let mut grid = SpatialIndex::new(Grid::new(MAP_W, MAP_H, 1).expect("map grid"));
    let mut team_blocks = vec![0u32; SPATIAL_BLOCKS * TEAM_COUNT];

    // Eight directions whose squared distance is at most 12^2.
    let inside = [
        (12, 0),
        (0, 12),
        (-12, 0),
        (0, -12),
        (8, 8),
        (-8, -8),
        (8, -8),
        (-8, 8),
    ];
    for oy in 0..16 {
        for ox in 0..16 {
            let pos = Position::new(64 + ox, 64 + oy);
            grid.clear();
            team_blocks.fill(0);
            for (id, (dx, dy)) in inside.iter().copied().enumerate() {
                let at = Position::new(pos.x + dx, pos.y + dy);
                let team = Team(1);
                grid.insert(
                    (at.x, at.y),
                    SpatialEntry {
                        entity,
                        stable: StableId::new(id as u64),
                        pos: at,
                        team,
                    },
                );
                team_blocks[block_index(at.x, at.y) * TEAM_COUNT + team.0 as usize] += 1;
            }
            grid.finish();
            let got = nearest_enemy(pos, Team(0), &grid, &team_blocks, 12, &never);
            assert_eq!(got, brute_force(pos, Team(0), &grid, 12), "({ox}, {oy})");
            assert!(
                got.is_some(),
                "a candidate inside the disc was excluded at ({ox}, {oy})"
            );

            // The boundary is inclusive, one tile past it is not: a lone
            // enemy at exactly 13 tiles must never be acquired at range 12,
            // whatever the block alignment.
            grid.clear();
            team_blocks.fill(0);
            let at = Position::new(pos.x + 13, pos.y);
            grid.insert(
                (at.x, at.y),
                SpatialEntry {
                    entity,
                    stable: StableId::new(0),
                    pos: at,
                    team: Team(1),
                },
            );
            team_blocks[block_index(at.x, at.y) * TEAM_COUNT + 1] += 1;
            grid.finish();
            assert_eq!(
                nearest_enemy(pos, Team(0), &grid, &team_blocks, 12, &never),
                None,
                "a candidate outside the disc was included at ({ox}, {oy})"
            );
        }
    }
}

#[test]
fn a_negative_origin_still_scans_ring_zero() {
    // The origin clamps to cell (0, 0) but block distance is measured from the
    // real (negative) position: ring skipping must not use it against the cell.
    let mut ecs = Ecs::new();
    let entity = ecs.spawn(());
    let mut grid = SpatialIndex::new(Grid::new(MAP_W, MAP_H, 1).expect("map grid"));
    let at = Position::new(0, 0);
    grid.insert(
        (at.x, at.y),
        SpatialEntry {
            entity,
            stable: StableId::new(1),
            pos: at,
            team: Team(1),
        },
    );
    grid.finish();
    let mut team_blocks = vec![0u32; SPATIAL_BLOCKS * TEAM_COUNT];
    team_blocks[block_index(at.x, at.y) * TEAM_COUNT + 1] += 1;

    let pos = Position::new(-10, -10);
    assert_eq!(
        nearest_enemy(pos, Team(0), &grid, &team_blocks, 24, &never),
        Some(StableId::new(1)),
        "an enemy in the ring-0 cell must be found from a negative origin"
    );
}

#[test]
fn line_of_sight_stops_behind_an_occluder() {
    let wall = |x: i32, y: i32| (x, y) == (5, 0);
    assert!(!line_of_sight(
        Position::new(0, 0),
        Position::new(10, 0),
        &wall
    ));
    // A target on the occluder's own tile is not blinded by itself.
    assert!(line_of_sight(
        Position::new(0, 0),
        Position::new(5, 0),
        &wall
    ));
    // A clear direction is unaffected.
    assert!(line_of_sight(
        Position::new(0, 0),
        Position::new(0, 10),
        &wall
    ));
}

#[test]
fn line_of_sight_is_symmetric() {
    let walls = |x: i32, y: i32| (x * 7 + y * 13).rem_euclid(11) == 0;
    for y0 in -3..=3 {
        for x0 in -3..=3 {
            for y1 in -6..=6 {
                for x1 in -6..=6 {
                    let a = Position::new(x0, y0);
                    let b = Position::new(x1, y1);
                    assert_eq!(
                        line_of_sight(a, b, &walls),
                        line_of_sight(b, a, &walls),
                        "{a:?} {b:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn acquisition_skips_a_candidate_behind_an_occluder() {
    let mut ecs = Ecs::new();
    let entity = ecs.spawn(());
    let mut grid = SpatialIndex::new(Grid::new(MAP_W, MAP_H, 1).expect("map grid"));
    let pos = Position::new(10, 10);
    let at = Position::new(17, 10);
    grid.insert(
        (at.x, at.y),
        SpatialEntry {
            entity,
            stable: StableId::new(1),
            pos: at,
            team: Team(1),
        },
    );
    grid.finish();
    let mut team_blocks = vec![0u32; SPATIAL_BLOCKS * TEAM_COUNT];
    team_blocks[block_index(at.x, at.y) * TEAM_COUNT + 1] += 1;

    let wall = |x: i32, y: i32| (x, y) == (13, 10);
    assert_eq!(
        nearest_enemy(pos, Team(0), &grid, &team_blocks, 12, &wall),
        None
    );
    assert_eq!(
        nearest_enemy(pos, Team(0), &grid, &team_blocks, 12, &never),
        Some(StableId::new(1))
    );
}
