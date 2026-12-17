//! Move orders, occupancy and the per-tick movement system.

use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::{Position, Velocity};

use crate::world::combat::attack_range;
use crate::world::map::{MAP_H, MAP_W};
use crate::world::units::PLAYER_TEAM;
use crate::world::{
    Building, CombatTarget, Game, MoveGoal, Order, Selected, StableId, Team, UnitKind,
};

mod formation;
mod step;

use formation::{assign_slots, clear_goal, collect_slots, goal_of, UnitOrigin};
pub(super) use step::direct_step;
use step::{step_period, step_travel};

const INFANTRY_STEP_EVERY: u64 = 2;
const TANK_STEP_EVERY: u64 = 3;

/// What a travel order did.
///
/// A group order always keeps one shared destination so every unit follows one
/// flow field; the slots only decide where each unit stops near it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TravelOutcome {
    /// Selected units that received the order.
    pub ordered: usize,
    /// Of those, units with no distinct formation slot: no free tile was left,
    /// so they travel to the region centre and may have to wait there.
    pub unassigned: usize,
}

impl Game {
    /// Orders every currently selected player unit to move to `(x, y)`.
    ///
    /// A cached Dijkstra flow field is built for the destination so hundreds
    /// of units share one path computation. Each unit also gets a distinct
    /// formation slot near the destination when one is free. See
    /// [`TravelOutcome`] for what was ordered and what could not be placed.
    pub fn issue_move(&mut self, x: i32, y: i32) -> TravelOutcome {
        self.issue_travel(x, y, false)
    }

    /// Orders every selected player unit to attack-move to `(x, y)`.
    ///
    /// Like [`Game::issue_move`], but the intent engages enemies on the way and
    /// resumes the destination afterwards. Returns the same outcome report.
    pub fn issue_attack_move(&mut self, x: i32, y: i32) -> TravelOutcome {
        self.issue_travel(x, y, true)
    }

    /// Shared travel-order path: resolves the destination, builds the flow
    /// field, assigns formation slots and writes the intent.
    fn issue_travel(&mut self, x: i32, y: i32, attack_move: bool) -> TravelOutcome {
        let target = (x.clamp(0, MAP_W - 1), y.clamp(0, MAP_H - 1));
        // The destination must be a tile a unit can stand on. Clicking a
        // building or another unit would otherwise leave the order waiting
        // forever next to an unreachable tile. Commands run before the tick's
        // occupancy rebuild, so rebuild the shared grid here once.
        self.scratch.placement.rebuild(&self.ecs);
        let target = if self.scratch.placement.is_free_for_unit(target.0, target.1) {
            target
        } else {
            match self
                .scratch
                .placement
                .free_tile_near(Position::new(target.0, target.1))
            {
                Some(free) => (free.x, free.y),
                // No free tile at all: the order cannot be satisfied.
                None => return TravelOutcome::default(),
            }
        };

        let mut units: Vec<UnitOrigin> = self
            .ecs
            .query::<(Entity, &StableId, &Selected, &Team, &UnitKind, &Position)>()
            .iter()
            .filter(|(_, _, selected, team, _, _)| selected.0 && team.0 == PLAYER_TEAM)
            .map(|(entity, stable, _, _, _, position)| (*stable, entity, *position))
            .collect();
        units.sort_by_key(|(stable, _, _)| *stable);
        if units.is_empty() {
            return TravelOutcome::default();
        }

        // Reachability is a property of the origin *components*, not of the
        // first member: a group whose member 0 stands in a walled pocket is
        // still fine when any other component reaches the destination.
        if !self.group_can_reach(target, &units) {
            return TravelOutcome::default();
        }

        let mut slots = Vec::new();
        collect_slots(
            &self.scratch.placement,
            Position::new(target.0, target.1),
            units.len(),
            &mut slots,
        );
        let assignment = assign_slots(&units, &slots);

        self.ensure_flow(target);
        let order = if attack_move {
            Order::AttackMoveTo {
                x: target.0,
                y: target.1,
            }
        } else {
            Order::MoveTo {
                x: target.0,
                y: target.1,
            }
        };
        let mut unassigned = 0;
        for (index, &(_, entity, _)) in units.iter().enumerate() {
            if let Ok(mut current) = self.ecs.get_mut::<Order>(entity) {
                *current = order;
            }
            let goal = match assignment[index] {
                Some(slot) => MoveGoal {
                    slot: Some(slots[slot]),
                    blocked: 0,
                },
                None => {
                    unassigned += 1;
                    MoveGoal::default()
                }
            };
            if let Ok(mut current) = self.ecs.get_mut::<MoveGoal>(entity) {
                *current = goal;
            }
        }
        TravelOutcome {
            ordered: units.len(),
            unassigned,
        }
    }

