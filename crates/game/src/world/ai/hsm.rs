//! Behaviour-stack manager and the per-tick AI system.

use std::collections::{BTreeMap, VecDeque};

use notmacro_engine::ecs::EntityHandle as Entity;
use notmacro_engine::ecs::{Ecs, Position};
use notmacro_engine::persistence::PersistenceError;
use notmacro_engine::sim::{Cadence, Simulation, StateHash};

use super::metrics::{choose_plan, run_leaf, Step};
use super::plan::{AiPlan, AiState, AiSub};
use super::AI_TEAM;
use crate::world::buildings::{building_count_kind_impl, first_building_impl, BuildingKind};
use crate::world::economy::{Resources, TEAM_COUNT};
use crate::world::events::BuildEvent;
use crate::world::pathfinding::{ensure_flow_impl, FlowField};
use crate::world::production::{queue_unit_impl, ProductionOrder};
use crate::world::{Game, GameOutcome, UnitKind};

/// Ticks between AI decision cycles (staggered by [`Cadence`]).
pub(super) const AI_DECISION_PERIOD: u32 = 30;
/// Safety bound on transitions handled in one decision cycle.
const AI_MAX_STEPS: usize = 32;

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
}

impl AiWorld<'_> {
    pub(super) fn queue_len(&self, team: u8) -> usize {
        self.queues
            .get(team as usize)
            .map_or(0, |queue| queue.len())
    }

    pub(super) fn building_count_kind(&self, team: u8, kind: BuildingKind) -> usize {
        building_count_kind_impl(self.ecs, team, kind)
    }

    pub(super) fn first_building(
        &self,
        team: u8,
        kind: BuildingKind,
    ) -> Option<(Entity, Position)> {
        first_building_impl(self.ecs, team, kind)
    }

    pub(super) fn queue_unit(&mut self, team: u8, kind: UnitKind) -> bool {
        queue_unit_impl(
            &*self.ecs,
            &mut *self.queues,
            &mut *self.resources,
            &mut *self.build_events,
            team,
            kind,
        )
    }

    pub(super) fn ensure_flow(&mut self, target: (i32, i32)) {
        ensure_flow_impl(self.tiles, &mut *self.flows, &mut *self.flow_order, target);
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
    /// This builds a disjoint-field [`AiWorld`] view; inside the game's own
    /// tick the manager is borrowed separately from the rest of the state.
    pub fn update(&mut self, game: &mut Game) -> AiState {
        let mut world = game.ai_world();
        self.update_world(&mut world)
    }

    /// Runs one decision cycle against a disjoint-field view.
    ///
    /// Returns the leaf state left on top of the stack.
    pub(super) fn update_world(&mut self, world: &mut AiWorld<'_>) -> AiState {
        for _ in 0..AI_MAX_STEPS {
            if self.stack.is_empty() {
                self.begin_plan(world);
            }
            let top = match self.stack.last().copied() {
                Some(top) => top,
                None => break,
            };
            match top {
                AiStep::Leaf { state, timer } => {
                    if timer > 0 {
                        self.set_leaf_timer(timer - 1);
                        break;
                    }
                    let plan = self.current_plan().unwrap_or(AiPlan::Expand);
                    match run_leaf(world, self.team, plan, state) {
                        Step::Running => break,
                        Step::Done => {
                            self.stack.pop();
                        }
                    }
                }
                AiStep::Sub { sub, state } => {
                    self.stack.pop();
                    if let Some(next) = sub.next_state(state) {
                        self.stack.push(AiStep::Sub { sub, state: next });
                        self.stack.push(AiStep::Leaf {
                            state: next,
                            timer: next.timer(),
                        });
                    }
                }
                AiStep::Plan { plan, sub } => {
                    self.stack.pop();
                    if let Some(next) = plan.next_sub(sub) {
                        self.stack.push(AiStep::Plan { plan, sub: next });
                        let state = next.states()[0];
                        self.stack.push(AiStep::Sub { sub: next, state });
                        self.stack.push(AiStep::Leaf {
                            state,
                            timer: state.timer(),
                        });
                    }
                }
            }
        }
        self.current_state().unwrap_or(AiState::Wait)
    }

    /// Mixes the HSM state into a state checksum.
    pub fn hash_into(&self, hash: &mut StateHash) {
        hash.add_u8(self.team);
        hash.add_u32(self.stack.len() as u32);
        for step in &self.stack {
            match *step {
                AiStep::Plan { plan, sub } => {
                    hash.add_u8(0);
                    hash.add_u8(plan.code());
                    hash.add_u8(sub.code());
                }
                AiStep::Sub { sub, state } => {
                    hash.add_u8(1);
                    hash.add_u8(sub.code());
                    hash.add_u8(state.code());
                }
                AiStep::Leaf { state, timer } => {
                    hash.add_u8(2);
                    hash.add_u8(state.code());
                    hash.add_u32(timer);
                }
            }
        }
    }

    /// Selects a plan and pushes its first sub/state triple.
    fn begin_plan(&mut self, world: &AiWorld<'_>) {
        let plan = choose_plan(world, self.team);
        let sub = plan.subs()[0];
        let state = sub.states()[0];
        self.stack.push(AiStep::Plan { plan, sub });
        self.stack.push(AiStep::Sub { sub, state });
        self.stack.push(AiStep::Leaf {
            state,
            timer: state.timer(),
        });
    }

    fn set_leaf_timer(&mut self, timer: u32) {
        if let Some(AiStep::Leaf { timer: slot, .. }) = self.stack.last_mut() {
            *slot = timer;
        }
    }

    fn current_plan(&self) -> Option<AiPlan> {
        self.stack.iter().find_map(|step| match step {
            AiStep::Plan { plan, .. } => Some(*plan),
            _ => None,
        })
    }

    fn current_state(&self) -> Option<AiState> {
        self.stack.iter().rev().find_map(|step| match step {
            AiStep::Leaf { state, .. } => Some(*state),
            _ => None,
        })
    }

    /// Appends the manager's complete state to `out` for a save snapshot.
    ///
    /// The team, the behaviour stack and each frame's cursor/timer are encoded;
    /// the cadence is a compile-time constant and is recreated on restore.
    pub(crate) fn snapshot_state(&self, out: &mut Vec<u8>) {
        out.push(self.team);
        out.extend_from_slice(
            &u32::try_from(self.stack.len())
                .expect("AI stack too deep")
                .to_le_bytes(),
        );
        for step in &self.stack {
            match *step {
                AiStep::Plan { plan, sub } => {
                    out.push(0);
                    out.push(plan.code());
                    out.push(sub.code());
                }
                AiStep::Sub { sub, state } => {
                    out.push(1);
                    out.push(sub.code());
                    out.push(state.code());
                }
                AiStep::Leaf { state, timer } => {
                    out.push(2);
                    out.push(state.code());
                    out.extend_from_slice(&timer.to_le_bytes());
                }
            }
        }
    }

    /// Restores state written by [`AiManager::snapshot_state`].
    ///
    /// Nothing is changed if `bytes` is malformed or has trailing data.
    pub(crate) fn restore_state(&mut self, bytes: &[u8]) -> Result<(), PersistenceError> {
        let mut cursor = Cursor::new(bytes);
        let team = cursor.u8()?;
        let count = cursor.u32()? as usize;
        // Each frame needs at least a tag byte.
        if count > cursor.remaining() {
            return Err(PersistenceError::Truncated);
        }
        let mut stack = Vec::with_capacity(count);
        for _ in 0..count {
            stack.push(match cursor.u8()? {
                0 => AiStep::Plan {
                    plan: plan_from_code(cursor.u8()?)?,
                    sub: sub_from_code(cursor.u8()?)?,
                },
                1 => AiStep::Sub {
                    sub: sub_from_code(cursor.u8()?)?,
                    state: state_from_code(cursor.u8()?)?,
                },
                2 => AiStep::Leaf {
                    state: state_from_code(cursor.u8()?)?,
                    timer: cursor.u32()?,
                },
                _ => return Err(PersistenceError::Truncated),
            });
        }
        cursor.finish()?;

        self.team = team;
        self.cadence = Cadence::new(AI_DECISION_PERIOD);
        self.stack = stack;
        Ok(())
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
    /// This is the ergonomic wrapper over [`Game::ai_world`]: the manager and
    /// the world state it touches are borrowed separately, instead of
    /// [`AiManager::update`] re-borrowing the whole game.
    pub fn run_ai(&mut self) -> AiState {
        let Self {
            ai,
            sim,
            ecs,
            world,
            path,
            economy,
            build_events,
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
        };
        ai.update_world(&mut view)
    }
}

fn plan_from_code(code: u8) -> Result<AiPlan, PersistenceError> {
    AiPlan::ALL
        .into_iter()
        .find(|plan| plan.code() == code)
        .ok_or(PersistenceError::Truncated)
}

fn sub_from_code(code: u8) -> Result<AiSub, PersistenceError> {
    [AiSub::QueueUnits, AiSub::Gather, AiSub::MoveTo]
        .into_iter()
        .find(|sub| sub.code() == code)
        .ok_or(PersistenceError::Truncated)
}

fn state_from_code(code: u8) -> Result<AiState, PersistenceError> {
    [AiState::Produce, AiState::Move, AiState::Wait]
        .into_iter()
        .find(|state| state.code() == code)
        .ok_or(PersistenceError::Truncated)
}

/// Bounds-checked reader for the AI state payload.
struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], PersistenceError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(PersistenceError::Truncated)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(PersistenceError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, PersistenceError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, PersistenceError> {
        let bytes: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn finish(self) -> Result<(), PersistenceError> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(PersistenceError::TrailingBytes)
        }
    }
}
