//! Projectile hit detection against the spatial broadphase.

use notmacro_engine::prelude::EntityHandle as Entity;

use crate::world::combat::projectile::targeting::QueryRect;
use crate::world::scratch::SpatialEntry;
use crate::world::Projectile;

use notmacro_engine::prelude::SpatialIndex;

/// Impact radius in 1/16 tile units.
const HIT_RADIUS_FX: i64 = 14;

/// Fixed-point units per world tile (`fx >> 4` is a world position).
const FX_PER_TILE: i32 = 16;

/// Folds one candidate entry into the running nearest-hit minimum.
fn consider_entry(entry: &SpatialEntry, projectile: &Projectile, hit: &mut Option<(i64, Entity)>) {
    if entry.team == projectile.team {
        return;
    }
    let dx = entry.pos.x as i64 * 16 - projectile.fx as i64;
    // Per-axis rejection before squaring: |dx| > radius already proves the
    // squared distance is out of range (same result, two cheap compares).
    if dx.abs() > HIT_RADIUS_FX {
        return;
    }
    let dy = entry.pos.y as i64 * 16 - projectile.fy as i64;
    if dy.abs() > HIT_RADIUS_FX {
        return;
    }
    let dist_sq = dx * dx + dy * dy;
    if dist_sq <= HIT_RADIUS_FX * HIT_RADIUS_FX {
        let candidate = (dist_sq, entry.entity);
        if hit.is_none_or(|current| candidate < current) {
            *hit = Some(candidate);
        }
    }
}

/// The nearest enemy within the hit radius, scanning the cells that can hold
/// one, or `None`.
///
/// Only cells whose nearest point is within the hit radius need a visit. A
/// cell two Chebyshev rings out is at least one tile (`cell_size` world units)
/// away, which is already more than the sub-tile hit radius, so the 3x3 cell
/// neighbourhood around the projectile is sufficient for every cell size. The
/// legacy query rectangle is still honoured because it may clip the
/// neighbourhood at a block edge.
///
/// Cells are visited nearest-first by their lower-bound distance. Once a hit
/// is found, every remaining cell whose nearest point is farther is skipped,
/// so the scan usually touches one cell instead of nine. The `(distance,
/// stable id)` tie-break is a total order, so visit order cannot change the
/// result.
pub(super) fn nearest_hit(
    grid: &SpatialIndex<SpatialEntry>,
    rect: QueryRect,
    projectile: &Projectile,
) -> Option<(i64, Entity)> {
    let geometry = grid.grid();
    // The hit radius (14/16 tile) is smaller than one cell (at least one
    // tile), so only cells intersecting the radius box can pass the distance
    // test below. Deriving that box directly skips the seven dead cells of the
    // old fixed 3x3 scan; the remaining distance check keeps the result
    // exactly the same as scanning the full neighbourhood.
    let cell_size_fx = i64::from(geometry.cell_size()) * i64::from(FX_PER_TILE);
    let fx = i64::from(projectile.fx);
    let fy = i64::from(projectile.fy);
    let cell_of = |value: i64| {
        value
            .div_euclid(cell_size_fx)
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    };
    let min_cx = cell_of(fx - HIT_RADIUS_FX);
    let max_cx = cell_of(fx + HIT_RADIUS_FX);
    let min_cy = cell_of(fy - HIT_RADIUS_FX);
    let max_cy = cell_of(fy + HIT_RADIUS_FX);

    // The radius box spans at most 3x3 cells (radius < one tile).
    let mut candidates = [(0i64, 0i32, 0i32); 9];
    let mut count = 0usize;
    for cell_y in min_cy..=max_cy {
        for cell_x in min_cx..=max_cx {
            if !rect.contains(cell_x, cell_y) {
                continue;
            }
            let lower =
                geometry.cell_distance_fixed_sq(projectile.fx, projectile.fy, cell_x, cell_y);
            if lower > HIT_RADIUS_FX * HIT_RADIUS_FX {
                continue;
            }
            candidates[count] = (lower, cell_x, cell_y);
            count += 1;
        }
    }
    // Deterministic nearest-first order (distance, then cell coordinates).
    candidates[..count].sort_unstable_by_key(|&(lower, cell_x, cell_y)| (lower, cell_x, cell_y));

    let mut hit: Option<(i64, Entity)> = None;
    for &(lower, cell_x, cell_y) in &candidates[..count] {
        let bound = hit.map_or(HIT_RADIUS_FX * HIT_RADIUS_FX, |(distance, _)| distance);
        if lower > bound {
            break;
        }
        for entry in grid.cell(geometry.cell_offset(cell_x, cell_y)) {
            consider_entry(entry, projectile, &mut hit);
        }
    }
    hit
}

