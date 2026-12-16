use super::*;
use crate::world::scratch::{block_index, SpatialEntry, SPATIAL_BLOCKS};
use notmacro_engine::prelude::{Ecs, Grid};

const RANGE: i32 = 24;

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

/// Brute-force reference: scan the whole legacy query block.
fn brute_force(pos: Position, team: Team, grid: &SpatialIndex<SpatialEntry>) -> Option<StableId> {
    let rect = QueryRect::around(pos);
    let geometry = grid.grid();
    let limit = (RANGE * RANGE) as i64;
    let mut best: Option<(i64, StableId)> = None;
    for cy in 0..geometry.cells_h() {
        for cx in 0..geometry.cells_w() {
            if !rect.contains(cx, cy) {
                continue;
            }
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
/// against the brute-force reference.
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

    for y in (70..200).step_by(7) {
        for x in (70..200).step_by(9) {
            let pos = Position::new(x, y);
            for team in [Team(0), Team(1)] {
                assert_eq!(
                    nearest_enemy(pos, team, &grid, &team_blocks, RANGE),
                    brute_force(pos, team, &grid),
                    "search diverged at ({x}, {y}) for team {} ({count} entries)",
                    team.0
                );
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
        for team in [Team(0), Team(1)] {
            assert_eq!(
                nearest_enemy(pos, team, &grid, &team_blocks, RANGE),
                brute_force(pos, team, &grid),
                "search diverged at the edge ({}, {}) for team {} ({count} entries)",
                pos.x,
                pos.y,
                team.0
            );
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
