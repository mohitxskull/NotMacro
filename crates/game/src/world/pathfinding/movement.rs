//! Move orders, occupancy and the per-tick movement system.

use std::collections::BTreeMap;

use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::{Position, Velocity};

use super::flowfield::FlowField;
use super::NEIGHBORS;
use crate::world::combat::attack_range;
use crate::world::map::{in_bounds, tile_index, MAP_H, MAP_W};
use crate::world::scratch::TileStamps;
use crate::world::units::PLAYER_TEAM;
use crate::world::{Building, Game, Order, Selected, StableId, Team, UnitKind};

const INFANTRY_STEP_EVERY: u64 = 2;
const TANK_STEP_EVERY: u64 = 3;

/// Orders farther than this (in tiles, Chebyshev) consult the hierarchical
/// component graph before a flow field is built.
const LONG_RANGE_TILES: i32 = 32;

impl Game {
    /// Orders every currently selected player unit to move to `(x, y)`.
    ///
    /// A cached Dijkstra flow field is built for the destination so hundreds
    /// of units share one path computation. Returns the number ordered.
    pub fn issue_move(&mut self, x: i32, y: i32) -> usize {
        let target = (x.clamp(0, MAP_W - 1), y.clamp(0, MAP_H - 1));

        let mut ordered: Vec<(StableId, Entity, Position)> = self
            .ecs
            .query::<(Entity, &StableId, &Selected, &Team, &UnitKind, &Position)>()
            .iter()
            .filter(|(_, _, selected, team, _, _)| selected.0 && team.0 == PLAYER_TEAM)
            .map(|(entity, stable, _, _, _, position)| (*stable, entity, *position))
            .collect();
        ordered.sort_by_key(|(stable, _, _)| *stable);
        if ordered.is_empty() {
            return 0;
        }

        // Long-range orders consult the hierarchical component graph first.
        // It answers reachability in O(1) from the level-0 component ids, so a
        // hopeless order never pays for a full flow field. Short and chased
        // targets keep the plain flow-field path.
        let origin = ordered[0].2;
        let distance = (origin.x - target.0).abs().max((origin.y - target.1).abs());
        if distance > LONG_RANGE_TILES && self.find_path((origin.x, origin.y), target).is_none() {
            return 0;
        }

        self.ensure_flow(target);
        for (_, entity, _) in ordered.iter().copied() {
            if let Ok(mut order) = self.ecs.get_mut::<Order>(entity) {
                *order = Order::MoveTo {
                    x: target.0,
                    y: target.1,
                };
            }
        }
        ordered.len()
    }

    pub(crate) fn build_occupancy(&mut self) {
        let Self { ecs, scratch, .. } = self;
        scratch.occupancy.fill(None);
        scratch.entity_positions.clear();
        scratch.entity_positions.extend(
            ecs.query::<(Entity, &StableId, &Position, &UnitKind)>()
                .iter()
                .map(|(entity, stable, pos, _)| (*stable, entity, *pos)),
        );
        scratch
            .entity_positions
            .sort_unstable_by_key(|(stable, _, _)| *stable);
        for index in 0..scratch.entity_positions.len() {
            let (_, entity, pos) = scratch.entity_positions[index];
            if in_bounds(pos.x, pos.y) {
                scratch.occupancy[tile_index(pos.x, pos.y)] = Some(entity);
            }
        }
    }