#[cfg(test)]
mod tests {
    use super::*;
    use notmacro_engine::prelude::{Ecs, Grid, Position, SpatialIndex};

    use crate::world::map::{MAP_H, MAP_W};
    use crate::world::scratch::{SpatialEntry, QUERY_CELL};
    use crate::world::{StableId, Team};

    /// Reference: scan every cell of the legacy rectangle, no distance prune.
    fn brute_force(
        rect: &QueryRect,
        grid: &SpatialIndex<SpatialEntry>,
        projectile: &Projectile,
    ) -> Option<(i64, Entity)> {
        let mut hit = None;
        let px = projectile.fx >> 4;
        let py = projectile.fy >> 4;
        let span = 2 * QUERY_CELL;
        for cy in (py - span).max(0)..=(py + span).min(MAP_H - 1) {
            for cx in (px - span).max(0)..=(px + span).min(MAP_W - 1) {
                if !rect.contains(cx, cy) {
                    continue;
                }
                for entry in grid.cell(grid.grid().cell_offset(cx, cy)) {
                    consider_entry(entry, projectile, &mut hit);
                }
            }
        }
        hit
    }

    #[test]
    fn neighbourhood_search_matches_a_full_rect_scan() {
        let mut ecs = Ecs::new();
        let geometry = Grid::new(MAP_W, MAP_H, 1).expect("map grid");
        let mut grid = SpatialIndex::new(geometry);
        let mut state = 0x1234_5678_9ABC_DEF0u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let mut points = Vec::new();
        for id in 0..1_200u64 {
            let x = (next() % 200) as i32 + 28;
            let y = (next() % 200) as i32 + 28;
            let entity = ecs.spawn(());
            grid.insert(
                (x, y),
                SpatialEntry {
                    entity,
                    stable: StableId::new(id),
                    pos: Position::new(x, y),
                    team: Team((id % 2) as u8),
                },
            );
            points.push((x, y));
        }
        // Stack extra entries on one tile to exercise the (distance, id) tie-break.
        for _ in 0..8 {
            let (x, y) = points[0];
            let entity = ecs.spawn(());
            grid.insert(
                (x, y),
                SpatialEntry {
                    entity,
                    stable: StableId::new(next()),
                    pos: Position::new(x, y),
                    team: Team(1),
                },
            );
        }
        grid.finish();

        let mut hits = 0usize;
        for _ in 0..300 {
            let (x, y) = points[(next() % points.len() as u64) as usize];
            // Stay within half a tile so most queries actually hit.
            let fx = x * 16 + (next() % 17) as i32 - 8;
            let fy = y * 16 + (next() % 17) as i32 - 8;
            for team in [Team(0), Team(1)] {
                let projectile = Projectile {
                    damage: 1,
                    team,
                    ttl: 1,
                    target: StableId::new(0),
                    fx,
                    fy,
                };
                let rect = QueryRect::around(Position::new(fx >> 4, fy >> 4));
                let fast = nearest_hit(&grid, rect, &projectile);
                assert_eq!(
                    fast,
                    brute_force(&rect, &grid, &projectile),
                    "diverged at ({fx}, {fy}) for team {}",
                    team.0
                );
                hits += usize::from(fast.is_some());
            }
        }
        assert!(hits > 100, "the test barely exercised hits: {hits}");
    }
}
