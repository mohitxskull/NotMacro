//! Projectile hit detection against the spatial broadphase.

use notmacro_engine::prelude::EntityHandle as Entity;

use crate::world::combat::projectile::targeting::QueryRect;
use crate::world::scratch::SpatialEntry;
use crate::world::{StableId, Team};

use notmacro_engine::prelude::SpatialIndex;

/// Impact radius in 1/16 tile units.
const HIT_RADIUS_FX: i64 = 14;

/// Fixed-point units per world tile (`fx >> 4` is a world position).
const FX_PER_TILE: i32 = 16;

/// Folds one candidate entry into the running nearest swept hit.
///
/// `from` is the segment start, `(vx, vy)` the segment vector and `len2` its
/// squared length. A candidate is at distance `d` from the segment when the
/// squared distance is at most `HIT_RADIUS_FX^2`; the returned key is that
/// squared distance scaled by `len2` (or by 1 for a zero-length segment), so
/// every candidate of one call is directly comparable and no division is
/// needed:
///
/// - before the start: `|p|^2 * len2`
/// - after the end: `|p - v|^2 * len2`
/// - inside: `cross(p, v)^2`, which equals `distance^2 * len2`
///
/// Ties are broken by [`StableId`], never by the runtime entity handle:
/// handles are reassigned when a save is restored, so they would make the
/// victim depend on the restore order.
#[inline]
fn consider_swept_entry(
    entry: &SpatialEntry,
    from: (i32, i32),
    vx: i64,
    vy: i64,
    len2: i64,
    team: Team,
    hit: &mut Option<(i128, StableId, Entity)>,
) {
    if entry.team == team {
        return;
    }
    // i128: a Position is any i32, so the offsets and their products can
    // exceed i64 when squared and scaled by len2.
    let px = i128::from(entry.pos.x) * 16 - i128::from(from.0);
    let py = i128::from(entry.pos.y) * 16 - i128::from(from.1);
    let vx = i128::from(vx);
    let vy = i128::from(vy);
    let denom = i128::from(len2.max(1));
    let dot = px * vx + py * vy;
    let key = if dot <= 0 {
        (px * px + py * py) * denom
    } else if dot >= i128::from(len2) {
        let qx = px - vx;
        let qy = py - vy;
        (qx * qx + qy * qy) * denom
    } else {
        let cross = px * vy - py * vx;
        cross * cross
    };
    let limit = i128::from(HIT_RADIUS_FX * HIT_RADIUS_FX) * denom;
    if key <= limit {
        let candidate = (key, entry.stable, entry.entity);
        if hit.is_none_or(|current| (candidate.0, candidate.1) < (current.0, current.1)) {
            *hit = Some(candidate);
        }
    }
}

