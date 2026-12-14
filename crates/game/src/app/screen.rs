//! Screen-state machine for the playable binary.
//!
//! `Menu` is the boot state. During play, pause toggles between `Playing` and
//! `Paused`, and a decided match switches to `GameOver(outcome)`. The frame
//! loop only advances the simulation in `Playing`, so menus and overlays can
//! never perturb the deterministic game clock.

use notmacro_game::world::GameOutcome;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Screen {
    /// Title screen with Play/Quit.
    Menu,
    /// Simulation runs and the in-game HUD is shown.
    Playing,
    /// Simulation is frozen behind a pause overlay.
    Paused,
    /// Match ended; the world is shown dimmed behind the result panel.
    GameOver(GameOutcome),
    /// A recorded match is being replayed without accepting world input.
    Replay,
}

impl Screen {
    /// Only `Playing` advances the simulation and accepts world input.
    pub(super) fn is_playing(self) -> bool {
        matches!(self, Screen::Playing)
    }

    /// Whether the world should be drawn behind this screen.
    pub(super) fn shows_world(self) -> bool {
        !matches!(self, Screen::Menu)
    }
}
