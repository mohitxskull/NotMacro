//! One-tile stepping helpers shared by travel and chase movement.

use std::collections::BTreeMap;

use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::Position;

use super::super::flowfield::FlowField;
use super::super::NEIGHBORS;
use super::{INFANTRY_STEP_EVERY, TANK_STEP_EVERY};
use crate::world::map::{in_bounds, tile_index};
use crate::world::scratch::TileStamps;
use crate::world::UnitKind;

/// Picks the lowest-distance unoccupied neighbour from the cached field.
///
/// The flow cache is bounded, so the field for this target may be missing (more
/// distinct destinations than cache slots this tick) or may not reach this tile
/// (walled off). In both cases fall back to a monotone greedy step instead of
/// silently freezing the unit.
pub(super) fn flow_step(
    pos: Position,
    target: (i32, i32),
    flows: &BTreeMap<(i32, i32), FlowField>,
    occupancy: &[Option<Entity>],
    reserved: &mut TileStamps,
) -> Position {
    let Some(field) = flows.get(&target) else {
        return direct_step(pos, target, occupancy, reserved);
    };
    // A corrupt position must never index the tile arrays.
    if !in_bounds(pos.x, pos.y) {
        return direct_step(pos, target, occupancy, reserved);
    }
    let here_dist = field.dist_at(tile_index(pos.x, pos.y));
    // At most 8 neighbours: fixed storage, no per-step `Vec`.
    let mut candidates = [(0u32, 0i32, 0i32); 8];
    let mut count = 0;
    for (dx, dy, _) in NEIGHBORS {
        let nx = pos.x + dx;
        let ny = pos.y + dy;
        if !in_bounds(nx, ny) {
            continue;
        }
        let dist = field.dist_at(tile_index(nx, ny));
        if dist < here_dist {
            candidates[count] = (dist, nx, ny);
            count += 1;
        }
    }
    insertion_sort(&mut candidates[..count]);
    for &(_, nx, ny) in &candidates[..count] {
        let index = tile_index(nx, ny);
        if occupancy[index].is_none() && reserved.insert(index) {
            return Position::new(nx, ny);
        }
    }
    if count == 0 {
        // The field has no improving neighbour at all: the tile is walled off
        // from the target. Approach greedily instead of freezing (monotone,
        // so this cannot oscillate).
        return direct_step(pos, target, occupancy, reserved);
    }
    // Improving neighbours exist but are taken: wait rather than drift.
    pos
}

/// Direct greedy step used when chasing an attack target or as the fallback
/// for a move target without a usable flow field.
///
/// Only strictly closer neighbours are candidates, so a unit can never step
/// away from its target and oscillate between equally distant tiles.
pub(crate) fn direct_step(
    pos: Position,
    target: (i32, i32),
    occupancy: &[Option<Entity>],
    reserved: &mut TileStamps,
) -> Position {
    let here_x = pos.x as i64 - target.0 as i64;
    let here_y = pos.y as i64 - target.1 as i64;
    let here = here_x
        .saturating_mul(here_x)
        .saturating_add(here_y.saturating_mul(here_y));
    let mut candidates = [(0i64, 0i32, 0i32); 8];
    let mut count = 0;
    for (dx, dy, _) in NEIGHBORS {
        let nx = pos.x + dx;
        let ny = pos.y + dy;
        if !in_bounds(nx, ny) {
            continue;
        }
        let px = nx as i64 - target.0 as i64;
        let py = ny as i64 - target.1 as i64;
        let distance = px.saturating_mul(px).saturating_add(py.saturating_mul(py));
        if distance < here {
            candidates[count] = (distance, nx, ny);
            count += 1;
        }
    }
    insertion_sort(&mut candidates[..count]);
    for &(_, nx, ny) in &candidates[..count] {
        let index = tile_index(nx, ny);
        if occupancy[index].is_none() && reserved.insert(index) {
            return Position::new(nx, ny);
        }
    }
    pos
}

/// In-place insertion sort for the tiny fixed candidate arrays.
///
/// Matches `slice::sort_unstable`'s ascending order; keys are unique so the
/// choice of stable vs unstable sort cannot change the result.
fn insertion_sort<T: Ord>(items: &mut [T]) {
    for i in 1..items.len() {
        let mut j = i;
        while j > 0 && items[j] < items[j - 1] {
            items.swap(j, j - 1);
            j -= 1;
        }
    }
}

pub(super) fn step_period(kind: UnitKind) -> u64 {
    match kind {
        UnitKind::Infantry => INFANTRY_STEP_EVERY,
        UnitKind::Tank => TANK_STEP_EVERY,
    }
}
