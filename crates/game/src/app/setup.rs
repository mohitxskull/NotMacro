//! Engine setup: GPU resources, procedural atlas, game, audio and camera.

use std::time::Instant;

use notmacro_engine::audio::Audio;
use notmacro_engine::particles::Particles;
use notmacro_engine::persistence::ReplayRecorder;
use notmacro_engine::renderer::{Camera2D, LightMap, PostProcess, PostSettings, Renderer};
use notmacro_engine::resources::Resources;
use notmacro_engine::Engine;
use notmacro_game::world::Game;

use super::assets;
use super::hud::HudCache;
use super::input::KeySet;
use super::presentation::Presentation;
use super::screen::Screen;
use super::state::{AppState, CAMERA_START, PARTICLE_CAPACITY, PARTICLE_SEED, SEED};

pub(super) fn setup(engine: &mut Engine) -> AppState {
    let gl = &engine.context.gl;
    let size = engine.context.window.inner_size();
    let mut resources = Resources::new();
    let renderer = Renderer::new(gl, &mut resources).expect("failed to create the 2D renderer");
    let assets =
        assets::build(gl, &mut resources, SEED).expect("failed to build the procedural atlas");
    let mut post = PostProcess::new(gl, &mut resources, size.width, size.height)
        .expect("failed to create the post-process pass");
    // A subtle vignette: the chain is always exercised, but the corners only
    // darken slightly so gameplay stays readable.
    post.set_settings(PostSettings {
        vignette: 0.35,
        ..PostSettings::default()
    });
    let lighting = LightMap::new(gl, &mut resources, size.width, size.height)
        .expect("failed to create the 2D light map");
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
        camera_target: CAMERA_START,
        screen: Screen::Menu,
        last_frame: Instant::now(),
        prev_left: false,
        prev_right: false,
        prev_keys: KeySet::default(),
        drag_start: None,
        fps: 0.0,
        fps_accum: 0.0,
        fps_frames: 0,
        post,
        lighting,
        presentation: Presentation::new(),
        particles: Particles::new(PARTICLE_CAPACITY, PARTICLE_SEED),
        particles_enabled: true,
        debug_overlay: false,
        hud_cache: HudCache::default(),
        recorder: Some(ReplayRecorder::new(SEED)),
        replay: None,
        playback: None,
    }
}
