//! Fixed-tick command application and system scheduling.
//!
//! The ordered system list lives in [`schedule`](super::schedule); this module
//! only applies queued player commands first and then runs that schedule.

use notmacro_engine::prelude::Velocity;

use super::commands::{BUILD_BARRACKS, BUILD_HQ};
use super::map::in_bounds;
use super::production::QueueOutcome;
use super::{
    BuildingKind, CombatTarget, Game, GameOutcome, Order, PlayerCommand, Selected, Team, AI_TEAM,
    PLAYER_TEAM,
};

/// Mineral cost of placing an HQ through [`PlayerCommand::Build`].
pub(super) const HQ_COST: i32 = 200;
/// Mineral cost of placing a barracks through [`PlayerCommand::Build`].
pub(super) const BARRACKS_COST: i32 = 100;

/// Building kind for a [`PlayerCommand::Build`] code.
fn building_kind(code: u8) -> Option<BuildingKind> {
    match code {
        BUILD_HQ => Some(BuildingKind::Hq),
        BUILD_BARRACKS => Some(BuildingKind::Barracks),
        _ => None,
    }
}

/// Mineral cost of a building kind.
fn building_cost(kind: BuildingKind) -> i32 {
    match kind {
        BuildingKind::Hq => HQ_COST,
        BuildingKind::Barracks => BARRACKS_COST,
    }
}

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

    /// Whether a [`PlayerCommand::Build`] for `kind` at `(x, y)` would be
    /// accepted right now (valid kind, in bounds, free tile, affordable).
    ///
    /// Read-only: the placement ghost uses it and it never spends or spawns.
    pub fn can_build_at(&self, x: i32, y: i32, kind: u8) -> bool {
        building_kind(kind).is_some_and(|kind| self.build_allowed(x, y, kind))
    }

    fn build_allowed(&self, x: i32, y: i32, kind: BuildingKind) -> bool {
        in_bounds(x, y)
            && !self.tile_occupied(x, y)
            && self
                .economy
                .resources
                .get(PLAYER_TEAM as usize)
                .is_some_and(|pool| pool.can_afford(building_cost(kind)))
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
                // `queue_unit` publishes the outcome (accepted, or rejected
                // with its reason) on the build-event stream for the HUD. The
                // exhaustive match keeps the command path from silently
                // dropping a future outcome.
                match self.queue_unit(PLAYER_TEAM, kind) {
                    QueueOutcome::Queued => {}
                    QueueOutcome::NoBarracks
                    | QueueOutcome::QueueFull
                    | QueueOutcome::InsufficientMinerals => {}
                }
            }
            PlayerCommand::AttackMove { x, y } => {
                // Attack-move is its own durable intent: it engages on the way
                // and resumes the destination afterwards, unlike a plain move.
                self.issue_attack_move(x, y);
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
                    // Stop is stationary defence: hold position and drop any
                    // current target, but keep shooting what comes in range.
                    if let Ok(mut order) = self.ecs.get_mut::<Order>(entity) {
                        *order = Order::Hold;
                    }
                    if let Ok(mut target) = self.ecs.get_mut::<CombatTarget>(entity) {
                        *target = CombatTarget(None);
                    }
                    if let Ok(mut velocity) = self.ecs.get_mut::<Velocity>(entity) {
                        velocity.dx = 0;
                        velocity.dy = 0;
                    }
                }
            }
            PlayerCommand::Build { x, y, kind } => {
                let Some(kind) = building_kind(kind) else {
                    return;
                };
                // A replay, a network peer or a restored save can carry any
                // i32, and a tile may already be taken: validate bounds,
                // occupancy and cost before spending anything.
                if !self.build_allowed(x, y, kind) {
                    return;
                }
                let cost = building_cost(kind);
                if let Some(pool) = self.economy.resources.get_mut(PLAYER_TEAM as usize) {
                    pool.spend(cost);
                }
                self.spawn_building(kind, PLAYER_TEAM, x, y);
            }
            PlayerCommand::CancelProduction => {
                // Front order only: the orders behind it keep their place.
                // An empty queue is a documented no-op, never a panic.
                self.cancel_production(PLAYER_TEAM);
            }
        }
    }

    /// Decides the match outcome from the surviving headquarters.
    ///
    /// Policy, checked in this order:
    ///
    /// * if the player's HQ is gone, the result is [`GameOutcome::PlayerLost`],
    ///   even when the AI's HQ died in the same tick (mutual destruction is a
    ///   loss: the player should not be rewarded for losing their own base,
    ///   and a draw is not representable);
    /// * otherwise, if the AI's HQ is gone, the result is
    ///   [`GameOutcome::PlayerWon`];
    /// * otherwise the match stays [`GameOutcome::Ongoing`].
    ///
    /// Once decided the outcome is final: later HQ losses cannot flip it.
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

#[cfg(test)]
mod tests {
    use notmacro_engine::prelude::{EntityHandle as Entity, Health};

    use super::super::Building;
    use super::*;

    /// Destroys every HQ of `team` the way combat does: zero its health and
    /// let the next tick's cleanup remove it.
    fn destroy_hqs(game: &mut Game, team: u8) {
        let targets: Vec<Entity> = game
            .ecs()
            .query::<(Entity, &Building)>()
            .iter()
            .filter(|(_, building)| building.team() == team && building.kind() == BuildingKind::Hq)
            .map(|(entity, _)| entity)
            .collect();
        assert!(!targets.is_empty(), "team {team} has an HQ");
        for entity in targets {
            let max = game.ecs().get::<Health>(entity).expect("HQ health").max;
            *game.ecs_mut().get_mut::<Health>(entity).expect("HQ health") =
                Health { current: 0, max };
        }
    }

    #[test]
    fn simultaneous_hq_loss_is_a_player_loss() {
        let mut game = Game::new(11);
        destroy_hqs(&mut game, PLAYER_TEAM);
        destroy_hqs(&mut game, AI_TEAM);
        game.tick();
        assert_eq!(
            game.outcome(),
            GameOutcome::PlayerLost,
            "the documented policy gives the player's loss precedence"
        );
    }

    #[test]
    fn outcome_cannot_change_once_decided() {
        // Decided as a win, then the player's HQ dies too: still a win.
        let mut game = Game::new(11);
        destroy_hqs(&mut game, AI_TEAM);
        game.tick();
        assert_eq!(game.outcome(), GameOutcome::PlayerWon);
        destroy_hqs(&mut game, PLAYER_TEAM);
        game.tick();
        assert_eq!(game.outcome(), GameOutcome::PlayerWon);

        // Decided as a loss, then the AI's HQ dies too: still a loss.
        let mut game = Game::new(11);
        destroy_hqs(&mut game, PLAYER_TEAM);
        game.tick();
        assert_eq!(game.outcome(), GameOutcome::PlayerLost);
        destroy_hqs(&mut game, AI_TEAM);
        game.tick();
        assert_eq!(game.outcome(), GameOutcome::PlayerLost);
    }
}
