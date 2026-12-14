//! Nearest-enemy selection and integer square root.

use notmacro_engine::prelude::Position;

use crate::world::scratch::{
    cell_distance_sq, for_each_cell_in_ring, QueryRect, Scratch, SpatialEntry, SpatialGrid,
    SPATIAL_CELL,
};
use crate::world::{StableId, Team};

/// Folds one candidate entry into the running minimum.
///
/// Ties on distance are broken by stable id, so the result never depends on the
/// order the entries were visited in.
fn consider_entry(
    entry: &SpatialEntry,
    pos: Position,
    team: Team,
    limit: i64,
    best: &mut Option<(i64, StableId)>,
) {
    if entry.team == team {
        return;
    }
    let distance = pos.distance_squared(entry.pos);
    if distance > limit {
        return;
    }
    let candidate = (distance, entry.stable);
    if best.is_none_or(|current| {
        candidate.0 < current.0 || (candidate.0 == current.0 && candidate.1 < current.1)
    }) {
        *best = Some(candidate);
    }
}

/// The nearest enemy within `range` tiles of `pos`, if any.
///
/// Walks the broadphase grid ring by ring, from the query cell outward, inside
/// the same query rectangle the historical 3x3 block scan covered. A ring is
/// skipped once its closest possible point is farther than the best candidate
/// found so far, so the scan cost follows the distance to the nearest enemy
/// rather than the total unit density. Because every entry that could tie or
/// beat the current best is still visited, the result is exactly the minimum
/// over the same candidates with the same `(distance, stable id)` tie-break.
pub(super) fn nearest_enemy(
    pos: Position,
    team: Team,
    grid: &SpatialGrid,
    range: i32,
) -> Option<StableId> {
    let limit = range as i64 * range as i64;
    let rect = QueryRect::around(pos);
    let (cx, cy) = Scratch::cell_coords(pos.x, pos.y);
    let max_ring = rect.max_ring(cx, cy);
    let grid_w = crate::world::scratch::GRID_W as usize;
    let mut best: Option<(i64, StableId)> = None;

    // Per-cell body shared by both traversal strategies below. `best` is passed
    // in so the closure never borrows it, and both strategies see exactly the
    // same candidate set: in the rectangle, within `limit`, and not excluded by
    // the current best distance (a cell farther than the best cannot hold a
    // closer entry, and an equal-distance entry could not win the tie-break).
    let consider = |cell: usize, best: &mut Option<(i64, StableId)>| {
        let cell_x = (cell % grid_w) as i32;
        let cell_y = (cell / grid_w) as i32;
        if !rect.contains(cell_x, cell_y) {
            return;
        }
        let bound = best.map_or(limit, |(distance, _)| distance);
        if cell_distance_sq(pos, cell_x, cell_y) > bound {
            return;
        }
        for entry in grid.bucket(cell) {
            consider_entry(entry, pos, team, limit, best);
        }
    };

    // At low density the query rectangle is almost all empty cells, so reading
    // the entries grouped by block is far cheaper than walking every fine cell
    // by ring. At high density the ring walk wins because it prunes by distance.
    let ring_cells = (2 * max_ring + 1) as usize * (2 * max_ring + 1) as usize;
    if grid.occupied().len() * 2 < ring_cells {
        let (bx0, bx1, by0, by1) = rect.block_range();
        for by in by0..=by1 {
            for bx in bx0..=bx1 {
                for entry in grid.block(bx, by) {
                    consider_entry(entry, pos, team, limit, &mut best);
                }
            }
        }
    } else {
        for ring in 0..=max_ring {
            // Any cell in this ring is at least `(ring - 1) * SPATIAL_CELL` away.
            let lower = ((ring - 1).max(0) * SPATIAL_CELL) as i64;
            let bound = best.map_or(limit, |(distance, _)| distance);
            if lower * lower > bound {
                break;
            }
            for_each_cell_in_ring(cx, cy, ring, |cell| consider(cell, &mut best));
        }
    }

    best.map(|(_, stable)| stable)
}

/// Integer square root (floor) via Newton's method. No floating point.
pub(super) fn integer_sqrt(value: i64) -> i64 {
    if value <= 0 {
        return 0;
    }
    // Work in `u64`: `x + value / x` can exceed `i64::MAX` for inputs near
    // `i64::MAX` (reachable from crafted save data), which overflowed the old
    // `(x + 1) / 2` seed in debug builds. The result is at most `u32::MAX`.
    let value = value as u64;
    let mut x = value;
    let mut y = x / 2 + 1;
    while y < x {
        x = y;
        y = (x + value / x) / 2;
    }
    x as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::map::{MAP_H, MAP_W};
    use crate::world::scratch::{SpatialEntry, SpatialGrid, GRID_CELLS};
    use notmacro_engine::prelude::Ecs;

    const RANGE: i32 = 24;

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
    fn brute_force(pos: Position, team: Team, grid: &SpatialGrid) -> Option<StableId> {
        let rect = QueryRect::around(pos);
        let limit = (RANGE * RANGE) as i64;
        let mut best: Option<(i64, StableId)> = None;
        for cy in 0..(MAP_H / SPATIAL_CELL) {
            for cx in 0..(MAP_W / SPATIAL_CELL) {
                if !rect.contains(cx, cy) {
                    continue;
                }
                for entry in grid.bucket(Scratch::cell_index(cx * SPATIAL_CELL, cy * SPATIAL_CELL))
                {
                    if entry.team == team {
                        continue;
                    }
                    let distance = pos.distance_squared(entry.pos);
                    if distance > limit {
                        continue;
                    }
                    let candidate = (distance, entry.stable);
                    if best.is_none_or(|current| {
                        candidate.0 < current.0
                            || (candidate.0 == current.0 && candidate.1 < current.1)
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

        let mut grid = SpatialGrid::new(GRID_CELLS);
        let mut state = 0x1234_5678_9ABC_DEF0u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        grid.clear();
        for id in 0..count {
            // Cluster around the middle so cells hold several entries.
            let x = 80 + (next() % 96) as i32;
            let y = 80 + (next() % 96) as i32;
            grid.push(
                Scratch::cell_index(x, y),
                SpatialEntry {
                    entity,
                    stable: StableId::new(id),
                    pos: Position::new(x, y),
                    team: Team((id % 2) as u8),
                },
            );
        }
        grid.finish();

        for y in (70..200).step_by(7) {
            for x in (70..200).step_by(9) {
                let pos = Position::new(x, y);
                for team in [Team(0), Team(1)] {
                    assert_eq!(
                        nearest_enemy(pos, team, &grid, RANGE),
                        brute_force(pos, team, &grid),
                        "search diverged at ({x}, {y}) for team {} ({count} entries)",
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
}
