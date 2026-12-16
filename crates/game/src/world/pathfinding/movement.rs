//! Move orders, occupancy and the per-tick movement system.

use std::collections::BTreeMap;

use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::{Ecs, Position, Velocity};

use super::flowfield::{FlowField, INF_DIST};
use super::NEIGHBORS;
use crate::world::combat::attack_range;
use crate::world::map::{in_bounds, tile_index, MAP_H, MAP_W};
use crate::world::scratch::{MoveDecision, StampedTable, TileStamps};
use crate::world::units::PLAYER_TEAM;
use crate::world::{Game, Order, Selected, StableId, Team, UnitKind};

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

        // Snapshot only the units that can produce a decision (non-idle).
        {
            let Self { ecs, scratch, .. } = self;
            scratch.move_snapshot.clear();
            scratch.attack_targets.clear();
            for (entity, stable, pos, order, kind) in ecs
                .query::<(Entity, &StableId, &Position, &Order, &UnitKind)>()
                .iter()
            {
                if matches!(order, Order::Idle) {
                    continue;
                }
                if let Order::Attack { entity: target } = order {
                    scratch.attack_targets.push(*target);
                }
                scratch
                    .move_snapshot
                    .push((entity, *stable, *pos, *order, *kind));
            }
            scratch
                .move_snapshot
                .sort_unstable_by_key(|(_, stable, _, _, _)| *stable);
            scratch.attack_targets.sort_unstable();
            scratch.attack_targets.dedup();

            // Resolve only the positions that attack chasing can look up,
            // instead of writing a table entry for every unit every tick.
            if !scratch.attack_targets.is_empty() {
                scratch.unit_positions.begin();
                for (stable, pos, _) in ecs.query::<(&StableId, &Position, &UnitKind)>().iter() {
                    if scratch.attack_targets.binary_search(stable).is_ok() {
                        scratch.unit_positions.insert(stable.get() as usize, *pos);
                    }
                }
            }

            scratch.flow_targets.clear();
            scratch
                .flow_targets
                .extend(scratch.move_snapshot.iter().filter_map(
                    |(_, _, _, order, _)| match *order {
                        Order::MoveTo { x, y } => Some((x, y)),
                        _ => None,
                    },
                ));
            scratch.flow_targets.sort_unstable();
            scratch.flow_targets.dedup();

            scratch.reserved.begin();
            scratch.move_decisions.clear();
            scratch.move_outcomes.begin();
        }

        // `ensure_flow` needs `&mut self`, so move the target list out while
        // building fields and put it back afterwards.
        let targets = std::mem::take(&mut self.scratch.flow_targets);
        for &target in &targets {
            self.ensure_flow(target);
        }
        self.scratch.flow_targets = targets;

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
                            scratch
                                .move_outcomes
                                .insert(stable.get() as usize, (pos, pos, Some(Order::Idle)));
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
                        scratch
                            .move_outcomes
                            .insert(stable.get() as usize, (pos, next, None));
                    }
                    Order::Attack { entity: target } => {
                        if !due {
                            continue;
                        }
                        if let Some(target_pos) = scratch.unit_positions.get(target.get() as usize)
                        {
                            let range = attack_range(kind);
                            if pos.distance_squared(target_pos)
                                > (range as i64 * 2) * (range as i64 * 2)
                            {
                                let next = direct_step(
                                    pos,
                                    (target_pos.x, target_pos.y),
                                    &scratch.occupancy,
                                    &mut scratch.reserved,
                                );
                                scratch.move_decisions.push((entity, pos, next, None));
                                scratch
                                    .move_outcomes
                                    .insert(stable.get() as usize, (pos, next, None));
                            }
                        }
                    }
                    Order::Idle => {}
                }
            }
        }

        // Apply the decisions. Occupancy keeps the exact per-decision order;
        // component writes are either random `get_mut`s (few decisions) or two
        // linear query passes fed by `move_outcomes` (many decisions).
        {
            let Self { ecs, scratch, .. } = self;
            for &(entity, old, new, _) in &scratch.move_decisions {
                if in_bounds(old.x, old.y) {
                    let old_index = tile_index(old.x, old.y);
                    if scratch.occupancy[old_index] == Some(entity) {
                        scratch.occupancy[old_index] = None;
                    }
                }
                if in_bounds(new.x, new.y) {
                    scratch.occupancy[tile_index(new.x, new.y)] = Some(entity);
                }
            }

            // Two linear query passes only pay off when a large share of the
            // world moves: otherwise the random `get_mut`s touch far fewer
            // entities than the passes would walk.
            if scratch.move_decisions.len() * 2 < ecs.len() {
                write_components_single(ecs, &scratch.move_decisions);
            } else {
                write_components_batched(ecs, &scratch.move_outcomes);
            }
        }
    }
}

/// Writes component changes through random per-entity lookups.
///
/// The right choice when only a minority of the world moves.
pub(super) fn write_components_single(ecs: &mut Ecs, decisions: &[MoveDecision]) {
    for &(entity, old, new, order) in decisions {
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
    }
}

/// Writes component changes through two linear query passes.
///
/// The right choice when most of the world moves: sequential archetype
/// iteration replaces three random lookups per decision.
pub(super) fn write_components_batched(
    ecs: &mut Ecs,
    outcomes: &StampedTable<(Position, Position, Option<Order>)>,
) {
    for (stable, position, velocity) in ecs.query_mut::<(&StableId, &mut Position, &mut Velocity)>()
    {
        if let Some((old, new, _)) = outcomes.get(stable.get() as usize) {
            *position = new;
            velocity.dx = new.x - old.x;
            velocity.dy = new.y - old.y;
        }
    }
    for (stable, order) in ecs.query_mut::<(&StableId, &mut Order)>() {
        if let Some((_, _, Some(next))) = outcomes.get(stable.get() as usize) {
            *order = next;
        }
    }
}

/// Picks the lowest-distance unoccupied neighbour from the cached field.
fn flow_step(
    pos: Position,
    target: (i32, i32),
    flows: &BTreeMap<(i32, i32), FlowField>,
    occupancy: &[Option<Entity>],
    reserved: &mut TileStamps,
) -> Position {
    let field = flows.get(&target);
    let here_dist = field
        .map(|field| field.dist_at(tile_index(pos.x, pos.y)))
        .unwrap_or(INF_DIST);
    // At most 8 neighbours: fixed storage, no per-step `Vec`.
    let mut candidates = [(0u32, 0i32, 0i32); 8];
    let mut count = 0;
    for (dx, dy, _) in NEIGHBORS {
        let nx = pos.x + dx;
        let ny = pos.y + dy;
        if !in_bounds(nx, ny) {
            continue;
        }
        let dist = field
            .map(|field| field.dist_at(tile_index(nx, ny)))
            .unwrap_or(INF_DIST);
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
    pos
}

/// Direct greedy step used when chasing an out-of-range attack target.
fn direct_step(
    pos: Position,
    target: (i32, i32),
    occupancy: &[Option<Entity>],
    reserved: &mut TileStamps,
) -> Position {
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
        candidates[count] = (px * px + py * py, nx, ny);
        count += 1;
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
