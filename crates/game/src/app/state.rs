//! Shared application state plus the simulation/replay bookkeeping around it.

use std::time::Instant;

use notmacro_engine::prelude::{
    Audio, Camera2D, Engine, LightMap, Particles, PostProcess, Renderer, Replay, ReplayPlayer,
    ReplayRecorder, Resources, Vec2,
};
use notmacro_game::world::Game;
use notmacro_game::world::{
    unit_cost, BuildEvent, GameEvent, GameOutcome, PlayerCommand, QueueOutcome, UnitKind,
    BUILD_BARRACKS, BUILD_HQ, PLAYER_TEAM,
};

use super::assets::Assets;
use super::hud::HudCache;
use super::input::KeySet;
use super::presentation::Presentation;
use super::render::DestinationMarker;
use super::screen::Screen;

/// World pixels per map tile. The simulation is in tiles; rendering is pixels.
pub(crate) const TILE: f32 = 32.0;
/// Fixed seed shared by the map, the armies and the procedural atlas.
pub(super) const SEED: u64 = 0x1234_5678;
/// Initial camera focus (map centre in world pixels).
pub(super) const CAMERA_START: Vec2 = Vec2::new(128.0 * TILE, 128.0 * TILE);
/// Save file written by `F5` / read by `F9`, in the working directory.
pub(super) const SAVE_PATH: &str = "notmacro.sav";
/// Replay file written by `F6`, in the working directory.
pub(super) const REPLAY_PATH: &str = "notmacro.replay";
/// Fixed capacity of the presentation particle pool.
pub(super) const PARTICLE_CAPACITY: usize = 2048;
/// Presentation-only seed for particle variance.
///
/// Deliberately unrelated to the simulation seed: particles must never draw
/// from (or perturb) the simulation RNG.
pub(super) const PARTICLE_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// Active building-placement mode.
///
/// While set, the next left click issues [`PlayerCommand::Build`] at the
/// cursor tile instead of a selection. Presentation only: the simulation
/// validates cost, bounds and occupancy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BuildMode {
    Hq,
    Barracks,
}

impl BuildMode {
    /// Stable code carried by [`PlayerCommand::Build`].
    pub(super) fn kind_code(self) -> u8 {
        match self {
            BuildMode::Hq => BUILD_HQ,
            BuildMode::Barracks => BUILD_BARRACKS,
        }
    }
}

/// Short-lived production acknowledgment shown in the HUD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QueueNote {
    Accepted,
    NoBarracks,
    QueueFull,
    /// The requested unit costs this many minerals.
    NeedMinerals(i32),
    /// The cancelled order refunded this many minerals.
    Cancelled(i32),
}

impl QueueNote {
    /// HUD text for this acknowledgment.
    pub(super) fn text(self) -> String {
        match self {
            Self::Accepted => "QUEUE: ACCEPTED".to_string(),
            Self::NoBarracks => "QUEUE: BARRACKS REQUIRED".to_string(),
            Self::QueueFull => "QUEUE: FULL".to_string(),
            Self::NeedMinerals(cost) => format!("QUEUE: NEED {cost} MINERALS"),
            Self::Cancelled(refund) => format!("QUEUE: CANCELLED (+{refund})"),
        }
    }

    /// The note for a build event, when it concerns the player's production.
    pub(super) fn from_event(event: BuildEvent) -> Option<Self> {
        match event {
            BuildEvent::UnitQueued { team, .. } if team == PLAYER_TEAM => Some(Self::Accepted),
            BuildEvent::QueueRejected { team, reason, kind } if team == PLAYER_TEAM => match reason
            {
                QueueOutcome::NoBarracks => Some(Self::NoBarracks),
                QueueOutcome::QueueFull => Some(Self::QueueFull),
                QueueOutcome::InsufficientMinerals => Some(Self::NeedMinerals(unit_cost(kind))),
                QueueOutcome::Queued => None,
            },
            BuildEvent::ProductionCancelled { team, kind } if team == PLAYER_TEAM => {
                Some(Self::Cancelled(unit_cost(kind)))
            }
            _ => None,
        }
    }
}

/// A [`QueueNote`] and the simulation tick it was recorded at.
#[derive(Clone, Copy, Debug)]
pub(super) struct QueueNoteState {
    note: QueueNote,
    tick: u64,
}

impl QueueNoteState {
    /// How long a note stays visible, in simulation ticks.
    pub(super) const TICKS: u64 = 90;

    pub(super) fn new(note: QueueNote, tick: u64) -> Self {
        Self { note, tick }
    }

    /// The note while it is younger than [`Self::TICKS`].
    pub(super) fn active(self, tick: u64) -> Option<QueueNote> {
        (tick.saturating_sub(self.tick) < Self::TICKS).then_some(self.note)
    }
}

