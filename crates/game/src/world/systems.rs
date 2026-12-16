//! Fixed-tick command application and system scheduling.
//!
//! The ordered system list lives in [`schedule`](super::schedule); this module
//! only applies queued player commands first and then runs that schedule.

use notmacro_engine::prelude::Velocity;

use super::commands::{BUILD_BARRACKS, BUILD_HQ};
use super::map::in_bounds;
use super::{
    BuildingKind, Game, GameOutcome, Order, PlayerCommand, Selected, Team, AI_TEAM, PLAYER_TEAM,
};

/// Mineral cost of placing an HQ through [`PlayerCommand::Build`].
const HQ_COST: i32 = 200;
/// Mineral cost of placing a barracks through [`PlayerCommand::Build`].
const BARRACKS_COST: i32 = 100;

impl Game {
    /// Runs one fixed tick: queued commands first, then the explicit
    /// [`SCHEDULE`](super::schedule::SCHEDULE) in its documented order.
    pub(super) fn tick_systems(&mut self) {
        self.apply_pending_commands();
        super::schedule::run_all(self);
    }

    /// Applies every due command in order and records it in the log.
    fn apply_pending_commands(&mut self) {
        let tick = self.sim.tick;
        while let Some(command) = self.input.inbox.pop_due(tick) {
            self.input.log.push((tick, command));
            self.apply_command(command);
        }
    }

    fn apply_command(&mut self, command: PlayerCommand) {
        match command {
            PlayerCommand::Select { x0, y0, x1, y1 } => {
                self.select_in_rect(x0, y0, x1, y1);
            }
            PlayerCommand::Move { x, y } => {
                self.issue_move(x, y);
            }
            PlayerCommand::Queue { kind } => {
                let _ = self.queue_unit(PLAYER_TEAM, kind);
            }
            PlayerCommand::AttackMove { x, y } => {
                // Moving units already acquire targets, so an attack-move is a
                // move order that keeps engaging enemies encountered on the way.
                self.issue_move(x, y);
            }
            PlayerCommand::Stop => {
                let mut targets = Vec::new();
                self.ecs
                    .for_each_ordered::<(&Selected, &Team), _>(|entity, (selected, team)| {
                        if selected.0 && team.0 == PLAYER_TEAM {
                            targets.push(entity);
                        }
                    });
                for entity in targets {
                    if let Ok(mut order) = self.ecs.get_mut::<Order>(entity) {
                        *order = Order::Idle;
                    }
                    if let Ok(mut velocity) = self.ecs.get_mut::<Velocity>(entity) {
                        velocity.dx = 0;
                        velocity.dy = 0;
                    }
                }
            }
            PlayerCommand::Build { x, y, kind } => {
                let kind = match kind {
                    BUILD_HQ => BuildingKind::Hq,
                    BUILD_BARRACKS => BuildingKind::Barracks,
                    _ => return,
                };
                let cost = match kind {
                    BuildingKind::Hq => HQ_COST,
                    BuildingKind::Barracks => BARRACKS_COST,
                };
                let affordable = self
                    .economy
                    .resources
                    .get(PLAYER_TEAM as usize)
                    .is_some_and(|pool| pool.can_afford(cost));
                if !affordable {
                    return;
                }
                // A replay, a network peer or a restored save can carry any
                // i32: reject out-of-map placement before spending, instead
                // of spawning a building whose position later overflows
                // map indexing.
                if !in_bounds(x, y) {
                    return;
                }
                if let Some(pool) = self.economy.resources.get_mut(PLAYER_TEAM as usize) {
                    pool.spend(cost);
                }
                self.spawn_building(kind, PLAYER_TEAM, x, y);
            }
        }
    }

    pub(super) fn outcome_system(&mut self) {
        if self.outcome != GameOutcome::Ongoing {
            return;
        }
        if self.building_count_kind(PLAYER_TEAM, BuildingKind::Hq) == 0 {
            self.outcome = GameOutcome::PlayerLost;
        } else if self.building_count_kind(AI_TEAM, BuildingKind::Hq) == 0 {
            self.outcome = GameOutcome::PlayerWon;
        }
    }
}
