//! Situation metrics, plan arbitration and leaf execution.

use notmacro_engine::prelude::system;
use notmacro_engine::prelude::Ecs;
use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::Position;
use notmacro_engine::prelude::Simulation;

use super::hsm::AiWorld;
use super::plan::{AiPlan, AiState};
use crate::world::buildings::BuildingKind;
use crate::world::map::{MAP_H, MAP_W};
use crate::world::units::PLAYER_TEAM;
use crate::world::{CombatTarget, Order, StableId, Team, UnitKind};

/// The AI keeps at most this many orders queued.
const AI_MAX_QUEUE: usize = 3;
/// Percentage chance (0..100) that a production decision picks a tank.
const AI_TANK_CHANCE: u32 = 35;
/// Enemy units within this squared-radius of the AI base trigger defence.
const AI_DEFEND_RADIUS: i32 = 32;

/// Snapshot of the situation used to score plans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AiMetrics {
    pub(super) army: i32,
    pub(super) enemy_army: i32,
    pub(super) enemy_near_home: bool,
}

impl AiMetrics {
    /// Per-team army size at the current scale, used by plan scoring.
    ///
    /// This is the average of the two live armies, so at the shipped
    /// 3,000-unit slice it is 1,500 per team at match start (the starting
    /// slice) and it shrinks as the field does. Deriving it from the world
    /// keeps the AI's thresholds proportional without duplicating the spawn
    /// counts as a magic constant.
    pub(super) fn army_reference(&self) -> i32 {
        ((self.army + self.enemy_army) / 2).max(1)
    }

    /// Counts units and checks whether an enemy unit is close to the AI base.
    fn gather(world: &AiWorld<'_>, team: u8) -> Self {
        let home = world
            .first_building(team, BuildingKind::Hq)
            .or_else(|| world.first_building(team, BuildingKind::Barracks));
        let limit = (AI_DEFEND_RADIUS as i64) * (AI_DEFEND_RADIUS as i64);
        let mut army = 0i32;
        let mut enemy_army = 0i32;
        let mut enemy_near_home = false;
        for (pos, owner, _) in world.ecs.query::<(&Position, &Team, &UnitKind)>().iter() {
            if owner.0 == team {
                army += 1;
            } else {
                enemy_army += 1;
                if let Some((_, base)) = home {
                    if pos.distance_squared(base) <= limit {
                        enemy_near_home = true;
                    }
                }
            }
        }
        Self {
            army,
            enemy_army,
            enemy_near_home,
        }
    }
}

/// Gathers metrics and arbitrates the next plan.
pub(super) fn choose_plan(world: &AiWorld<'_>, team: u8) -> AiPlan {
    select_plan(world.sim, &AiMetrics::gather(world, team))
}

/// Picks the highest-scoring plan, breaking ties with a keyed AI stream.
pub(super) fn select_plan(sim: &Simulation, metrics: &AiMetrics) -> AiPlan {
    let mut best = AiPlan::ALL[0];
    let mut best_score = best.score(metrics);
    for plan in AiPlan::ALL.into_iter().skip(1) {
        let score = plan.score(metrics);
        if score > best_score {
            best = plan;
            best_score = score;
        } else if score == best_score {
            // Deterministic tie-break: the stream is keyed on (seed, AI, tick,
            // plan) so it never depends on iteration order or wall clock.
            let candidate = sim.stream(system::AI, plan.code() as u64).next_u64();
            let incumbent = sim.stream(system::AI, best.code() as u64).next_u64();
            if candidate > incumbent {
                best = plan;
            }
        }
    }
    best
}

/// Result of executing one leaf for one decision cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// The leaf wants to keep running next cycle.
    Running,
    /// The leaf finished; the stack should resume its parent.
    Done,
}

/// Executes one leaf action.
pub(super) fn run_leaf(world: &mut AiWorld<'_>, team: u8, plan: AiPlan, state: AiState) -> Step {
    match state {
        AiState::Produce => produce(world, team),
        AiState::Move => {
            let target = move_target(world, team, plan);
            order_move(world, team, target);
            Step::Done
        }
        AiState::Wait => Step::Done,
    }
}

