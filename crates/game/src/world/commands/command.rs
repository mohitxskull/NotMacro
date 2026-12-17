//! [`PlayerCommand`] and the [`Game`] command-inbox API.

use super::super::{Game, UnitKind};

/// Stable code for the HQ building in [`PlayerCommand::Build`].
pub const BUILD_HQ: u8 = 0;
/// Stable code for the barracks building in [`PlayerCommand::Build`].
pub const BUILD_BARRACKS: u8 = 1;

/// Default input delay, in ticks, for local commands.
pub const DEFAULT_COMMAND_DELAY: u64 = 2;

/// One deterministic input applied to the game at a tick boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerCommand {
    /// Replace the selection with player units inside the tile rectangle.
    Select { x0: i32, y0: i32, x1: i32, y1: i32 },
    /// Move every selected player unit toward a tile.
    Move { x: i32, y: i32 },
    /// Queue one unit for the player team.
    Queue { kind: UnitKind },
    /// Move selected units toward a tile, engaging enemies encountered.
    AttackMove { x: i32, y: i32 },
    /// Halt selected units where they are.
    Stop,
    /// Place a building for the player team at a tile.
    ///
    /// `kind` is `BUILD_HQ` or `BUILD_BARRACKS`. The command is ignored when
    /// the player cannot afford it.
    Build { x: i32, y: i32, kind: u8 },
    /// Cancel the front production order and refund its full paid cost.
    ///
    /// Orders queued behind it keep their place and their paid cost. An empty
    /// queue is a no-op.
    CancelProduction,
}

impl Game {
    // --- Commands --------------------------------------------------------------

    /// Queues `command` to be applied at the start of the next fixed tick.
    ///
    /// Commands apply in the order they were pushed. Input handlers never
    /// mutate the game directly; they go through this inbox so a session can be
    /// saved and replayed from its command log.
    pub fn push_command(&mut self, command: PlayerCommand) {
        // Scheduled at the current tick: the next drain (at or after it) runs it.
        self.input.inbox.schedule(self.sim.tick, command);
    }

    /// Every command applied so far, as `(tick, command)` in applied order.
    pub fn command_log(&self) -> &[(u64, PlayerCommand)] {
        &self.input.log
    }

    /// Commands queued but not yet applied, in application order.
    pub fn pending_commands(&self) -> impl Iterator<Item = PlayerCommand> + '_ {
        self.input.inbox.iter().copied()
    }

    /// Commands queued but not yet applied, with their scheduled tick.
    pub fn scheduled_commands(&self) -> impl Iterator<Item = (u64, PlayerCommand)> + '_ {
        self.input
            .inbox
            .scheduled()
            .map(|(tick, command)| (tick, *command))
    }

    /// Current input delay applied to local commands, in ticks.
    pub fn command_delay(&self) -> u64 {
        self.input.inbox.delay()
    }

    /// Changes the input delay applied to subsequently scheduled commands.
    pub fn set_command_delay(&mut self, delay: u64) {
        self.input.inbox.set_delay(delay);
    }

    /// Schedules a locally issued command through the input-delay inbox.
    ///
    /// Unlike [`Game::push_command`], which runs on the next tick, this is the
    /// lockstep-ready path: the command runs at `sim.tick + delay` so every peer
    /// can agree on its tick.
    pub fn push_local_command(&mut self, command: PlayerCommand) {
        self.input.inbox.push_local(self.sim.tick, command);
    }

    /// Tick a command pushed right now would run on.
    ///
    /// The replay records commands under this tick so playback re-applies them
    /// at exactly the same boundary. A zero delay still means "next tick",
    /// because the current tick's command phase has already run.
    pub fn next_command_tick(&self) -> u64 {
        self.input.inbox.scheduled_tick(self.sim.tick)
    }
}