    pub(crate) fn movement_system(&mut self) {
        let tick = self.sim.tick;

        // Snapshot movement-relevant components in ascending entity order and
        // collect the flow-field destinations needed this tick.
        {
            let Self { ecs, scratch, .. } = self;
            scratch.move_snapshot.clear();
            scratch.flow_targets.clear();
            // Collect destinations in the same pass that copies the snapshot:
            // the post-sort scan re-read the whole 300k-entry vector only to
            // filter MoveTo orders.
            for (entity, stable, pos, order, kind) in ecs
                .query::<(Entity, &StableId, &Position, &Order, &UnitKind)>()
                .iter()
            {
                if let Order::MoveTo { x, y } = *order {
                    scratch.flow_targets.push((x, y));
                }
                scratch
                    .move_snapshot
                    .push((entity, *stable, *pos, *order, *kind));
            }
            scratch
                .move_snapshot
                .sort_unstable_by_key(|(_, stable, _, _, _)| *stable);
            scratch.flow_targets.sort_unstable();
            scratch.flow_targets.dedup();
        }

        // `ensure_flow` needs `&mut self`, so move the target list out while
        // building fields and put it back afterwards.
        let targets = std::mem::take(&mut self.scratch.flow_targets);
        for &target in &targets {
            self.ensure_flow(target);
        }
        self.scratch.flow_targets = targets;

        // Positions of every attackable entity for attack-target chasing.
        // Combat hands out Attack orders for buildings as well as units, so
        // the chase table must contain both.
        {
            let Self { ecs, scratch, .. } = self;
            scratch.attack_targets.begin();
            for index in 0..scratch.move_snapshot.len() {
                let (_, stable, pos, _, _) = scratch.move_snapshot[index];
                scratch.attack_targets.insert(stable.get() as usize, pos);
            }
            for (stable, pos) in ecs
                .query::<(&StableId, &Position, &Building)>()
                .iter()
                .map(|(stable, pos, _)| (*stable, *pos))
            {
                scratch.attack_targets.insert(stable.get() as usize, pos);
            }
            scratch.reserved.begin();
            scratch.move_decisions.clear();
        }

        // Decide every move against the shared occupancy/reservation state.
        {
            let Self { path, scratch, .. } = self;
            for index in 0..scratch.move_snapshot.len() {
                let (entity, stable, pos, order, kind) = scratch.move_snapshot[index];
                let step_every = step_period(kind);
                let due = tick.wrapping_add(stable.get()).is_multiple_of(step_every);
                match order {
                    Order::MoveTo { x, y } => {
                        let target = (x, y);
                        if (pos.x, pos.y) == target {
                            scratch
                                .move_decisions
                                .push((entity, pos, pos, Some(Order::Idle)));
                            continue;
                        }
                        if !due {
                            continue;
                        }
                        let next = flow_step(
                            pos,
                            target,
                            &path.flows,
                            &scratch.occupancy,
                            &mut scratch.reserved,
                        );
                        scratch.move_decisions.push((entity, pos, next, None));
                    }
                    Order::Attack { entity: target } => {
                        if !due {
                            continue;
                        }
                        if let Some(target_pos) = scratch.attack_targets.get(target.get() as usize)
                        {
                            let range = attack_range(kind) as i64;
                            // Combat keeps the Attack order up to twice the
                            // range but only fires inside it. Chase until the
                            // target is in firing range, never stopping in the
                            // dead annulus between the two.
                            if pos.distance_squared(target_pos) > range * range {
                                let next = direct_step(
                                    pos,
                                    (target_pos.x, target_pos.y),
                                    &scratch.occupancy,
                                    &mut scratch.reserved,
                                );
                                scratch.move_decisions.push((entity, pos, next, None));
                            }
                        }
                    }
                    Order::Idle => {}
                }
            }
        }

        // Apply the decisions, updating occupancy as each unit lands.
        {
            let Self { ecs, scratch, .. } = self;
            for index in 0..scratch.move_decisions.len() {
                let (entity, old, new, order) = scratch.move_decisions[index];
                if in_bounds(old.x, old.y) {
                    let old_index = tile_index(old.x, old.y);
                    if scratch.occupancy[old_index] == Some(entity) {
                        scratch.occupancy[old_index] = None;
                    }
                }
                if let Ok(mut position) = ecs.get_mut::<Position>(entity) {
                    *position = new;
                }
                if let Ok(mut velocity) = ecs.get_mut::<Velocity>(entity) {
                    velocity.dx = new.x - old.x;
                    velocity.dy = new.y - old.y;
                }
                if let Some(order) = order {
                    if let Ok(mut current) = ecs.get_mut::<Order>(entity) {
                        *current = order;
                    }
                }
                if in_bounds(new.x, new.y) {
                    scratch.occupancy[tile_index(new.x, new.y)] = Some(entity);
                }
            }
        }
    }
}

/// Picks the lowest-distance unoccupied neighbour from the cached field.
///
/// The flow cache is bounded, so the field for this target may be missing (more
/// distinct destinations than cache slots this tick) or may not reach this tile
/// (walled off). In both cases fall back to a monotone greedy step instead of
/// silently freezing the unit.
fn flow_step(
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
pub(super) fn direct_step(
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

fn step_period(kind: UnitKind) -> u64 {
    match kind {
        UnitKind::Infantry => INFANTRY_STEP_EVERY,
        UnitKind::Tank => TANK_STEP_EVERY,
    }
}