/// The nearest enemy within the hit radius of the segment `from`-`to`, or
/// `None`.
///
/// The projectile moves several tiles per tick while the hit radius is a
/// fraction of one, so testing only the endpoint would tunnel through anything
/// between two ticks. The whole step is tested instead: for every candidate
/// cell of the segment's bounding box (expanded by the radius and clamped to
/// the legacy query rectangle) each entry's exact point-to-segment distance is
/// compared.
///
/// The returned tuple is `(scaled squared distance, stable id, entity)`; the
/// stable id is the deterministic tie-break.
pub(super) fn nearest_swept_hit(
    grid: &SpatialIndex<SpatialEntry>,
    rect: QueryRect,
    from: (i32, i32),
    to: (i32, i32),
    team: Team,
) -> Option<(i128, StableId, Entity)> {
    let geometry = grid.grid();
    let cell_size_fx = i64::from(geometry.cell_size()) * i64::from(FX_PER_TILE);
    let (min_fx, max_fx) = (
        i64::from(from.0.min(to.0)) - HIT_RADIUS_FX,
        i64::from(from.0.max(to.0)) + HIT_RADIUS_FX,
    );
    let (min_fy, max_fy) = (
        i64::from(from.1.min(to.1)) - HIT_RADIUS_FX,
        i64::from(from.1.max(to.1)) + HIT_RADIUS_FX,
    );
    let clamp = |value: i64| value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let min_cx = clamp(min_fx.div_euclid(cell_size_fx));
    let max_cx = clamp(max_fx.div_euclid(cell_size_fx));
    let min_cy = clamp(min_fy.div_euclid(cell_size_fx));
    let max_cy = clamp(max_fy.div_euclid(cell_size_fx));

    let vx = i64::from(to.0) - i64::from(from.0);
    let vy = i64::from(to.1) - i64::from(from.1);
    let len2 = vx * vx + vy * vy;

    let mut hit: Option<(i128, StableId, Entity)> = None;
    // `rect.contains` proves the cell is inside the grid, so the row-major
    // offset is the plain multiply (no clamping).
    let cell_index =
        |cell_x: i32, cell_y: i32| cell_y as usize * geometry.cells_w() as usize + cell_x as usize;
    for cell_y in min_cy..=max_cy {
        for cell_x in min_cx..=max_cx {
            if !rect.contains(cell_x, cell_y) {
                continue;
            }
            for entry in grid.cell_contiguous(cell_index(cell_x, cell_y)) {
                consider_swept_entry(entry, from, vx, vy, len2, team, &mut hit);
            }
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

    /// Reference: scan every cell of the legacy rectangle, no cell pruning.
    fn brute_force(
        rect: &QueryRect,
        grid: &SpatialIndex<SpatialEntry>,
        from: (i32, i32),
        to: (i32, i32),
        team: Team,
    ) -> Option<(i128, StableId, Entity)> {
        let mut hit = None;
        let vx = i64::from(to.0) - i64::from(from.0);
        let vy = i64::from(to.1) - i64::from(from.1);
        let len2 = vx * vx + vy * vy;
        let span = 2 * QUERY_CELL;
        let min_x = (from.0.min(to.0) >> 4) - span;
        let max_x = (from.0.max(to.0) >> 4) + span;
        let min_y = (from.1.min(to.1) >> 4) - span;
        let max_y = (from.1.max(to.1) >> 4) + span;
        for cy in min_y.max(0)..=max_y.min(MAP_H - 1) {
            for cx in min_x.max(0)..=max_x.min(MAP_W - 1) {
                if !rect.contains(cx, cy) {
                    continue;
                }
                for entry in grid.cell(grid.grid().cell_offset(cx, cy)) {
                    consider_swept_entry(entry, from, vx, vy, len2, team, &mut hit);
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
        let at = (32 * 16 + 8, 32 * 16 + 8);
        let rect = QueryRect::around(Position::new(32, 32));
        let hit = nearest_swept_hit(&grid, rect, at, at, Team(0)).expect("a hit");
        assert_eq!(
            (hit.1, hit.2),
            (low, second),
            "an exact-distance tie must pick the lower stable id, not the lower handle"
        );
    }

    #[test]
    fn swept_hit_catches_a_bystander_between_the_endpoints() {
        let mut ecs = Ecs::new();
        let geometry = Grid::new(MAP_W, MAP_H, 1).expect("map grid");
        let mut grid = SpatialIndex::new(geometry);
        let entity = ecs.spawn(());
        let bystander = (62, 32);
        grid.insert(
            bystander,
            SpatialEntry {
                entity,
                stable: StableId::new(7),
                pos: Position::new(bystander.0, bystander.1),
                team: Team(1),
            },
        );
        grid.finish();

        // A 4-tile step along y = 32.5 tiles: the entry at tile x=62 is 32 fx
        // from each endpoint (the old endpoint-only test missed it) but only 8
        // fx from the segment.
        let from = (60 * 16, 520);
        let to = (64 * 16, 520);
        let rect = QueryRect::around(Position::new(to.0 >> 4, to.1 >> 4));
        let hit = nearest_swept_hit(&grid, rect, from, to, Team(0))
            .expect("the bystander is on the path");
        assert_eq!((hit.1, hit.2), (StableId::new(7), entity));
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
            let from = (fx, fy);
            let to = (
                fx + (next() % 129) as i32 - 64,
                fy + (next() % 129) as i32 - 64,
            );
            for team in [Team(0), Team(1)] {
                let rect = QueryRect::around(Position::new(to.0 >> 4, to.1 >> 4));
                let fast = nearest_swept_hit(&grid, rect, from, to, team);
                assert_eq!(
                    fast,
                    brute_force(&rect, &grid, from, to, team),
                    "diverged on {from:?} -> {to:?} for team {}",
                    team.0
                );
                hits += usize::from(fast.is_some());
            }
        }
        assert!(hits > 100, "the test barely exercised hits: {hits}");
    }
}