    /// Whether any selected unit's level-0 component reaches the destination.
    ///
    /// Origins are visited in `StableId` order and only one representative per
    /// distinct component is considered (deduplicated into a small vector, so
    /// there is no hash-order dependence). The group is rejected only when no
    /// origin component can reach the destination's.
    fn group_can_reach(&self, target: (i32, i32), units: &[UnitOrigin]) -> bool {
        // A fresh `Game::empty` has no graph yet; with no components to
        // consult, let the flow field be the only oracle.
        if self.path.graph.is_empty() {
            return true;
        }
        let Some(goal) = self.path.graph.component_at(target.0, target.1) else {
            return false;
        };
        let mut seen: Vec<u32> = Vec::new();
        for (_, _, pos) in units {
            let Some(component) = self.path.graph.component_at(pos.x, pos.y) else {
                continue;
            };
            if seen.contains(&component) {
                continue;
            }
            if component == goal {
                return true;
            }
            seen.push(component);
        }
        false
    }

    pub(crate) fn build_occupancy(&mut self) {
        let Self { ecs, scratch, .. } = self;
        scratch.placement.rebuild(ecs);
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
            for (entity, stable, pos, order, kind, target) in ecs
                .query::<(
                    Entity,
                    &StableId,
                    &Position,
                    &Order,
                    &UnitKind,
                    &CombatTarget,
                )>()
                .iter()
            {
                if let Some(destination) = order.travel_target() {
                    scratch.flow_targets.push(destination);
                }
                scratch
                    .move_snapshot
                    .push((entity, *stable, *pos, *order, *kind, *target));
            }
            scratch
                .move_snapshot
                .sort_unstable_by_key(|(_, stable, _, _, _, _)| *stable);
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
        // Combat can target buildings as well as units, so the chase table
        // must contain both.
        {
            let Self { ecs, scratch, .. } = self;
            scratch.attack_targets.begin();
            for index in 0..scratch.move_snapshot.len() {
                let (_, stable, pos, _, _, _) = scratch.move_snapshot[index];
                scratch.attack_targets.insert(stable.get(), pos);
            }
            for (stable, pos) in ecs
                .query::<(&StableId, &Position, &Building)>()
                .iter()
                .map(|(stable, pos, _)| (*stable, *pos))
            {
                scratch.attack_targets.insert(stable.get(), pos);
            }
            scratch.placement.begin_tick();
            scratch.move_decisions.clear();
        }

        // Decide every move against the shared occupancy/reservation state.
        {
            let Self {
                ecs, path, scratch, ..
            } = self;
            for index in 0..scratch.move_snapshot.len() {
                let (entity, stable, pos, order, kind, combat) = scratch.move_snapshot[index];
                let step_every = step_period(kind);
                let due = tick.wrapping_add(stable.get()).is_multiple_of(step_every);
                let range = i64::from(attack_range(kind));
                let chase_cap = range * 2;
                let target_pos = combat.0.and_then(|id| scratch.attack_targets.get(id.get()));

                match order {
                    Order::MoveTo { x, y } => {
                        // Durable travel: a target never diverts this intent.
                        let goal = goal_of(ecs, entity);
                        let arrival = goal.slot.unwrap_or(Position::new(x, y));
                        if pos == arrival {
                            scratch
                                .move_decisions
                                .push((entity, pos, pos, Some(Order::Idle)));
                            clear_goal(ecs, entity);
                            continue;
                        }
                        if !due {
                            continue;
                        }
                        let next = step_travel(
                            ecs,
                            &mut scratch.placement,
                            &path.flows,
                            entity,
                            pos,
                            (x, y),
                            goal,
                        );
                        scratch.move_decisions.push((entity, pos, next, None));
                    }
                    Order::AttackMoveTo { x, y } => {
                        if let Some(target_pos) = target_pos {
                            let distance = pos.distance_squared(target_pos);
                            // Inside firing range: hold and let combat shoot.
                            if distance <= range * range {
                                continue;
                            }
                            // Outside it but inside the chase cap: pursue, then
                            // resume the destination once the target is gone.
                            if distance <= chase_cap * chase_cap {
                                if due {
                                    let next = direct_step(
                                        pos,
                                        (target_pos.x, target_pos.y),
                                        &mut scratch.placement,
                                    );
                                    scratch.move_decisions.push((entity, pos, next, None));
                                }
                                continue;
                            }
                        }
                        // No usable target: keep travelling.
                        let goal = goal_of(ecs, entity);
                        let arrival = goal.slot.unwrap_or(Position::new(x, y));
                        if pos == arrival {
                            scratch
                                .move_decisions
                                .push((entity, pos, pos, Some(Order::Idle)));
                            clear_goal(ecs, entity);
                            continue;
                        }
                        if !due {
                            continue;
                        }
                        let next = step_travel(
                            ecs,
                            &mut scratch.placement,
                            &path.flows,
                            entity,
                            pos,
                            (x, y),
                            goal,
                        );
                        scratch.move_decisions.push((entity, pos, next, None));
                    }
                    Order::Hold => clear_goal(ecs, entity),
                    Order::Idle => {
                        clear_goal(ecs, entity);
                        if !due {
                            continue;
                        }
                        if let Some(target_pos) = target_pos {
                            let distance = pos.distance_squared(target_pos);
                            // Defensive chase, capped like acquisition.
                            if distance > range * range && distance <= chase_cap * chase_cap {
                                let next = direct_step(
                                    pos,
                                    (target_pos.x, target_pos.y),
                                    &mut scratch.placement,
                                );
                                scratch.move_decisions.push((entity, pos, next, None));
                            }
                        }
                    }
                }
            }
        }

        // Apply the decisions, updating occupancy as each unit lands.
        {
            let Self { ecs, scratch, .. } = self;
            for index in 0..scratch.move_decisions.len() {
                let (entity, old, new, order) = scratch.move_decisions[index];
                let actual = if new != old {
                    scratch.placement.remove_unit(entity, old);
                    if scratch.placement.place_unit(entity, new) {
                        if let Ok(mut position) = ecs.get_mut::<Position>(entity) {
                            *position = new;
                        }
                        new
                    } else {
                        // Cannot happen: the step reserved this tile first.
                        // Never desynchronise the grid from the ECS: keep the
                        // unit where it was rather than moving it on paper.
                        debug_assert!(false, "movement placed a unit on an occupied tile");
                        scratch.placement.place_unit(entity, old);
                        old
                    }
                } else {
                    old
                };
                if let Ok(mut velocity) = ecs.get_mut::<Velocity>(entity) {
                    velocity.dx = actual.x - old.x;
                    velocity.dy = actual.y - old.y;
                }
                if let Some(order) = order {
                    if let Ok(mut current) = ecs.get_mut::<Order>(entity) {
                        *current = order;
                    }
                }
            }
        }
    }
}
