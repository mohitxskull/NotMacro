//! Shared application state plus the simulation/replay bookkeeping around it.

use std::time::Instant;

use notmacro_engine::audio::Audio;
use notmacro_engine::glam::Vec2;
use notmacro_engine::persistence::{Replay, ReplayPlayer, ReplayRecorder};
use notmacro_engine::renderer::{Camera2D, PostProcess, Renderer};
use notmacro_engine::resources::Resources;
use notmacro_engine::Engine;
use notmacro_game::world::UnitKind;
use notmacro_game::world::{Game, PlayerCommand};

use super::assets::Assets;
use super::hud::HudCache;
use super::input::KeySet;
use super::presentation::Presentation;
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

/// Everything created on the GL thread inside `run_with`'s setup closure.
pub(crate) struct AppState {
    pub(super) resources: Resources,
    pub(super) renderer: Renderer,
    pub(super) assets: Assets,
    pub(super) game: Game,
    pub(super) audio: Audio,
    pub(super) camera: Camera2D,
    pub(super) screen: Screen,
    pub(super) last_frame: Instant,
    pub(super) prev_left: bool,
    pub(super) prev_right: bool,
    pub(super) prev_keys: KeySet,
    pub(super) drag_start: Option<Vec2>,
    pub(super) fps: f32,
    pub(super) fps_accum: f32,
    pub(super) fps_frames: u32,
    /// Full-screen post-processing pass (subtle vignette over the scene).
    pub(super) post: PostProcess,
    /// Deterministic, tick-driven presentation animation (selection pulse,
    /// movement bob). Never feeds back into the simulation.
    pub(super) presentation: Presentation,
    /// Whether the `F3` debug overlay (per-system profile) is shown.
    pub(super) debug_overlay: bool,
    /// Formatted HUD strings, rebuilt only when their inputs change.
    pub(super) hud_cache: HudCache,
    /// Live recording of the current session (`None` during playback).
    pub(super) recorder: Option<ReplayRecorder>,
    /// Sealed replay kept after the match ends (and across playback).
    pub(super) replay: Option<Replay>,
    /// Active playback cursor while `Screen::Replay` is shown.
    pub(super) playback: Option<ReplayPlayer>,
}

impl AppState {
    /// Release GPU objects while the GL context is still current.
    ///
    /// Called by the engine's teardown callback after the event loop stops.
    /// Everything else (notably the audio stream) is dropped normally when
    /// `self` goes out of scope.
    pub(super) fn shutdown(self, engine: &Engine) {
        let gl = &engine.context.gl;
        let Self {
            renderer,
            post,
            mut resources,
            ..
        } = self;
        post.destroy(gl, &mut resources);
        let renderer_teardown = renderer.destroy(gl, &mut resources);
        let resources_teardown = resources.destroy_all(gl);
        // Keep both `#[must_use]` tokens alive until the context is gone.
        let _teardown = (renderer_teardown, resources_teardown);
    }
}

/// Re-creates the game from the same seed and resumes play.
pub(super) fn restart(state: &mut AppState) {
    state.game = Game::new(SEED);
    state.screen = Screen::Playing;
    state.camera = Camera2D::new(CAMERA_START, 1.0);
    state.drag_start = None;
    state.prev_left = false;
    state.prev_right = false;
    state.recorder = Some(ReplayRecorder::new(SEED));
    state.replay = None;
    state.playback = None;
}

/// Schedules a command through the game's input-delay buffer and records it.
///
/// The recorder stores the command under the tick the buffer will release it
/// on, so a [`ReplayPlayer`] can hand it back at exactly the same boundary.
pub(super) fn push_command(state: &mut AppState, command: PlayerCommand) {
    let apply_tick = state.game.next_command_tick();
    if let Some(recorder) = state.recorder.as_mut() {
        recorder.record_command(apply_tick, command.to_bytes());
    }
    state.game.push_local_command(command);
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
    state.game = Game::new(replay.seed());
    state.playback = Some(ReplayPlayer::new(replay));
    state.screen = Screen::Replay;
    state.camera = Camera2D::new(CAMERA_START, 1.0);
    state.drag_start = None;
    state.prev_left = false;
    state.prev_right = false;
}

/// Queues one unit for the player via the command queue.
pub(super) fn queue_hotkey(state: &mut AppState, kind: UnitKind) {
    push_command(state, PlayerCommand::Queue { kind });
}
