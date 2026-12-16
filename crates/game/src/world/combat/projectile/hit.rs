//! Projectile hit detection against the spatial broadphase.

use notmacro_engine::prelude::EntityHandle as Entity;

use crate::world::combat::projectile::targeting::QueryRect;
use crate::world::scratch::SpatialEntry;
use crate::world::{Projectile, StableId, Team};

use notmacro_engine::prelude::SpatialIndex;

/// Impact radius in 1/16 tile units.
const HIT_RADIUS_FX: i64 = 14;

/// Fixed-point units per world tile (`fx >> 4` is a world position).
const FX_PER_TILE: i32 = 16;

/// Folds one candidate entry into the running nearest-hit minimum.
///
/// The projectile's hot fields are passed by value so the loop does not reload
/// them through the struct reference for every entry.
///
/// Ties on squared distance are broken by [`StableId`], never by the runtime
/// entity handle: handles are reassigned when a save is restored, so they would
/// make the victim depend on the restore order.
#[inline]
fn consider_entry(
    entry: &SpatialEntry,
    fx: i32,
    fy: i32,
    team: Team,
    hit: &mut Option<(i64, StableId, Entity)>,
) {
    if entry.team == team {
        return;
    }
    let dx = entry.pos.x as i64 * 16 - i64::from(fx);
    // Per-axis rejection before squaring: |dx| > radius already proves the
    // squared distance is out of range (same result, two cheap compares).
    if dx.abs() > HIT_RADIUS_FX {
        return;
    }
    let dy = entry.pos.y as i64 * 16 - i64::from(fy);
    if dy.abs() > HIT_RADIUS_FX {
        return;
    }
    let dist_sq = dx * dx + dy * dy;
    if dist_sq <= HIT_RADIUS_FX * HIT_RADIUS_FX {
        let candidate = (dist_sq, entry.stable, entry.entity);
        if hit.is_none_or(|current| (candidate.0, candidate.1) < (current.0, current.1)) {
            *hit = Some(candidate);
        }
    }
}

