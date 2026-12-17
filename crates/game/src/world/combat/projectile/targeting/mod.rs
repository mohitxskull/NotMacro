//! Nearest-enemy selection, integer line of sight and integer square root.

use notmacro_engine::prelude::{Grid, Position, SpatialIndex};

use crate::world::map::{MAP_H, MAP_W};
use crate::world::scratch::{SpatialEntry, QUERY_CELL, SPATIAL_BLOCKS_H, SPATIAL_BLOCKS_W};
use crate::world::{StableId, Team, TEAM_COUNT};

/// The legacy 3x3-block query footprint used by the projectile sweep.
///
/// The historical broadphase queried a 3x3 block of 16-tile cells around a
/// position; the projectile sweep still intersects the segment's cell box with
/// it. Target acquisition no longer uses it: [`QueryRect::disc`] derives the
/// candidate bounds from the acquisition radius, so the result cannot depend
/// on which 16-tile block the shooter happens to stand in.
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
    /// The legacy footprint around `pos`, clamped to the map, in grid cells.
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

    /// The bounding box of the disc of `radius` tiles around `pos`, clamped to
    /// the map.
    ///
    /// This is the acquisition footprint: every tile within `radius` of `pos`
    /// is inside the box, independent of block alignment. The box may be empty
    /// (`min > max`) when `pos` lies far outside the map; [`Self::contains`] is
    /// then false everywhere.
    pub(super) fn disc(pos: Position, radius: i32) -> Self {
        let radius = radius.max(0);
        Self {
            min_cx: pos.x.saturating_sub(radius).max(0),
            max_cx: pos.x.saturating_add(radius).min(MAP_W - 1),
            min_cy: pos.y.saturating_sub(radius).max(0),
            max_cy: pos.y.saturating_add(radius).min(MAP_H - 1),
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

    /// The block range `(min_x, max_x, min_y, max_y)` covered.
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
    /// above the acquisition radius proves there is no candidate, and the value
    /// minus one bounds the first ring that can contain one.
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

/// One acquisition search: the running nearest candidate and the sight test.
struct Search<'a, F: Fn(i32, i32) -> bool> {
    pos: Position,
    team: Team,
    /// Squared acquisition radius.
    limit: i64,
    grid: &'a SpatialIndex<SpatialEntry>,
    /// Whether an in-bounds tile blocks line of sight.
    blocked: &'a F,
    best: Option<(i64, StableId)>,
}

impl<F: Fn(i32, i32) -> bool> Search<'_, F> {
    /// Folds one candidate entry into the running minimum.
    ///
    /// Ties on distance are broken by stable id, so the result never depends on
    /// the order the entries were visited in. A candidate with no line of sight
    /// is rejected without updating the bound: a farther visible enemy may
    /// still be the answer.
    fn consider(&mut self, entry: &SpatialEntry) {
        if entry.team == self.team {
            return;
        }
        let distance = self.pos.distance_squared(entry.pos);
        if distance > self.limit {
            return;
        }
        let candidate = (distance, entry.stable);
        // Only a candidate that could beat the running best needs the sight
        // test: entries arrive in ring order, so most are already too far.
        if self.best.is_some_and(|current| {
            candidate.0 > current.0 || (candidate.0 == current.0 && candidate.1 >= current.1)
        }) {
            return;
        }
        if !line_of_sight(self.pos, entry.pos, self.blocked) {
            return;
        }
        self.best = Some(candidate);
    }

    /// Visits one cell of the acquisition rings, keeping the running minimum.
    fn scan_cell(&mut self, geometry: Grid, cell_x: i32, cell_y: i32) {
        let bound = self.best.map_or(self.limit, |(distance, _)| distance);
        if geometry.cell_distance_sq((self.pos.x, self.pos.y), cell_x, cell_y) > bound {
            return;
        }
        let cell = geometry.cell_offset(cell_x, cell_y);
        for entry in self.grid.cell_contiguous(cell) {
            self.consider(entry);
        }
    }
}

