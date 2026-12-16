//! Nearest-enemy selection and integer square root.

use notmacro_engine::prelude::{Grid, Position, SpatialIndex};

use crate::world::map::{MAP_H, MAP_W};
use crate::world::scratch::{SpatialEntry, QUERY_CELL, SPATIAL_BLOCKS_H, SPATIAL_BLOCKS_W};
use crate::world::{StableId, Team, TEAM_COUNT};

/// The legacy 3x3-block query footprint that defines combat behaviour.
///
/// The historical broadphase queried a 3x3 block of 16-tile cells around a
/// position; the spatial index is finer now, but every consumer must consider
/// exactly the entries in that rectangle for the simulation to stay identical.
///
/// Bounds are in tiles. Consumers compare them against grid cell coordinates,
/// which assumes one-tile cells (the game's broadphase grid); with coarser
/// cells the comparison can only include extra cells, never exclude one.
#[derive(Clone, Copy, Debug)]
pub(super) struct QueryRect {
    min_cx: i32,
    max_cx: i32,
    min_cy: i32,
    max_cy: i32,
}

impl QueryRect {
    /// The footprint around `pos`, clamped to the map, in grid cells.
    pub(super) fn around(pos: Position) -> Self {
        let bx = pos.x.div_euclid(QUERY_CELL).clamp(0, SPATIAL_BLOCKS_W - 1) * QUERY_CELL;
        let by = pos.y.div_euclid(QUERY_CELL).clamp(0, SPATIAL_BLOCKS_H - 1) * QUERY_CELL;
        Self {
            min_cx: (bx - QUERY_CELL).max(0),
            max_cx: (bx + 2 * QUERY_CELL - 1).min(MAP_W - 1),
            min_cy: (by - QUERY_CELL).max(0),
            max_cy: (by + 2 * QUERY_CELL - 1).min(MAP_H - 1),
        }
    }

    /// Whether cell `(cx, cy)` is inside the footprint.
    pub(super) fn contains(&self, cx: i32, cy: i32) -> bool {
        cx >= self.min_cx && cx <= self.max_cx && cy >= self.min_cy && cy <= self.max_cy
    }

    /// The largest ring around `(cx, cy)` that can still intersect the rect.
    pub(super) fn max_ring(&self, cx: i32, cy: i32) -> i32 {
        (cx - self.min_cx)
            .max(self.max_cx - cx)
            .max(cy - self.min_cy)
            .max(self.max_cy - cy)
    }

    /// The legacy block range `(min_x, max_x, min_y, max_y)` covered.
    fn block_range(&self) -> (i32, i32, i32, i32) {
        (
            self.min_cx / QUERY_CELL,
            self.max_cx / QUERY_CELL,
            self.min_cy / QUERY_CELL,
            self.max_cy / QUERY_CELL,
        )
    }

    /// Chebyshev distance from `pos` to the nearest block (inside this
    /// rectangle) holding an enemy, or `None` when the rectangle has none.
    ///
    /// Chebyshev distance is a lower bound on Euclidean distance, so a value
    /// above the sight range proves there is no candidate, and the value minus
    /// one bounds the first ring that can contain one.
    fn nearest_enemy_block(&self, team_blocks: &[u32], pos: Position, team: Team) -> Option<i32> {
        let (bx0, bx1, by0, by1) = self.block_range();
        let mut best: Option<i32> = None;
        for by in by0..=by1 {
            for bx in bx0..=bx1 {
                let base = (by as usize * SPATIAL_BLOCKS_W as usize + bx as usize) * TEAM_COUNT;
                let has_enemy = (0..TEAM_COUNT)
                    .any(|other| other != team.0 as usize && team_blocks[base + other] > 0);
                if !has_enemy {
                    continue;
                }
                let left = bx * QUERY_CELL;
                let top = by * QUERY_CELL;
                let dx = axis_distance(pos.x, left, left + QUERY_CELL - 1);
                let dy = axis_distance(pos.y, top, top + QUERY_CELL - 1);
                let distance = dx.max(dy);
                best = Some(best.map_or(distance, |current: i32| current.min(distance)));
            }
        }
        best
    }
}

