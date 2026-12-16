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

    /// Inclusive cell bounds `(min_x, min_y, max_x, max_y)`.
    pub(super) fn bounds(&self) -> (i32, i32, i32, i32) {
        (self.min_cx, self.min_cy, self.max_cx, self.max_cy)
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
mod tests;
