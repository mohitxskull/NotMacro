//! Move orders, occupancy and the per-tick movement system.

use std::collections::{BTreeMap, BTreeSet};

use notmacro_engine::ecs::EntityHandle as Entity;
use notmacro_engine::ecs::{Position, Velocity};

use super::flowfield::{FlowField, INF_DIST};
use super::NEIGHBORS;
use crate::world::combat::attack_range;
use crate::world::map::{in_bounds, tile_index, MAP_H, MAP_W};
use crate::world::units::PLAYER_TEAM;
use crate::world::{Game, Order, Selected, Team, UnitKind};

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

        let mut ordered: Vec<(Entity, Position)> = self
            .ecs
            .query::<(Entity, &Selected, &Team, &UnitKind, &Position)>()
            .iter()
            .filter(|(_, selected, team, _, _)| selected.0 && team.0 == PLAYER_TEAM)
            .map(|(entity, _, _, _, position)| (entity, *position))
            .collect();
        ordered.sort_by_key(|(entity, _)| entity.to_bits().get());
        if ordered.is_empty() {
            return 0;
        }

        // Long-range orders consult the hierarchical component graph first.
        // It answers reachability in O(1) from the level-0 component ids, so a
        // hopeless order never pays for a full flow field. Short and chased
        // targets keep the plain flow-field path.
        let origin = ordered[0].1;
        let distance = (origin.x - target.0).abs().max((origin.y - target.1).abs());
        if distance > LONG_RANGE_TILES && self.find_path((origin.x, origin.y), target).is_none() {
            return 0;
        }

        self.ensure_flow(target);
        for (entity, _) in ordered.iter().copied() {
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
            ecs.query::<(Entity, &Position, &UnitKind)>()
                .iter()
                .map(|(entity, pos, _)| (entity, *pos)),
        );
        scratch
            .entity_positions
            .sort_by_key(|(entity, _)| entity.to_bits().get());
        for index in 0..scratch.entity_positions.len() {
            let (entity, pos) = scratch.entity_positions[index];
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
            scratch.move_snapshot.extend(
                ecs.query::<(Entity, &Position, &Order, &UnitKind)>()
                    .iter()
                    .map(|(entity, pos, order, kind)| (entity, *pos, *order, *kind)),
            );
            scratch
                .move_snapshot
                .sort_by_key(|(entity, _, _, _)| entity.to_bits().get());

            scratch.flow_targets.clear();
            scratch
                .flow_targets
                .extend(
                    scratch
                        .move_snapshot
                        .iter()
                        .filter_map(|(_, _, order, _)| match *order {
                            Order::MoveTo { x, y } => Some((x, y)),
                            _ => None,
                        }),
                );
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

        // Unit positions for attack-target chasing.
        {
            let Self { scratch, .. } = self;
            scratch.unit_positions.clear();
            for index in 0..scratch.move_snapshot.len() {
                let (entity, pos, _, _) = scratch.move_snapshot[index];
                scratch.unit_positions.insert(entity, pos);
            }
            scratch.reserved.clear();
            scratch.move_decisions.clear();
        }

        // Decide every move against the shared occupancy/reservation state.
        {
            let Self { flows, scratch, .. } = self;
            for index in 0..scratch.move_snapshot.len() {
                let (entity, pos, order, kind) = scratch.move_snapshot[index];
                let step_every = step_period(kind);
                let due = tick
                    .wrapping_add(entity.id() as u64)
                    .is_multiple_of(step_every);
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
                            flows,
                            &scratch.occupancy,
                            &mut scratch.reserved,
                        );
                        scratch.move_decisions.push((entity, pos, next, None));
                    }
                    Order::Attack { entity: target } => {
                        if !due {
                            continue;
                        }
                        if let Some(&target_pos) = scratch.unit_positions.get(&target) {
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
fn flow_step(
    pos: Position,
    target: (i32, i32),
    flows: &BTreeMap<(i32, i32), FlowField>,
    occupancy: &[Option<Entity>],
    reserved: &mut BTreeSet<(i32, i32)>,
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
        let key = (nx, ny);
        if occupancy[tile_index(nx, ny)].is_none() && !reserved.contains(&key) {
            reserved.insert(key);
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
    reserved: &mut BTreeSet<(i32, i32)>,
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
        let key = (nx, ny);
        if occupancy[tile_index(nx, ny)].is_none() && !reserved.contains(&key) {
            reserved.insert(key);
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