/// Distance from `value` to the inclusive interval `[lo, hi]`.
///
/// Computed in `i64` so extreme positions cannot overflow, then saturated back
/// to `i32` (only absurd coordinates reach the saturation, and a saturated
/// distance still compares as "far").
fn axis_distance(value: i32, lo: i32, hi: i32) -> i32 {
    let value = i64::from(value);
    let (lo, hi) = (i64::from(lo), i64::from(hi));
    let distance = if value < lo {
        lo - value
    } else if value > hi {
        value - hi
    } else {
        0
    };
    distance.min(i64::from(i32::MAX)) as i32
}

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
    grid: &SpatialIndex<SpatialEntry>,
    team_blocks: &[u32],
    range: i32,
) -> Option<StableId> {
    let limit = range as i64 * range as i64;
    let geometry = grid.grid();
    let rect = QueryRect::around(pos);

    // Chebyshev distance to the nearest enemy block is a lower bound on
    // Euclidean distance to any enemy in the rectangle. It rejects the common
    // "nothing in range yet" query in nine block reads, and skips the rings
    // that provably cannot hold an enemy.
    let nearest_block = rect.nearest_enemy_block(team_blocks, pos, team)?;
    if nearest_block > range {
        return None;
    }

    let (cx, cy) = geometry.cell_coords(pos.x, pos.y);
    let max_ring = rect.max_ring(cx, cy);
    let mut best: Option<(i64, StableId)> = None;
    let start_ring = (nearest_block - 1).max(0) / geometry.cell_size();

    let (min_cx, max_cx) = (rect.min_cx, rect.max_cx);
    let (min_cy, max_cy) = (rect.min_cy, rect.max_cy);

    for ring in start_ring..=max_ring {
        // Any cell in this ring is at least `(ring - 1) * cell_size` away.
        let lower = ((ring - 1).max(0) * geometry.cell_size()) as i64;
        let bound = best.map_or(limit, |(distance, _)| distance);
        if lower * lower > bound {
            break;
        }
        if ring == 0 {
            scan_cell(geometry, grid, pos, team, limit, cx, cy, &mut best);
            continue;
        }
        // Walk the ring in coordinates: no per-cell `cell_xy` divisions, and
        // the spans are clamped to the query rectangle up front.
        for edge_y in [cy - ring, cy + ring] {
            if edge_y < min_cy || edge_y > max_cy {
                continue;
            }
            let from = (-ring).max(min_cx - cx);
            let to = ring.min(max_cx - cx);
            for dx in from..=to {
                scan_cell(geometry, grid, pos, team, limit, cx + dx, edge_y, &mut best);
            }
        }
        for edge_x in [cx - ring, cx + ring] {
            if edge_x < min_cx || edge_x > max_cx {
                continue;
            }
            let from = (-ring + 1).max(min_cy - cy);
            let to = (ring - 1).min(max_cy - cy);
            for dy in from..=to {
                scan_cell(geometry, grid, pos, team, limit, edge_x, cy + dy, &mut best);
            }
        }
    }

    best.map(|(_, stable)| stable)
}

/// Visits one cell of the acquisition ring, keeping the running minimum.
#[allow(clippy::too_many_arguments)]
fn scan_cell(
    geometry: Grid,
    grid: &SpatialIndex<SpatialEntry>,
    pos: Position,
    team: Team,
    limit: i64,
    cell_x: i32,
    cell_y: i32,
    best: &mut Option<(i64, StableId)>,
) {
    let bound = best.map_or(limit, |(distance, _)| distance);
    if geometry.cell_distance_sq((pos.x, pos.y), cell_x, cell_y) > bound {
        return;
    }
    let cell = geometry.cell_offset(cell_x, cell_y);
    for entry in grid.cell_contiguous(cell) {
        consider_entry(entry, pos, team, limit, best);
    }
}

/// Integer square root (floor). No floating point.
///
/// `u64::isqrt` is the exact floor square root, so this is bit-for-bit the
/// same value the hand-written Newton loop produced - but it uses the
/// standard library's tuned implementation instead of ~12 integer divisions
/// per projectile per tick.
pub(super) fn integer_sqrt(value: i64) -> i64 {
    if value <= 0 {
        return 0;
    }
    (value as u64).isqrt() as i64
}

#[cfg(test)]
mod tests {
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
                let Some(value) = base.checked_mul(base).and_then(|sq| sq.checked_add(delta))
                else {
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
    fn brute_force(
        pos: Position,
        team: Team,
        grid: &SpatialIndex<SpatialEntry>,
    ) -> Option<StableId> {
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

        let mut grid =
            SpatialIndex::new(Grid::new(MAP_W, MAP_H, 1).expect("map fits a spatial grid"));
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
}