/// The nearest enemy within the hit radius, scanning the cells that can hold
/// one, or `None`.
///
/// The returned tuple is `(squared distance, stable id, entity)`; the stable id
/// is the deterministic tie-break.
///
/// Only cells whose nearest point is within the hit radius need a visit. A
/// cell two Chebyshev rings out is at least one tile (`cell_size` world units)
/// away, which is already more than the sub-tile hit radius, so the 3x3 cell
/// neighbourhood around the projectile is sufficient for every cell size. The
/// legacy query rectangle is still honoured because it may clip the
/// neighbourhood at a block edge.
///
/// The projectile's own cell is scanned first (it is the most likely to hold a
/// close enemy and has lower bound zero); afterwards every cell whose nearest
/// point is farther than the best hit is skipped. The `(distance, stable id)`
/// tie-break is a total order, so visit order cannot change the result.
pub(super) fn nearest_hit(
    grid: &SpatialIndex<SpatialEntry>,
    rect: QueryRect,
    projectile: &Projectile,
) -> Option<(i64, StableId, Entity)> {
    let geometry = grid.grid();
    // The hit radius (14/16 tile) is smaller than one cell (at least one
    // tile), so only cells intersecting the radius box can pass the distance
    // test below. Deriving that box directly skips the seven dead cells of the
    // old fixed 3x3 scan; the remaining distance check keeps the result
    // exactly the same as scanning the full neighbourhood.
    let cell_size_fx = i64::from(geometry.cell_size()) * i64::from(FX_PER_TILE);
    let fx = i64::from(projectile.fx);
    let fy = i64::from(projectile.fy);
    // One division per axis: the radius box is at most one cell wider on each
    // side than the containing cell, decided from the sub-cell offset.
    let clamp = |value: i64| value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let quotient_x = fx.div_euclid(cell_size_fx);
    let quotient_y = fy.div_euclid(cell_size_fx);
    let offset_x = fx - quotient_x * cell_size_fx;
    let offset_y = fy - quotient_y * cell_size_fx;
    let own_cx = clamp(quotient_x);
    let own_cy = clamp(quotient_y);
    let min_cx = clamp(quotient_x - i64::from(u8::from(offset_x < HIT_RADIUS_FX)));
    let max_cx = clamp(quotient_x + i64::from(u8::from(offset_x + HIT_RADIUS_FX >= cell_size_fx)));
    let min_cy = clamp(quotient_y - i64::from(u8::from(offset_y < HIT_RADIUS_FX)));
    let max_cy = clamp(quotient_y + i64::from(u8::from(offset_y + HIT_RADIUS_FX >= cell_size_fx)));

    let mut hit: Option<(i64, StableId, Entity)> = None;
    // Own cell first: lower bound zero and the densest chance of a close hit,
    // which then prunes the rest.
    // `rect.contains` proved the cell is inside the grid, so the row-major
    // offset is the plain multiply (no clamping).
    let cell_index =
        |cell_x: i32, cell_y: i32| cell_y as usize * geometry.cells_w() as usize + cell_x as usize;
    let scan = |cell_x: i32, cell_y: i32, hit: &mut Option<(i64, StableId, Entity)>| {
        for entry in grid.cell_contiguous(cell_index(cell_x, cell_y)) {
            consider_entry(entry, projectile.fx, projectile.fy, projectile.team, hit);
        }
    };
    // Own cell first: lower bound zero and the densest chance of a close hit,
    // which then prunes the rest.
    if rect.contains(own_cx, own_cy) {
        scan(own_cx, own_cy, &mut hit);
    }
    for cell_y in min_cy..=max_cy {
        for cell_x in min_cx..=max_cx {
            if (cell_x == own_cx && cell_y == own_cy) || !rect.contains(cell_x, cell_y) {
                continue;
            }
            let bound = hit.map_or(HIT_RADIUS_FX * HIT_RADIUS_FX, |(distance, _, _)| distance);
            if geometry.cell_distance_fixed_sq(projectile.fx, projectile.fy, cell_x, cell_y) > bound
            {
                continue;
            }
            scan(cell_x, cell_y, &mut hit);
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
    ) -> Option<(i64, StableId, Entity)> {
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
                    consider_entry(
                        entry,
                        projectile.fx,
                        projectile.fy,
                        projectile.team,
                        &mut hit,
                    );
                }
            }
        }
        hit
    }

    #[test]
    fn equal_distances_tie_break_on_stable_id_not_entity_handle() {
        let mut ecs = Ecs::new();
        let geometry = Grid::new(MAP_W, MAP_H, 1).expect("map grid");
        let mut grid = SpatialIndex::new(geometry);
        // Handles are allocated in spawn order, so `first` has the lower
        // handle; give it the HIGHER stable id so the two orders disagree.
        let first = ecs.spawn(());
        let second = ecs.spawn(());
        let high = StableId::new(900);
        let low = StableId::new(100);
        for (entity, stable, pos) in [(first, high, (32, 32)), (second, low, (33, 33))] {
            grid.insert(
                pos,
                SpatialEntry {
                    entity,
                    stable,
                    pos: Position::new(pos.0, pos.1),
                    team: Team(1),
                },
            );
        }
        grid.finish();

        // Half a tile into the cell: both entries are exactly 8 fixed-point
        // units away on each axis, so the squared distance ties.
        let projectile = Projectile {
            damage: 1,
            team: Team(0),
            ttl: 1,
            target: StableId::new(0),
            fx: 32 * 16 + 8,
            fy: 32 * 16 + 8,
        };
        let rect = QueryRect::around(Position::new(32, 32));
        let hit = nearest_hit(&grid, rect, &projectile).expect("a hit");
        assert_eq!(
            (hit.1, hit.2),
            (low, second),
            "an exact-distance tie must pick the lower stable id, not the lower handle"
        );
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