/// Queues one affordable unit, choosing the kind with a keyed stream.
///
/// Returns [`Step::Running`] only while the production queue is full and a
/// barracks still exists to drain it (waiting keeps the plan from spinning).
/// It finishes in every other case, including a destroyed barracks and an
/// unaffordable unit, so production can never block movement forever.
fn produce(world: &mut AiWorld<'_>, team: u8) -> Step {
    if world.queue_len(team) >= AI_MAX_QUEUE {
        // Wait for the queue to drain, but only while production can actually
        // make progress (a destroyed barracks would block the plan forever).
        return if world.building_count_kind(team, BuildingKind::Barracks) > 0 {
            Step::Running
        } else {
            Step::Done
        };
    }
    let tick = world.sim.tick;
    let roll = world.sim.stream(system::AI, tick).range_u32(100);
    let kind = if roll < AI_TANK_CHANCE {
        UnitKind::Tank
    } else {
        UnitKind::Infantry
    };
    let _ = world.queue_unit(team, kind);
    Step::Done
}

/// Where the current plan wants the army to go.
fn move_target(world: &AiWorld<'_>, team: u8, plan: AiPlan) -> (i32, i32) {
    match plan {
        AiPlan::Attack => player_target(world),
        AiPlan::Defend | AiPlan::Retreat => base_position(world, team),
        AiPlan::Expand => rally_position(world, team),
    }
}

/// Preferred attack target: player HQ, then barracks, then the map centre.
fn player_target(world: &AiWorld<'_>) -> (i32, i32) {
    for kind in [BuildingKind::Hq, BuildingKind::Barracks] {
        if let Some((_, pos)) = world.first_building(PLAYER_TEAM, kind) {
            return (pos.x, pos.y);
        }
    }
    (MAP_W / 2, MAP_H / 2)
}

/// The AI's own base: HQ, then barracks, then the map centre.
fn base_position(world: &AiWorld<'_>, team: u8) -> (i32, i32) {
    for kind in [BuildingKind::Hq, BuildingKind::Barracks] {
        if let Some((_, pos)) = world.first_building(team, kind) {
            return (pos.x, pos.y);
        }
    }
    (MAP_W / 2, MAP_H / 2)
}

/// A forward rally point near the AI barracks.
fn rally_position(world: &AiWorld<'_>, team: u8) -> (i32, i32) {
    for kind in [BuildingKind::Barracks, BuildingKind::Hq] {
        if let Some((_, pos)) = world.first_building(team, kind) {
            return (pos.x, pos.y);
        }
    }
    (MAP_W / 2, MAP_H / 2)
}

/// Orders every idle/moving unit of `team` toward `(x, y)`.
///
/// Units already engaging (a live `CombatTarget`) are skipped, so the AI does
/// not interrupt a fight; `Hold` and `AttackMoveTo` are player intents too and
/// are left alone. The AI issues a plain `MoveTo` without formation slots: its
/// units have no `MoveGoal`, so they travel to the shared destination exactly
/// as before (the documented fallback).
///
/// AI units never carry a player formation goal, so this path does not need to
/// clear one; a unit ordered by the player is on the player team and is not
/// touched here.
fn order_move(world: &mut AiWorld<'_>, team: u8, target: (i32, i32)) {
    let target = (target.0.clamp(0, MAP_W - 1), target.1.clamp(0, MAP_H - 1));
    world.ensure_flow(target);

    let AiWorld { ecs, units, .. } = world;
    units.clear();
    units.extend(
        ecs.query::<(Entity, &Team, &Order, Option<&CombatTarget>)>()
            .iter()
            .filter(|(_, owner, order, target)| {
                owner.0 == team
                    && matches!(*order, Order::Idle | Order::MoveTo { .. })
                    && !target.is_some_and(|target| target.0.is_some())
            })
            .map(|(entity, _, _, _)| entity),
    );
    sort_units_by_stable(ecs, units);
    for index in 0..units.len() {
        let entity = units[index];
        if let Ok(mut order) = ecs.get_mut::<Order>(entity) {
            *order = Order::MoveTo {
                x: target.0,
                y: target.1,
            };
        }
    }
}

/// Orders the reusable unit buffer by persistent identity.
///
/// `hecs` handles are runtime locators: after a restore they need not follow
/// spawn order, so anything that walks units in a fixed order must key on
/// [`StableId`] to stay deterministic across save/load.
pub(super) fn sort_units_by_stable(ecs: &Ecs, units: &mut [Entity]) {
    units.sort_unstable_by_key(|entity| {
        ecs.get::<StableId>(*entity)
            .map_or(u64::MAX, |stable| stable.get())
    });
}
