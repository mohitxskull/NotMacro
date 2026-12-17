//! One-tile stepping helpers shared by travel and chase movement.

use std::collections::BTreeMap;

use notmacro_engine::prelude::{Ecs, EntityHandle as Entity, Position};

use super::super::flowfield::FlowField;
use super::super::NEIGHBORS;
use super::formation::{chebyshev, reassign_slot, region_radius};
use super::{INFANTRY_STEP_EVERY, TANK_STEP_EVERY};
use crate::world::map::{in_bounds, tile_index};
use crate::world::placement::Placement;
use crate::world::scratch::TileStamps;
use crate::world::{MoveGoal, UnitKind, MOVE_GOAL_REASSIGN_ATTEMPTS};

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
    placement: &mut Placement,
) -> Position {
    let Some(field) = flows.get(&target) else {
        return direct_step(pos, target, placement);
    };
    // A corrupt position must never index the tile arrays.
    if !in_bounds(pos.x, pos.y) {
        return direct_step(pos, target, placement);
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
        if placement.try_claim(tile_index(nx, ny)) {
            return Position::new(nx, ny);
        }
    }
    if count == 0 {
        // The field has no improving neighbour at all: the tile is walled off
        // from the target. Approach greedily instead of freezing (monotone,
        // so this cannot oscillate).
        return direct_step(pos, target, placement);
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
    placement: &mut Placement,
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
        if placement.try_claim(tile_index(nx, ny)) {
            return Position::new(nx, ny);
        }
    }
    pos
}

/// One travel step for a unit that has not arrived yet.
///
/// Far from the region the unit follows the shared flow field toward the
/// centre exactly like a slotless order; near it, it steers directly to its own
/// slot (or to the centre when it has none).
fn travel_next(
    pos: Position,
    centre: (i32, i32),
    slot: Option<Position>,
    flows: &BTreeMap<(i32, i32), FlowField>,
    placement: &mut Placement,
) -> Position {
    if chebyshev(pos, centre) <= region_radius(slot, centre) {
        let target = slot.unwrap_or(Position::new(centre.0, centre.1));
        direct_step(pos, (target.x, target.y), placement)
    } else {
        flow_step(pos, centre, flows, placement)
    }
}

/// Shared per-step travel state: the destination region, the cached flow
/// fields and the slots already claimed this tick.
pub(super) struct TravelStep<'a> {
    pub(super) centre: (i32, i32),
    pub(super) flows: &'a BTreeMap<(i32, i32), FlowField>,
    pub(super) claimed: &'a mut TileStamps,
}

/// Steps one travelling unit and maintains its [`MoveGoal`] retry counter.
///
/// A blocked step increments `blocked`. Exactly at
/// [`MOVE_GOAL_REASSIGN_ATTEMPTS`] the slot is retried once against the free
/// tiles of the region; if none is left the counter keeps growing as the record
/// that the unit is waiting, and no further scan happens until a successful
/// step resets the counter (so a permanently enclosed unit does one scan per
/// blockage episode, not one per step attempt). `travel.claimed` holds every
/// slot targeted this tick; a successful reassignment adds its new slot to it.
/// Any successful step resets the counter. Returns the next tile (equal to
/// `pos` when blocked).
pub(super) fn step_travel(
    ecs: &mut Ecs,
    placement: &mut Placement,
    travel: &mut TravelStep<'_>,
    entity: Entity,
    pos: Position,
    mut goal: MoveGoal,
) -> Position {
    let next = travel_next(pos, travel.centre, goal.slot, travel.flows, placement);
    let mut changed = false;
    if next == pos {
        goal.blocked = goal.blocked.saturating_add(1);
        changed = true;
        // Reassignment can only help if the unit can leave its tile at all;
        // otherwise the counter saturates as the record that it is boxed in.
        if goal.blocked == MOVE_GOAL_REASSIGN_ATTEMPTS && can_leave(placement, pos) {
            if let Some(slot) = reassign_slot(placement, travel.centre, pos, goal, travel.claimed) {
                goal.slot = Some(slot);
                goal.blocked = 0;
                travel.claimed.insert(tile_index(slot.x, slot.y));
            }
        }
    } else if goal.blocked != 0 {
        goal.blocked = 0;
        changed = true;
    }
    if changed {
        if let Ok(mut current) = ecs.get_mut::<MoveGoal>(entity) {
            *current = goal;
        }
    }
    next
}

/// Whether any neighbour of `pos` is free for this unit to enter.
fn can_leave(placement: &Placement, pos: Position) -> bool {
    NEIGHBORS
        .iter()
        .any(|(dx, dy, _)| placement.is_free_for_unit(pos.x + dx, pos.y + dy))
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
