//! Move orders, occupancy and the per-tick movement system.

use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::{Position, Velocity};

use crate::world::combat::attack_range;
use crate::world::map::{MAP_H, MAP_W};
use crate::world::units::PLAYER_TEAM;
use crate::world::{Building, CombatTarget, Game, Order, Selected, StableId, Team, UnitKind};

mod step;

pub(super) use step::direct_step;
use step::{flow_step, step_period};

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
        self.issue_travel(x, y, false)
    }

    /// Orders every selected player unit to attack-move to `(x, y)`.
    ///
    /// Like [`Game::issue_move`], but the intent engages enemies on the way and
    /// resumes the destination afterwards. Returns the number ordered.
    pub fn issue_attack_move(&mut self, x: i32, y: i32) -> usize {
        self.issue_travel(x, y, true)
    }

    /// Shared travel-order path: builds the destination flow field and writes
    /// either a `MoveTo` or an `AttackMoveTo` intent.
    fn issue_travel(&mut self, x: i32, y: i32, attack_move: bool) -> usize {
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
                None => return 0,
            }
        };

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
        for (_, entity, _) in ordered.iter().copied() {
            if let Ok(mut current) = self.ecs.get_mut::<Order>(entity) {
                *current = order;
            }
        }
        ordered.len()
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
        // Combat hands out Attack orders for buildings as well as units, so
        // the chase table must contain both.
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
            let Self { path, scratch, .. } = self;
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
                        let next = flow_step(pos, target, &path.flows, &mut scratch.placement);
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
                        let next = flow_step(pos, target, &path.flows, &mut scratch.placement);
                        scratch.move_decisions.push((entity, pos, next, None));
                    }
                    Order::Hold => {}
                    Order::Idle => {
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