/// Short-lived persistence acknowledgment shown in the HUD.
///
/// Presentation only: it never touches the simulation and is aged by the
/// frame delta, so it expires even while the world is paused.
#[derive(Clone, Debug)]
pub(super) struct StatusNote {
    text: String,
    failed: bool,
    remaining: f32,
}

impl StatusNote {
    /// How long a note stays visible, in seconds.
    pub(super) const SECONDS: f32 = 3.0;

    /// A success note.
    pub(super) fn success(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            failed: false,
            remaining: Self::SECONDS,
        }
    }

    /// A failure note.
    pub(super) fn failure(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            failed: true,
            remaining: Self::SECONDS,
        }
    }

    /// The line to draw.
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// Whether this reports a failure (drawn in red instead of green).
    pub(super) fn is_failure(&self) -> bool {
        self.failed
    }

    /// Ages the note by `dt`; returns whether it is still visible.
    pub(super) fn tick(&mut self, dt: f32) -> bool {
        self.remaining -= dt;
        self.remaining > 0.0
    }
}

/// Everything created on the GL thread inside `run_with`'s setup closure.
pub(crate) struct AppState {
    pub(super) resources: Resources,
    pub(super) renderer: Renderer,
    pub(super) assets: Assets,
    pub(super) game: Game,
    pub(super) audio: Audio,
    pub(super) camera: Camera2D,
    /// Smoothing destination of the camera in world pixels: pan moves this and
    /// the camera eases toward it. Render-only, never part of the simulation.
    pub(super) camera_target: Vec2,
    pub(super) screen: Screen,
    pub(super) last_frame: Instant,
    /// Snapshot edges, kept for the immediate-mode menus (left click) and for
    /// `persistence_ui`'s save/load helper, which still compares against
    /// `prev_keys`. World gestures no longer read them: those come from the
    /// ordered input queue. `prev_keys` stays empty because the persistence
    /// helper is fed one queued press at a time.
    pub(super) prev_left: bool,
    pub(super) prev_keys: KeySet,
    /// World-space origin of the in-progress left drag, set by the press-time
    /// position of the queued transition.
    pub(super) drag_start: Option<Vec2>,
    pub(super) fps: f32,
    pub(super) fps_accum: f32,
    pub(super) fps_frames: u32,
    /// Full-screen post-processing pass (subtle vignette over the scene).
    pub(super) post: PostProcess,
    /// Presentation-only 2D light map applied to the world before the post
    /// composite. Never touches the simulation.
    pub(super) lighting: LightMap,
    /// Deterministic, tick-driven presentation animation (selection pulse,
    /// movement bob). Never feeds back into the simulation.
    pub(super) presentation: Presentation,
    /// Pooled, presentation-only particle effects. Never part of the
    /// simulation or its checksum.
    pub(super) particles: Particles,
    /// Whether particle effects are enabled (toggled with `F2`).
    pub(super) particles_enabled: bool,
    /// Whether the `F3` debug overlay (per-system profile) is shown.
    pub(super) debug_overlay: bool,
    /// Formatted HUD strings, rebuilt only when their inputs change.
    pub(super) hud_cache: HudCache,
    /// Short-lived destination feedback for the last move/attack-move order.
    /// Presentation only: never part of the simulation or its checksum.
    pub(super) destination: DestinationMarker,
    /// Active build mode (`B` barracks, `H` HQ); `None` is normal selection.
    pub(super) build_mode: Option<BuildMode>,
    /// Last production acknowledgment, kept briefly on the HUD.
    pub(super) queue_note: Option<QueueNoteState>,
    /// Live recording of the current session (`None` during playback).
    pub(super) recorder: Option<ReplayRecorder>,
    /// Sealed replay kept after the match ends (and across playback).
    pub(super) replay: Option<Replay>,
    /// Active playback cursor while `Screen::Replay` is shown.
    pub(super) playback: Option<ReplayPlayer>,
    /// Outcome of the completed session a replay was started from.
    ///
    /// Restored when playback ends, even if the replayed world is still
    /// `Ongoing`: a replay is a spectator session, not a new match.
    pub(super) replay_return: Option<GameOutcome>,
    /// Last save/load/export acknowledgment, kept briefly on the HUD.
    pub(super) status_note: Option<StatusNote>,
    /// Reusable buffers for the events drained each frame.
    pub(super) events: Vec<GameEvent>,
    pub(super) build_events: Vec<BuildEvent>,
}