/// The nearest visible enemy within `range` tiles of `pos`, if any.
///
/// Walks the broadphase grid ring by ring, from the query cell outward, inside
/// the radius disc's bounding box. A ring is skipped once its closest possible
/// point is farther than the best visible candidate found so far, so the scan
/// cost follows the distance to the nearest enemy rather than the total unit
/// density. Because every entry that could tie or beat the current best is
/// still visited, the result is exactly the minimum over the disc with the same
/// `(distance, stable id)` tie-break.
///
/// `blocked(x, y)` reports whether an in-bounds tile blocks line of sight;
/// there is no radar or team spotting, so a unit only targets what it can see.
pub(super) fn nearest_enemy(
    pos: Position,
    team: Team,
    grid: &SpatialIndex<SpatialEntry>,
    team_blocks: &[u32],
    range: i32,
    blocked: &impl Fn(i32, i32) -> bool,
) -> Option<StableId> {
    let geometry = grid.grid();
    let rect = QueryRect::disc(pos, range);

    // The per-team block counts are only a cheap early-out: Chebyshev distance
    // to the nearest enemy block is a lower bound on Euclidean distance to any
    // enemy in the rectangle, so an empty (or too distant) block neighbourhood
    // rejects the query in a few reads. The candidate set itself is the disc.
    let nearest_block = rect.nearest_enemy_block(team_blocks, pos, team)?;
    if nearest_block > range {
        return None;
    }

    let (cx, cy) = geometry.cell_coords(pos.x, pos.y);
    let max_ring = rect.max_ring(cx, cy);
    let mut search = Search {
        pos,
        team,
        limit: i64::from(range) * i64::from(range),
        grid,
        blocked,
        best: None,
    };
    // Skipping rings below `start_ring` is only sound when `pos` really lies
    // inside the cell `cell_coords` returned: that function clamps an
    // out-of-map origin into the grid, and then the block distance (measured
    // from the real position) is no longer a lower bound on the ring index
    // around the clamped cell. A negative origin would otherwise skip the ring
    // holding a nearby enemy. When the origin is outside its cell, scan from
    // ring 0; `scan_cell` still prunes by the true position-to-cell distance.
    let cell_size = geometry.cell_size();
    let origin_in_cell = pos.x >= cx * cell_size
        && pos.x < (cx + 1) * cell_size
        && pos.y >= cy * cell_size
        && pos.y < (cy + 1) * cell_size;
    let start_ring = if origin_in_cell {
        (nearest_block - 1).max(0) / cell_size
    } else {
        0
    };

    let (min_cx, max_cx) = (rect.min_cx, rect.max_cx);
    let (min_cy, max_cy) = (rect.min_cy, rect.max_cy);

    for ring in start_ring..=max_ring {
        // Any cell in this ring is at least `(ring - 1) * cell_size` away.
        let lower = ((ring - 1).max(0) * geometry.cell_size()) as i64;
        let bound = search.best.map_or(search.limit, |(distance, _)| distance);
        if lower * lower > bound {
            break;
        }
        if ring == 0 {
            search.scan_cell(geometry, cx, cy);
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
                search.scan_cell(geometry, cx + dx, edge_y);
            }
        }
        for edge_x in [cx - ring, cx + ring] {
            if edge_x < min_cx || edge_x > max_cx {
                continue;
            }
            let from = (-ring + 1).max(min_cy - cy);
            let to = (ring - 1).min(max_cy - cy);
            for dy in from..=to {
                search.scan_cell(geometry, edge_x, cy + dy);
            }
        }
    }

    search.best.map(|(_, stable)| stable)
}

/// Whether the straight segment between two tiles is clear of occluders.
///
/// Exact integer voxel traversal: the segment visits every cell it crosses, and
/// a crossing exactly through a corner steps diagonally (the segment touches
/// only that corner of the two skipped cells). Both endpoints are excluded, so
/// a unit standing in a thicket, or a building target on its own opaque tile,
/// is not blinded by itself. The endpoints are canonicalised first, so the
/// answer is symmetric: A sees B exactly when B sees A.
///
/// `blocked` must report whether an in-bounds tile blocks sight, matching
/// [`Game::blocks_sight`](crate::world::Game::blocks_sight): opaque terrain
/// plus building tiles. All arithmetic is integer.
pub(super) fn line_of_sight(
    from: Position,
    to: Position,
    blocked: &impl Fn(i32, i32) -> bool,
) -> bool {
    let (from, to) = if (from.x, from.y) <= (to.x, to.y) {
        (from, to)
    } else {
        (to, from)
    };
    let dx = i64::from(to.x) - i64::from(from.x);
    let dy = i64::from(to.y) - i64::from(from.y);
    let adx = dx.abs();
    let ady = dy.abs();
    let step_x = dx.signum() as i32;
    let step_y = dy.signum() as i32;
    let (mut x, mut y) = (from.x, from.y);
    // Steps taken so far on each axis. The next boundary crossing is at
    // `(steps + 1/2) / length`, so comparing `(2*nx+1)*ady` with
    // `(2*ny+1)*adx` orders the two crossings exactly.
    let (mut nx, mut ny) = (0i64, 0i64);
    while x != to.x || y != to.y {
        let cross_x = (2 * nx + 1) * ady;
        let cross_y = (2 * ny + 1) * adx;
        if cross_x < cross_y {
            nx += 1;
            x += step_x;
        } else if cross_y < cross_x {
            ny += 1;
            y += step_y;
        } else {
            nx += 1;
            ny += 1;
            x += step_x;
            y += step_y;
        }
        if (x != to.x || y != to.y) && blocked(x, y) {
            return false;
        }
    }
    true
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
