//! Engine setup: GPU resources, procedural atlas, game, audio and camera.

use std::collections::HashSet;
use std::time::Instant;

use notmacro_engine::audio::Audio;
use notmacro_engine::persistence::ReplayRecorder;
use notmacro_engine::renderer::{Camera2D, Renderer};
use notmacro_engine::resources::Resources;
use notmacro_engine::Engine;
use notmacro_game::world::Game;

use super::assets;
use super::hud::HudCache;
use super::screen::Screen;
use super::state::{AppState, CAMERA_START, SEED};

pub(super) fn setup(engine: &mut Engine) -> AppState {
    let gl = &engine.context.gl;
    let mut resources = Resources::new();
    let renderer = Renderer::new(gl, &mut resources).expect("failed to create the 2D renderer");
    let assets =
        assets::build(gl, &mut resources, SEED).expect("failed to build the procedural atlas");
    let game = Game::new(SEED);
    let audio = Audio::new();
    let camera = Camera2D::new(CAMERA_START, 1.0);

    AppState {
        resources,
        renderer,
        assets,
        game,
        audio,
        camera,
        screen: Screen::Menu,
        last_frame: Instant::now(),
        prev_left: false,
        prev_right: false,
        prev_keys: HashSet::new(),
        drag_start: None,
        fps: 0.0,
        fps_accum: 0.0,
        fps_frames: 0,
        hud_cache: HudCache::default(),
        recorder: Some(ReplayRecorder::new(SEED)),
        replay: None,
        playback: None,
    }
}
