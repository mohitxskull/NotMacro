//! Behaviour-stack manager and the per-tick AI system.

use std::collections::{BTreeMap, VecDeque};

use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::{Cadence, Simulation};
use notmacro_engine::prelude::{Ecs, Position};

use super::plan::{AiPlan, AiState, AiSub};
use super::AI_TEAM;
use crate::world::buildings::{count_buildings_of_kind, lowest_building, BuildingKind};
use crate::world::economy::{Resources, TEAM_COUNT};
use crate::world::events::BuildEvent;
use crate::world::pathfinding::{ensure_flow_in, FlowField};
use crate::world::production::{queue_unit_in, ProductionOrder, QueueOutcome};
use crate::world::{Game, GameOutcome, UnitKind};

mod resume;
mod stack;

/// Ticks between AI decision cycles (staggered by [`Cadence`]).
pub(super) const AI_DECISION_PERIOD: u32 = 30;

/// One frame of the behaviour stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AiStep {
    /// Plan-level cursor: the active plan and sub.
    Plan { plan: AiPlan, sub: AiSub },
    /// Sub-level cursor: the active sub and state.
    Sub { sub: AiSub, state: AiState },
    /// Leaf cursor: the executing state and its remaining timer.
    Leaf { state: AiState, timer: u32 },
}

/// The parts of [`Game`] the AI borrows mutably, minus the [`AiManager`].
///
/// Splitting these fields lets `ai_system` borrow the manager and the rest of
/// the game at the same time (`(&mut AiManager, &mut AiWorld)`) instead of
/// moving the manager out with `std::mem::take` and putting it back.
pub(super) struct AiWorld<'a> {
    pub(super) sim: &'a Simulation,
    pub(super) ecs: &'a mut Ecs,
    pub(super) tiles: &'a [u8],
    pub(super) flows: &'a mut BTreeMap<(i32, i32), FlowField>,
    pub(super) flow_order: &'a mut Vec<(i32, i32)>,
    pub(super) resources: &'a mut [Resources; TEAM_COUNT],
    pub(super) queues: &'a mut [VecDeque<ProductionOrder>; TEAM_COUNT],
    pub(super) build_events: &'a mut Vec<BuildEvent>,
    /// Reused buffer for mass-order passes.
    pub(super) units: &'a mut Vec<Entity>,
}

impl AiWorld<'_> {
    pub(super) fn queue_len(&self, team: u8) -> usize {
        self.queues
            .get(team as usize)
            .map_or(0, |queue| queue.len())
    }

    pub(super) fn building_count_kind(&self, team: u8, kind: BuildingKind) -> usize {
        count_buildings_of_kind(self.ecs, team, kind)
    }

    pub(super) fn first_building(
        &self,
        team: u8,
        kind: BuildingKind,
    ) -> Option<(Entity, Position)> {
        lowest_building(self.ecs, team, kind)
    }

    /// Queues one unit; AI callers may ignore the typed outcome.
    pub(super) fn queue_unit(&mut self, team: u8, kind: UnitKind) -> QueueOutcome {
        queue_unit_in(
            &*self.ecs,
            &mut *self.queues,
            &mut *self.resources,
            &mut *self.build_events,
            team,
            kind,
        )
    }

    pub(super) fn ensure_flow(&mut self, target: (i32, i32)) {
        ensure_flow_in(self.tiles, &mut *self.flows, &mut *self.flow_order, target);
    }
}

/// Per-team HSM state. Stored on [`Game`] and updated once per cadence tick.
#[derive(Clone, Debug)]
pub struct AiManager {
    team: u8,
    cadence: Cadence,
    /// Behaviour stack, outermost first (Plan, Sub, Leaf).
    pub(super) stack: Vec<AiStep>,
}

impl Default for AiManager {
    fn default() -> Self {
        Self::new(AI_TEAM)
    }
}

impl AiManager {
    /// Creates an idle manager for `team`.
    pub fn new(team: u8) -> Self {
        Self {
            team,
            cadence: Cadence::new(AI_DECISION_PERIOD),
            stack: Vec::new(),
        }
    }

    /// The team this manager controls.
    pub fn team(&self) -> u8 {
        self.team
    }

    /// Whether the AI is due to make a decision on `tick`.
    pub fn is_due(&self, tick: u64) -> bool {
        self.cadence.is_due(tick, self.team as u64)
    }

    /// Runs one decision cycle against `game`.
    ///
    /// This builds a disjoint-field `AiWorld` view; inside the game's own
    /// tick the manager is borrowed separately from the rest of the state.
    ///
    /// It bypasses the two gates of the scheduled path: it runs even when the
    /// decision cadence is not due and even after the match has ended. Callers
    /// that want in-game pacing should let [`Game::tick`] drive the AI; this
    /// entry point is for tests and tools that step the HSM explicitly.
    pub fn update(&mut self, game: &mut Game) -> AiState {
        let mut world = game.ai_world();
        self.update_world(&mut world)
    }

    /// Test-only: jump straight to the first sub/state of `plan`.
    #[cfg(test)]
    pub(super) fn force_plan(&mut self, plan: AiPlan) {
        self.stack.clear();
        let sub = plan.subs()[0];
        let state = sub.states()[0];
        self.stack.push(AiStep::Plan { plan, sub });
        self.stack.push(AiStep::Sub { sub, state });
        self.stack.push(AiStep::Leaf {
            state,
            timer: state.timer(),
        });
    }
}

impl Game {
    /// Disjoint-field view of the game for the AI (everything but the manager).
    pub(super) fn ai_world(&mut self) -> AiWorld<'_> {
        let Self {
            sim,
            ecs,
            world,
            path,
            economy,
            build_events,
            scratch,
            ..
        } = self;
        AiWorld {
            sim: &*sim,
            ecs,
            tiles: world.tiles.as_slice(),
            flows: &mut path.flows,
            flow_order: &mut path.order,
            resources: &mut economy.resources,
            queues: &mut economy.queues,
            build_events,
            units: &mut scratch.ai_units,
        }
    }

    /// Runs one AI decision tick if the cadence says the AI is due.
    pub(crate) fn ai_system(&mut self) {
        if self.outcome != GameOutcome::Ongoing {
            return;
        }
        let tick = self.sim.tick;
        if tick == 0 || !self.ai.is_due(tick) {
            return;
        }
        self.run_ai();
    }

    /// Runs one AI decision cycle through the disjoint-field split.
    ///
    /// This is the ergonomic wrapper over `Game::ai_world`: the manager and
    /// the world state it touches are borrowed separately, instead of
    /// [`AiManager::update`] re-borrowing the whole game.
    ///
    /// Like [`AiManager::update`] it runs unconditionally: it ignores the
    /// decision cadence and the match outcome. The game's own tick calls the
    /// AI only when it is due and the match is ongoing; use this directly only
    /// when you mean to force a cycle (tests, replay tools).
    pub fn run_ai(&mut self) -> AiState {
        let Self {
            ai,
            sim,
            ecs,
            world,
            path,
            economy,
            build_events,
            scratch,
            ..
        } = self;
        let mut view = AiWorld {
            sim: &*sim,
            ecs,
            tiles: world.tiles.as_slice(),
            flows: &mut path.flows,
            flow_order: &mut path.order,
            resources: &mut economy.resources,
            queues: &mut economy.queues,
            build_events,
            units: &mut scratch.ai_units,
        };
        ai.update_world(&mut view)
    }
}