impl AppState {
    /// Release GPU objects while the GL context is still current.
    ///
    /// Called by the engine's teardown callback after the event loop stops.
    /// Everything else (notably the audio stream) is dropped normally when
    /// `self` goes out of scope.
    pub(super) fn shutdown(self, engine: &Engine) {
        let gl = engine.context().gl_context();
        let Self {
            renderer,
            post,
            lighting,
            mut resources,
            ..
        } = self;
        post.destroy(&gl, &mut resources);
        lighting.destroy(&gl, &mut resources);
        let renderer_teardown = renderer.destroy(&gl, &mut resources);
        let resources_teardown = resources.destroy_all(gl.glow());
        // Keep both `#[must_use]` tokens alive until the context is gone.
        let _teardown = (renderer_teardown, resources_teardown);
    }
}

/// Re-creates the game from the same seed and resumes play.
pub(super) fn restart(state: &mut AppState) {
    state.game = Game::new(SEED);
    state.screen = Screen::Playing;
    state.camera = Camera2D::new(CAMERA_START, 1.0);
    state.camera_target = CAMERA_START;
    state.drag_start = None;
    state.prev_left = false;
    state.destination.clear();
    state.particles.clear();
    state.build_mode = None;
    state.queue_note = None;
    state.recorder = Some(ReplayRecorder::new(SEED));
    state.replay = None;
    state.playback = None;
    state.replay_return = None;
    state.status_note = None;
}

/// Schedules a command through the game's input-delay buffer and records it.
///
/// The recorder stores the command under the tick the buffer will release it
/// on, so a [`ReplayPlayer`] can hand it back at exactly the same boundary.
pub(super) fn push_command(state: &mut AppState, command: PlayerCommand) {
    // Presentation-only acknowledgment of move orders. This mirrors the
    // command into AppState; the simulation never reads it.
    match command {
        PlayerCommand::Move { x, y } => {
            state.destination.record(x, y, false, state.game.sim().tick);
        }
        PlayerCommand::AttackMove { x, y } => {
            state.destination.record(x, y, true, state.game.sim().tick);
        }
        // A halt supersedes the last travel order, so its marker must go.
        PlayerCommand::Stop => state.destination.clear(),
        _ => {}
    }
    let apply_tick = state.game.next_command_tick();
    if let Some(recorder) = state.recorder.as_mut() {
        recorder.record_command(apply_tick, command.to_bytes());
    }
    state.game.push_local_command(command);
}

/// The checksum sample for the current tick, when playback can reproduce it.
///
/// The full-state checksum covers the pending-command inbox, but a replay
/// injects commands only when they are due. Recording a sample while commands
/// are still pending would therefore always report a false mismatch. This is
/// the single policy shared by live recording and save loading; verification
/// simply compares the samples that were recorded under it.
pub(super) fn reproducible_checksum(game: &Game) -> Option<u64> {
    game.pending_commands()
        .next()
        .is_none()
        .then(|| game.checksum())
}

/// Seals the live recording when the match ends and keeps it for playback.
pub(super) fn finish_recording(state: &mut AppState) {
    if let Some(recorder) = state.recorder.take() {
        state.replay = Some(recorder.finish());
    }
}

/// Starts replaying the most recently recorded match from tick zero.
pub(super) fn start_replay(state: &mut AppState) {
    let Some(replay) = state.replay.clone() else {
        return;
    };
    // Keep the completed session's result for when playback ends. An
    // `Ongoing` value is never a real result, so it is not retained.
    state.replay_return = match state.screen {
        Screen::GameOver(outcome) if outcome != GameOutcome::Ongoing => Some(outcome),
        _ => None,
    };
    state.game = Game::new(replay.seed());
    state.playback = Some(ReplayPlayer::new(replay));
    state.screen = Screen::Replay;
    state.camera = Camera2D::new(CAMERA_START, 1.0);
    state.camera_target = CAMERA_START;
    state.drag_start = None;
    state.prev_left = false;
    state.destination.clear();
    state.particles.clear();
    state.build_mode = None;
    state.queue_note = None;
    state.status_note = None;
}

/// Ends playback and returns to the completed session's result screen.
///
/// The replayed world may still be `Ongoing` (the user exited early); that
/// must never turn into a generic "Match Over".
pub(super) fn leave_replay(state: &mut AppState) {
    let replayed = state.game.outcome();
    state.playback = None;
    state.drag_start = None;
    state.screen = Screen::after_replay(state.replay_return.take(), replayed);
}

/// Queues one unit for the player via the command queue.
pub(super) fn queue_hotkey(state: &mut AppState, kind: UnitKind) {
    push_command(state, PlayerCommand::Queue { kind });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_note_expires_after_its_lifetime() {
        let mut note = StatusNote::success("SAVED");
        assert!(note.tick(0.0), "a fresh note is visible");
        assert!(note.tick(StatusNote::SECONDS - 0.1));
        assert!(!note.tick(0.2), "it disappears after its lifetime");
        assert!(!note.tick(1.0), "it stays gone");
    }
}
