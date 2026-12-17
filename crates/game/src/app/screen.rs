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

    /// Whether camera pan/zoom is accepted.
    ///
    /// A replay is watched like a match, so the spectator may still move the
    /// camera even though the simulation is driven by the recording.
    pub(super) fn camera_enabled(self) -> bool {
        matches!(self, Screen::Playing | Screen::Replay)
    }

    /// Whether world commands (select, move, build, production) are accepted.
    ///
    /// Only live play is interactive; a replay never lets the viewer inject
    /// commands into the recorded world.
    pub(super) fn world_commands_enabled(self) -> bool {
        self.is_playing()
    }

    /// Where playback lands when it ends or the user exits it.
    ///
    /// `returned` is the completed session's outcome captured when playback
    /// started. It wins even when the replayed world is still `Ongoing`, so a
    /// replay can never synthesize a generic "Match Over". Without one, a
    /// decided replay may show its own result, and an ongoing one falls back
    /// to the menu: `Paused` would let Escape resume the replay world as a
    /// playable game.
    pub(super) fn after_replay(returned: Option<GameOutcome>, replayed: GameOutcome) -> Screen {
        match returned {
            Some(outcome) if outcome != GameOutcome::Ongoing => Screen::GameOver(outcome),
            _ if replayed != GameOutcome::Ongoing => Screen::GameOver(replayed),
            _ => Screen::Menu,
        }
    }
}

/// Which set of controls the HUD help line describes.
///
/// Derived from the screen, so the text only advertises actions that screen
/// actually accepts (a replay, for example, has no move or build commands).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HelpMode {
    Play,
    Replay,
    Paused,
}

impl HelpMode {
    /// The help mode for `screen`.
    pub(super) fn for_screen(screen: Screen) -> Self {
        match screen {
            Screen::Replay => Self::Replay,
            Screen::Paused => Self::Paused,
            _ => Self::Play,
        }
    }

    /// Help text for exactly the actions this mode enables.
    pub(super) fn text(self) -> &'static str {
        match self {
            Self::Play => "WASD PAN  ZOOM -/+ WHEEL  LMB SELECT  RMB MOVE  1 INF  2 TANK  X STOP  B/H BUILD  C CANCEL  ESC PAUSE  F2 PARTICLES  F3 DEBUG  F4 LIGHT  I SCALE  F5 SAVE  F9 LOAD  F6 REPLAY",
            Self::Replay => "WASD PAN  ZOOM -/+ WHEEL  SPECTATOR ONLY  ESC EXIT  F2 PARTICLES  F3 DEBUG  F4 LIGHT  I SCALE  F6 EXPORT",
            Self::Paused => "ESC RESUME  F2 PARTICLES  F3 DEBUG  F4 LIGHTING  I SCALING  F5 SAVE  F9 LOAD  F6 REPLAY",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_allows_the_camera_but_no_world_commands() {
        assert!(Screen::Replay.camera_enabled());
        assert!(
            !Screen::Replay.world_commands_enabled(),
            "move and build reducers stay behind this gate"
        );

        assert!(Screen::Playing.camera_enabled());
        assert!(Screen::Playing.world_commands_enabled());
        assert!(!Screen::Paused.camera_enabled());
        assert!(!Screen::Paused.world_commands_enabled());
        assert!(!Screen::GameOver(GameOutcome::PlayerLost).world_commands_enabled());
        assert!(!Screen::Menu.camera_enabled());
        assert!(!Screen::Menu.world_commands_enabled());
    }

    #[test]
    fn exiting_a_replay_restores_the_completed_outcome() {
        assert_eq!(
            Screen::after_replay(Some(GameOutcome::PlayerLost), GameOutcome::Ongoing),
            Screen::GameOver(GameOutcome::PlayerLost),
            "an early exit keeps the recorded defeat instead of Match Over"
        );
        assert_eq!(
            Screen::after_replay(None, GameOutcome::Ongoing),
            Screen::Menu,
            "an ongoing replay falls back somewhere that cannot resume it as play"
        );
        assert_eq!(
            Screen::after_replay(None, GameOutcome::PlayerWon),
            Screen::GameOver(GameOutcome::PlayerWon)
        );
    }
}
